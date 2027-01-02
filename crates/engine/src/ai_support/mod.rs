// AI search scores answer no game rule's greatest or least.
#![allow(clippy::disallowed_methods)]

mod bestow;
mod candidates;
mod combat_withdrawal;
mod context;
mod copy;
mod evoke;
pub mod filter;
mod land_development;
mod land_return;
mod payment_continuation;
mod payment_surplus;
mod play_change;
mod prospective_mana;
mod swarm;
mod targeted_exchange;

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::game::ability_utils::{choose_target_for_ability, TargetSelectionAdvance};
use crate::game::casting;
use crate::game::derived::continuously_revealed_cards;
use crate::game::effects::reveal_hand;
use crate::game::functioning_abilities::static_kind_present;
use crate::game::game_object::GameObject;
use crate::game::layers;
use crate::game::mana_abilities;
use crate::game::mana_abilities::ManaActivationPurpose;
use crate::game::mana_sources;
use crate::game::priority::{standing_priority_pass, StandingPriorityPass};
use crate::game::restrictions;
use crate::game::triggers;
use crate::types::ability::{
    AbilityBlockEntry, AbilityKind, ChoiceType, CounterCostSelection, Effect, StaticDefinition,
    TapCreaturesSelectionMode, TargetRef, TriggerDefinition,
};
use crate::types::actions::{GameAction, MulliganChoice};
use crate::types::card_type::CoreType;
use crate::types::game_state::{
    AutoMayChoice, CastOfferKind, GameState, MulliganDecisionPhase, NamedChoiceSourceBinding,
    PayCostKind, PendingMulliganAction, PriorityPassingMode, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaCost;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::statics::{StaticMode, StaticModeKind};
use crate::types::zones::Zone;

/// The engine owns copy-source enumeration: which zone the filter names
/// (`FilterProp::InZone`, battlefield by default), the `ExiledCardByIndex`
/// resolution, the source exclusion, and the mana-value ceiling. Surfaced here
/// beside the other copy accessors so AI policies ask that single authority
/// instead of re-deriving a battlefield scan.
pub use crate::game::engine_replacement::find_copy_targets;
pub use crate::game::period_confirm::{DefuseBudget, Performability, PeriodVerdict};
pub use bestow::{bestow_prompt_facts, BestowPromptFacts};
pub(crate) use candidates::power_threshold_witness;
pub(crate) use candidates::retarget_response_exists;
pub use candidates::{
    balanced_pile_partition, candidate_actions, candidate_actions_broad, candidate_actions_exact,
    candidate_actions_with_probe, preview_announced_division_score, retarget_actions,
    ActionMetadata, CandidateAction, TacticalClass, DISTINCT_NAME_CANDIDATE_CAP,
    MAX_DIVISION_OFFERS, MAX_DIVISION_SHARES,
};
pub use combat_withdrawal::{
    activation_may_yield_combat_withdrawal, combat_withdrawal_fact_for_current_target,
    CombatWithdrawalFact, CombatWithdrawalTargetRole,
};
pub use context::{
    ai_decision_state, apply_ai_action_proposal, build_decision_context,
    build_decision_context_for_semantic_owner, AiDecisionContext, AiDecisionContract,
    AiProposalApplication,
};
pub use copy::{
    copy_effect_adds_flying, copy_target_filter, copy_target_mana_value_ceiling,
    project_copy_mana_spent_for_x,
};
pub use evoke::{
    evoke_prompt_facts, EvokeImmediateOutcome, EvokePromptDescriptor, EvokePromptFacts,
};
pub use filter::{
    BasicLegalityFilter, CandidateFilter, FilterCost, FilterPipeline, SimulationFilter,
};
#[cfg(feature = "test-support")]
pub use land_development::analyze_land_plays_with_work;
pub use land_development::{
    analyze_land_plays, LandAnalysis, LandAnalysisLimits, LandAnalysisWork, LandMana,
    LandPlayFacts, PaidLand,
};
pub use land_return::{
    is_mandatory_land_return_trigger, mandatory_land_return_prompt, LandReturnOption,
    LandReturnPrompt,
};
pub use payment_continuation::{
    classify_payment_continuation, finalizes_in_one_step, settling_spell_costs,
    witness_payment_continuation, witness_payment_continuations, witness_targeted_cast_offer,
    AcceptedPaymentSuccessor, PaymentContinuationBatch, PaymentContinuationBatchStatus,
    PaymentContinuationIndeterminate, PaymentContinuationRoot, PaymentContinuationState,
    PaymentContinuationStep, PaymentContinuationUnsupported, TargetedCastVerdict,
    TargetedCastWitness, WitnessedStepTrace, PAYMENT_CONTINUATION_MAX_REDUCER_ATTEMPTS,
    PAYMENT_CONTINUATION_MAX_ROOTS, TARGETED_CAST_OFFER_MAX_REDUCER_ATTEMPTS,
};
#[cfg(feature = "test-support")]
pub use payment_continuation::{
    witness_payment_continuations_with_counters, PaymentContinuationWitnessCounters,
};
pub use payment_surplus::{
    surplus_mana_activation, AppliedActivation, PaymentSurplusDecision, PaymentSurplusSeeds,
    SurplusManaActivation, SurplusNotCertified,
};
#[cfg(feature = "test-support")]
pub use payment_surplus::{
    surplus_mana_activation_with_counters, units_spend_equivalent, SurplusCertificateCounters,
};
pub use play_change::{
    ability_reads_life, as_if_sized_like, effect_reads_players, filter_reads_life,
    object_reads_life, play_changes_something, reaches_others, replacement_reads_life,
    same_but_for_objects, same_objects, trigger_reads_life, trigger_reads_players,
};
pub use prospective_mana::{
    certify_fetch_then_cast, certify_pact_plan, controls_exact_fetchland, is_pact_payment_ability,
    is_pact_payment_cast, CertifiedFetchFollowUp, CertifiedFetchPrompt, CertifiedPactPlan,
    PactPlanState,
};

/// Structural upper bound for one call to `is_pact_payment_cast`. Reserve
/// the whole slice before iteration, then each possible descent before
/// following it. Only the existing predicate interprets payment semantics.
pub fn pact_cast_work(
    abilities: &[crate::types::ability::AbilityDefinition],
    budget: usize,
) -> Option<usize> {
    use crate::types::ability::{AbilityCost, Effect};
    let mut left = budget.checked_sub(abilities.len())?;
    for root in abilities.iter().filter(|a| a.kind == AbilityKind::Spell) {
        let mut node = root;
        loop {
            left = left.checked_sub(1)?;
            if let Effect::CreateDelayedTrigger { effect, .. } = node.effect.as_ref() {
                left = left.checked_sub(1)?;
                if effect.sub_ability.is_some() {
                    left = left.checked_sub(1)?;
                }
                if let Effect::PayCost {
                    cost:
                        AbilityCost::Mana {
                            cost: ManaCost::Cost { shards, .. },
                        },
                    ..
                } = effect.effect.as_ref()
                {
                    left = left.checked_sub(shards.len())?;
                }
            }
            let Some(child) = node.sub_ability.as_deref() else {
                break;
            };
            // The authority guards a child before visiting it recursively.
            left = left.checked_sub(1)?;
            node = child;
        }
    }
    Some(budget - left)
}

/// Conservative timing evidence, not a legality check. A visible prohibition
/// can become applicable before the stack clears (CR 305.1 and CR 101.2).
/// Exhaustion returns None. The one continuous disclosure gather, including
/// condition evaluation, is separate from the structural inspection budget.
pub fn visible_land_play_prohibition(
    state: &GameState,
    actor: PlayerId,
    cast_sources: &[ObjectId],
    remaining: &mut usize,
) -> Option<bool> {
    fn prohibits(defs: &[StaticDefinition], left: &mut usize) -> Option<bool> {
        *left = left.checked_sub(defs.len())?;
        Some(
            defs.iter()
                .any(|d| matches!(&d.mode, StaticMode::Other(name) if name == "CantPlayLand")),
        )
    }
    fn inspect(obj: &GameObject, left: &mut usize) -> Option<bool> {
        // CR 613.1f: use live abilities after grants and removal.
        if prohibits(obj.static_definitions.as_slice(), left)? {
            return Some(true);
        }
        *left = left.checked_sub(obj.abilities.len())?;
        for root in obj
            .abilities
            .iter()
            .filter(|a| matches!(a.kind, AbilityKind::Activated | AbilityKind::Spell))
        {
            let mut next = Some(root);
            while let Some(node) = next {
                *left = left.checked_sub(1)?;
                if let Effect::GenericEffect {
                    static_abilities, ..
                } = node.effect.as_ref()
                {
                    if prohibits(static_abilities, left)? {
                        return Some(true);
                    }
                }
                next = node.sub_ability.as_deref();
            }
        }
        Some(false)
    }
    let lookup = |id: &ObjectId, left: &mut usize| {
        *left = left.checked_sub(1)?;
        state.objects.get(id)
    };
    for id in &state.battlefield {
        let obj = lookup(id, remaining)?;
        // CR 702.26b: phased-out permanents are treated as nonexistent.
        if !obj.is_phased_out() && inspect(obj, remaining)? {
            return Some(true);
        }
    }
    for id in cast_sources {
        if inspect(lookup(id, remaining)?, remaining)? {
            return Some(true);
        }
    }
    if !static_kind_present(state, StaticModeKind::RevealHand)
        && !static_kind_present(state, StaticModeKind::RevealTopOfLibrary)
    {
        return Some(false);
    }
    // CR 701.20a: use current continuous disclosures, not past reveals or looks.
    for id in continuously_revealed_cards(state) {
        let obj = lookup(&id, remaining)?;
        if obj.owner != actor && inspect(obj, remaining)? {
            return Some(true);
        }
    }
    Some(false)
}

pub use swarm::{
    adversarial_swarm_witness, SwarmCombatWitness, SwarmWitnessIndeterminate, SwarmWitnessResult,
    SWARM_WITNESS_MAX_DECLARATIONS,
};
#[cfg(feature = "test-support")]
pub use swarm::{adversarial_swarm_witness_with_counters, SwarmWitnessCounters};
pub use targeted_exchange::{
    is_targeted_exchange_root, root_may_yield_adverse_exchange, targeted_exchange_verdict,
    targeted_exchange_verdict_while, validated_candidate_actions_while, MayGoOn,
    TargetedExchangeVerdict,
};
#[cfg(feature = "test-support")]
pub use targeted_exchange::{targeted_exchange_verdict_with_budget, TargetedExchangeBudget};

/// CR 605.1a + CR 605.3a: whether `action` activates a mana ability — a land's
/// mana ability, a mana source chosen while paying, or an activated ability
/// that is a mana ability, wherever its source is.
pub fn activates_mana_ability(state: &GameState, action: &GameAction) -> bool {
    matches!(
        action,
        GameAction::TapLandForMana { .. } | GameAction::ActivateManaSource { .. }
    ) || casting::activates_mana_ability(state, action)
}

/// Filter `candidate_actions` down to the actions that are actually legal now.
///
/// Runs the default [`FilterPipeline`] — cheap structural checks first, then
/// an `apply_interaction_for_simulation` catch-all. The `cheap ⊆ sim`
/// invariant (enforced by `filter::tests::basic_legality_is_subset_of_simulation`)
/// guarantees that no candidate accepted by the simulation is silently
/// dropped by a cheap filter.
pub fn validated_candidate_actions(state: &GameState) -> Vec<CandidateAction> {
    validated_candidate_actions_with_probe(state, None)
}

/// Return legal candidates owned by one semantic decision-maker. Candidates
/// without an actor remain shared; actor-bearing candidates are validated as
/// that owner's authorized submitter before this filter is applied.
pub fn validated_candidate_actions_for_semantic_owner(
    state: &GameState,
    semantic_owner: PlayerId,
) -> Vec<CandidateAction> {
    crate::game::casting::with_untap_witness_search_scope(|| {
        let pipeline = FilterPipeline::default_pipeline();
        let mut actions = pipeline.apply(
            state,
            candidates::candidate_actions_for_semantic_owner_with_probe(
                state,
                semantic_owner,
                None,
            ),
        );
        actions.sort_by(|a, b| a.action.cmp_stable(&b.action));
        actions
    })
}

pub fn validated_candidate_actions_with_probe(
    state: &GameState,
    probe: Option<&crate::game::casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    crate::game::casting::with_untap_witness_search_scope(|| {
        let pipeline = FilterPipeline::default_pipeline();
        let candidates = {
            let _phase = crate::game::perf_counters::LegalityClonePhaseGuard::enter(
                crate::game::perf_counters::LegalityClonePhase::Generation,
            );
            candidate_actions_with_probe(state, probe)
        };
        let mut actions = pipeline.apply_with_probe(state, candidates, probe);
        // Issue #4878: candidate enumeration must not depend on HashSet/HashMap
        // iteration order leaking into AI tie-breaking downstream. Ordered via the
        // allocation-free `GameAction::cmp_stable` total order (not `Debug` strings).
        actions.sort_by(|a, b| a.action.cmp_stable(&b.action));
        actions
    })
}

/// CR 701.23a + CR 608.2c: A `SelectCards` answering a library search is legal
/// exactly when it meets the submission guard's cardinality, distinct in-pool
/// membership, and printed-text selection constraint (`engine_resolution_choices.rs`,
/// the `SearchChoice` arm). These are decidable without mutating the game, so
/// `SimulationFilter` can skip its clone-and-apply probe for ordinary searches. Mirrors
/// [`structurally_valid_tap_for_convoke_payment`].
///
/// This is load-bearing for a single-card search, where the enumerator issues
/// one candidate per card: against an 88-card library the simulated probe
/// measured ~2.5 ms per candidate — ~217 ms to validate a list whose every
/// entry is legal by construction.
///
/// Conservative by design: `false` only costs a simulation, so any shape this
/// does not fully model must return `false` rather than guess.
pub(crate) fn structurally_valid_search_selection(state: &GameState, action: &GameAction) -> bool {
    let (
        WaitingFor::SearchChoice {
            cards,
            count,
            up_to,
            allows_partial_find,
            constraint,
            ..
        },
        GameAction::SelectCards { cards: chosen },
    ) = (&state.waiting_for, action)
    else {
        return false;
    };

    // A scoped search (Wheel-of-Fate-class "each player searches") routes through
    // `scoped_library_search::submit_selection`, which additionally requires the
    // pick to be in that player's prepared exact-candidate set AND still live.
    // Neither is modeled here, so defer to the simulation.
    if state.pending_scoped_library_search.is_some() {
        return false;
    }

    // CR 701.23b/d: "up to N", hidden-zone stated-quality searches, and explicit
    // stated-quality constraints accept a short or empty pick; a pure quantity
    // search needs exactly `count`.
    let lower_bounded = *up_to || *allows_partial_find || constraint.permits_partial_find();
    let cardinality_ok = if lower_bounded {
        chosen.len() <= *count
    } else {
        chosen.len() == *count
    };
    if !cardinality_ok {
        return false;
    }

    if !crate::game::effects::search_library::selection_is_distinct_subset(chosen, cards) {
        return false;
    }

    crate::game::effects::search_library::selection_satisfies_constraint(state, chosen, constraint)
}

/// CR 608.2d: whether the reducer's submission guard admits a `SelectCards`
/// answering a hand reveal or look (`validate_reveal_selection`, or
/// `declines_reveal_choice` for an optional prompt). Without this arm, a hand
/// published as one answer per card resolves the spell once per card.
///
/// The verdict is the submission guard's, not the apply's: an admitted answer
/// can still fail later in the same action.
///
/// CR 601.2h + CR 602.2b + CR 605.3b: while a cast or an activation is in
/// progress (a Metalworker reveal included), the answer resumes work that can
/// still fail for that answer, so the simulation decides.
pub(crate) fn structurally_valid_reveal_selection(state: &GameState, action: &GameAction) -> bool {
    let (
        WaitingFor::RevealChoice {
            cards,
            optional,
            cardinality,
            purpose,
            ..
        },
        GameAction::SelectCards { cards: chosen },
    ) = (&state.waiting_for, action)
    else {
        return false;
    };

    if state.withholds_priority() {
        return false;
    }

    reveal_hand::declines_reveal_choice(*optional, *cardinality, *purpose, chosen)
        || reveal_hand::validate_reveal_selection(cards, *cardinality, chosen).is_ok()
}

/// CR 702.51a / 702.66a / 702.126a: During `ManaPayment`, every structurally
/// valid `TapForConvoke` candidate is accepted by `apply_as_current` — skip the
/// full-state clone in `SimulationFilter` (issue #3663 Treasure Cruise / Delve).
pub(crate) fn structurally_valid_tap_for_convoke_payment(
    state: &GameState,
    action: &GameAction,
) -> bool {
    use crate::types::game_state::ConvokeMode;
    use crate::types::mana::ManaType;

    let (
        WaitingFor::ManaPayment {
            player,
            convoke_mode: Some(mode),
        },
        GameAction::TapForConvoke {
            object_id,
            mana_type,
        },
    ) = (&state.waiting_for, action)
    else {
        return false;
    };

    let Some(obj) = state.objects.get(object_id) else {
        return false;
    };

    match mode {
        ConvokeMode::Delve => {
            state.is_delve_selectable(*player, *object_id) && *mana_type == ManaType::Colorless
        }
        ConvokeMode::Convoke => {
            if !crate::game::casting::tap_payment_eligible(
                state,
                obj,
                *player,
                ConvokeMode::Convoke,
            ) {
                return false;
            }
            if let Some(color) = mana_sources::mana_type_to_color(*mana_type) {
                if !obj.color.contains(&color) {
                    return false;
                }
                if let Some(shards) = state.pending_cast.as_ref().and_then(|pc| match &pc.cost {
                    crate::types::mana::ManaCost::Cost { shards, .. } => Some(shards.as_slice()),
                    _ => None,
                }) {
                    return shards.iter().any(|shard| shard.contributes_to(color));
                }
                true
            } else {
                *mana_type == ManaType::Colorless
            }
        }
        ConvokeMode::Waterbend => {
            // CR 701.67a: a waterbend tap pays one generic mana of the cost, so
            // it pays colorless only and is legal only while generic mana is
            // left for a tap to pay.
            crate::game::casting::tap_payment_eligible(state, obj, *player, ConvokeMode::Waterbend)
                && *mana_type == ManaType::Colorless
                && crate::game::casting::waterbend_taps_remaining(state, *player) > 0
        }
        ConvokeMode::Improvise => {
            crate::game::casting::tap_payment_eligible(state, obj, *player, ConvokeMode::Improvise)
                && *mana_type == ManaType::Colorless
        }
    }
}

/// CR 608.2d + CR 614.12a: A named choice made while an effect applies, or as a
/// permanent enters, is announced from the prompt's enumerated domain, and the
/// reducer's submission guard admits any member of it
/// (`engine_resolution_choices.rs`, the `NamedChoice` arm) — so
/// `SimulationFilter` skips its clone-and-apply probe on this verdict. Mirrors
/// [`structurally_valid_search_selection`].
///
/// The verdict is the submission guard's, not the apply's: an admitted answer
/// can still fail later in the action, as an energy gain the engine cannot
/// represent does (`EngineError::LifeChangeUnrepresentable`).
///
/// This is load-bearing for creature-type prompts: each of the several hundred
/// enumerated answers (one per known creature type) paid a full `GameState`
/// clone, which is costly on a large board, to re-derive the guard's verdict,
/// which membership alone decides.
///
/// CR 601.2f + CR 601.2h + CR 602.2b: while a cast or activation is in progress
/// (`GameState::withholds_priority`), an answer precedes determining and paying
/// the total cost and could make that cost unpayable, so the simulation stays
/// the authority there.
///
/// Conservative by design: `false` only costs a simulation, so any shape this
/// does not fully model must return `false` rather than guess.
pub(crate) fn structurally_valid_named_choice_answer(
    state: &GameState,
    action: &GameAction,
) -> bool {
    let (
        WaitingFor::NamedChoice {
            choice_type,
            options,
            source,
            ..
        },
        GameAction::ChooseOption { choice },
    ) = (&state.waiting_for, action)
    else {
        return false;
    };

    // CR 601.2f + CR 601.2h + CR 602.2b: an answer given mid-cast or
    // mid-activation resumes cost determination and payment, which can fail
    // for that answer; only the simulation observes that.
    if state.withholds_priority() {
        return false;
    }

    // CR 201.4 + CR 107.1a/b: card names (CR 201.4) and free-entry numbers
    // (CR 107.1a/b) are supplied by the player and validated by rule rather than
    // by option membership, so they stay on the simulation.
    // A closed card-name domain (Garth One-Eye) publishes its options and is
    // validated by membership like any enumerated choice.
    if matches!(choice_type, ChoiceType::CardName { options, .. } if options.is_empty())
        || choice_type.free_entry().is_some()
    {
        return false;
    }

    if !options.iter().any(|option| option == choice) {
        return false;
    }

    // Whole-prompt checks the reducer applies after membership: a source-bound
    // prompt must carry its matching context, and CR 614.12a a pre-entry
    // choice must still answer the live parked entry.
    match source {
        None => true,
        Some(s) if !s.has_matching_context() => false,
        Some(s) => match s.binding {
            NamedChoiceSourceBinding::PendingEntry => {
                crate::game::replacement::pending_entry_named_choice_is_live(state)
            }
            NamedChoiceSourceBinding::ResolutionContext
            | NamedChoiceSourceBinding::ExactObjectAndResolution => true,
        },
    }
}

/// CR 608.2d + CR 614.12a + CR 701.23a + CR 733.2a + CR 733.2b: Whether the pending prompt's
/// submission guard admits `action`, decided without mutating the game, for a library
/// search selection ([`structurally_valid_search_selection`]), a hand-reveal selection
/// ([`structurally_valid_reveal_selection`]), a named choice from the
/// prompt's enumerated domain ([`structurally_valid_named_choice_answer`]), or a declaration or answer
/// to a loop-shortcut offer ([`structurally_valid_shortcut_response`]).
/// `true` means the guard admits the answer; `false` means it rejects it or the
/// shape is not modeled here.
///
/// This is the one authority for those shapes. `SimulationFilter` consults it
/// before its clone-and-apply probe, and phase-ai's planner legality gate
/// consults it outside the filter pipeline, so the verdict reads only the
/// state and the action — never a candidate's actor or semantic owner, nor a
/// cast probe. CR 724.5: under player control, or a latched search control,
/// the controller submits the controlled player's answer; who submits it does
/// not change whether the guard admits it.
///
/// Only prompt-answer shapes with that property belong here. The other
/// `SimulationFilter` hatches (pass, convoke payment, priority activation and
/// cast) are scoped to that filter's own probe. The planner legality gate in
/// phase-ai does not consult them: it admits a pass during
/// `WaitingFor::Priority` by its own arm, without simulating it, and simulates
/// the convoke payment, activation and cast candidates it validates.
///
/// Conservative by design: `false` only costs a simulation.
pub fn structurally_valid_prompt_answer(state: &GameState, action: &GameAction) -> bool {
    structurally_valid_search_selection(state, action)
        || structurally_valid_reveal_selection(state, action)
        || structurally_valid_named_choice_answer(state, action)
        || structurally_valid_shortcut_response(state, action)
}

/// CR 733.2a–c: whether the pending loop-shortcut window admits `action` as the proposer's
/// declaration or a responder's answer, decided without mutating the game; a declaration handed
/// back is not admitted. Every refusal of a responder's answer is a `Shorten`; `Accept` names no
/// place, so it passes every pre-take guard.
///
/// PRE-TAKE GUARDS ARE THE WHOLE CLAIM. An admitted answer can still fail when applied: a
/// `Shorten` at place 0 elides the rest of the poll and takes it at once, the last responder's
/// answer takes it too, and that take can be rejected after the guards (an energy change outside the
/// engine's range, `LifeChangeUnrepresentable`) or fall back to manual play without an error (a
/// departed proposer, whose guard restores priority). That is the same class as an
/// admitted named choice whose energy gain is unrepresentable — the authority's contract is that an
/// admitted answer is one the PROMPT admits, not one the engine can execute, which is why phase-ai's
/// chooser simulates the single answer it submits and re-decides on a rejection
/// (`ai_driver_replaces_a_submitted_creature_type_the_engine_rejects`). On this shape the rejection
/// is pinned by
/// `public_recorded_period_replay_rejects_later_energy_overflow_atomically`, whose hostile
/// overflowing energy gain makes a public `Accept` return that error and restore its entry state.
///
/// CALLS THE REDUCER'S OWN STEP AUTHORITY, not a restatement of it:
/// [`crate::game::engine::shortcut_step`], which `handle_declare_shortcut` and
/// `handle_respond_to_shortcut` take with performed evidence, read here with measured evidence, so
/// the hatch performs no repetition and takes nothing. That price is why the hatch exists: the
/// probe APPLIES the answer, so for the last responder an `Accept` materializes the entire
/// shortcut, which then materializes again when the real answer is applied (issue #10464). A
/// `Shorten` naming no different choice (CR 733.2b) is admitted here, since only the take decides
/// it, and refused when committed.
///
/// `false` for `WaitingFor::RespondToPrecastCopyShortcut`: that window carries no proposal summary,
/// so there is no place and no counted take here to read, and it stays on the simulation path.
pub(crate) fn structurally_valid_shortcut_response(state: &GameState, action: &GameAction) -> bool {
    matches!(
        crate::game::engine::shortcut_step(
            state,
            action,
            crate::game::engine::ShortcutEvidence::Measured
        ),
        Some(Ok(crate::game::engine::ShortcutStep::Polls { .. }
            | crate::game::engine::ShortcutStep::Takes))
    )
}

fn cheap_reject_candidate(state: &GameState, action: &GameAction) -> bool {
    // Ready intentionally has no current acting player, but an active consent
    // grantor may still revoke. The candidate pipeline retains the frozen actor
    // and its SimulationFilter checks that authority before admitting it.
    if let GameAction::RevokeResolveAllConsent {
        epoch,
        representative,
    } = action
    {
        if crate::game::turn_control::resolve_all_granted_submitter(state, *epoch, *representative)
            .is_some()
        {
            return false;
        }
    }
    // CR 103.5 / TL:R 906.6a: For simultaneous-decision states
    // `acting_player()` is None when multiple players are pending. The
    // Priority-branch check below only fires for the Priority variant, so we
    // substitute the first pending player as a representative — downstream
    // dispatch validates the exact pending actor.
    let acting_player = match state.waiting_for.acting_player() {
        Some(p) => p,
        None => {
            let players = state.waiting_for.acting_players();
            if let Some(&first) = players.first() {
                first
            } else {
                return true;
            }
        }
    };

    match (&state.waiting_for, action) {
        // CR 733.2b: the reducer's own refusal of a responder's place.
        (
            WaitingFor::RespondToShortcut {
                player, proposal, ..
            },
            GameAction::RespondToShortcut {
                response: crate::analysis::loop_check::ShortcutResponse::Shorten { at_iteration },
            },
        ) => crate::game::engine::shorten_refusal(
            state,
            proposal,
            *player,
            *at_iteration,
            crate::game::engine::ShortcutEvidence::Measured,
        )
        .is_some(),
        (WaitingFor::Priority { player }, _) if *player != acting_player => true,
        (WaitingFor::Priority { .. }, GameAction::CastSpell { object_id, .. })
        | (WaitingFor::Priority { .. }, GameAction::Foretell { object_id, .. })
        | (WaitingFor::Priority { .. }, GameAction::PlayLand { object_id, .. })
        | (WaitingFor::Priority { .. }, GameAction::UnlockRoomDoor { object_id, .. })
        | (WaitingFor::Priority { .. }, GameAction::Transform { object_id })
        | (WaitingFor::Priority { .. }, GameAction::TurnFaceUp { object_id, .. })
        | (WaitingFor::Priority { .. }, GameAction::PlayFaceDown { object_id, .. })
        | (
            WaitingFor::Priority { .. },
            GameAction::TapLandForMana {
                selection:
                    crate::types::mana::ManaSourceSelection {
                        source: crate::types::identifiers::ObjectIncarnationRef { object_id, .. },
                        ..
                    },
                    ..
            },
        )
        | (
            WaitingFor::Priority { .. },
            GameAction::ActivateManaSource {
                selection:
                    crate::types::mana::ManaSourceSelection {
                        source: crate::types::identifiers::ObjectIncarnationRef { object_id, .. },
                        ..
                    },
            },
        )
        | (WaitingFor::Priority { .. }, GameAction::UntapLandForMana { object_id })
        | (
            WaitingFor::Priority { .. },
            GameAction::ActivateNinjutsu {
                ninjutsu_object_id: object_id,
                ..
            },
        ) => !state.objects.contains_key(object_id),
        (WaitingFor::Priority { .. }, GameAction::ActivateAbility { source_id, .. })
        | (
            WaitingFor::Priority { .. },
            GameAction::CrewVehicle {
                vehicle_id: source_id,
                ..
            },
        )
        | (
            WaitingFor::Priority { .. },
            GameAction::ActivateStation {
                spacecraft_id: source_id,
                ..
            },
        )
        | (
            WaitingFor::Priority { .. },
            GameAction::Equip {
                equipment_id: source_id,
                ..
            },
        )
        | (WaitingFor::Priority { .. }, GameAction::ChooseRingBearer { target: source_id }) => {
            !state.objects.contains_key(source_id)
        }
        (
            WaitingFor::ReplacementChoice {
                candidate_count, ..
            },
            GameAction::ChooseReplacement { index },
        ) => *index >= *candidate_count,
        (WaitingFor::ReplacementChoice { .. }, GameAction::ChooseReplacementAndRemember { choice }) => {
            !crate::game::replacement::validate_remembered_replacement(state, choice)
        }
        // CR 603.3b: Order must be a permutation of 0..triggers.len() — same
        // validity check the engine handler enforces. Reject early so the
        // simulation filter never fires a known-rejected action.
        (WaitingFor::OrderTriggers { triggers, .. }, GameAction::OrderTriggers { order }) => {
            !crate::game::triggers::is_valid_permutation(order, triggers.len())
        }
        // CR 601.2b + CR 601.2f: same strict-permutation check the engine
        // handler enforces, plus the announcement's legality against the
        // prompt's own hybrid symbols (CR 107.4e).
        (
            WaitingFor::OrderCostReductions {
                reductions,
                hybrid_symbols,
                ..
            },
            GameAction::OrderCostReductions {
                order,
                hybrid_announcement,
            },
        ) => {
            !crate::game::triggers::is_valid_permutation(order, reductions.len())
                || (!hybrid_announcement.is_empty()
                    && (hybrid_announcement.len() != hybrid_symbols.len()
                        || hybrid_announcement.iter().zip(hybrid_symbols).any(
                            |(announced, symbol)| {
                                !symbol
                                    .announceable_halves()
                                    .is_some_and(|halves| halves.contains(announced))
                            },
                        )))
        }
        (
            WaitingFor::CopyTargetChoice { valid_targets, .. },
            GameAction::ChooseTarget { target },
        ) => !matches_target_choice(target, valid_targets),
        (WaitingFor::ExploreChoice { choosable, .. }, GameAction::ChooseTarget { target }) => {
            !matches_target_choice(target, choosable)
        }
        // CR 303.4 + CR 303.4g + CR 115.1: Validate the chosen attach target
        // for a return-as-Aura pick against the engine-computed legal list.
        (
            WaitingFor::ReturnAsAuraTarget { legal_targets, .. },
            GameAction::ChooseTarget { target },
        ) => !matches_waiting_target_choice(legal_targets, target),
        (WaitingFor::TargetSelection { selection, .. }, GameAction::ChooseTarget { target })
        | (
            WaitingFor::TriggerTargetSelection { selection, .. },
            GameAction::ChooseTarget { target },
        ) => !matches_waiting_target_choice(selection.current_legal_targets.as_slice(), target),
        (WaitingFor::ModeChoice { modal, .. }, GameAction::SelectModes { indices })
        | (WaitingFor::AbilityModeChoice { modal, .. }, GameAction::SelectModes { indices }) => {
            indices.iter().any(|index| *index >= modal.mode_count)
                || indices.len() < modal.min_choices
                || indices.len() > modal.max_choices
        }
        (
            WaitingFor::PhyrexianPayment { shards, .. },
            GameAction::SubmitPhyrexianChoices { choices },
        ) => {
            if choices.len() != shards.len() {
                return true;
            }
            use crate::types::game_state::{ShardChoice, ShardOptions};
            choices.iter().zip(shards.iter()).any(|(choice, shard)| {
                matches!(
                    (choice, shard.options),
                    (ShardChoice::PayLife, ShardOptions::ManaOnly)
                        | (ShardChoice::PayMana, ShardOptions::LifeOnly)
                )
            })
        }
        (WaitingFor::NamedChoice { options, .. }, GameAction::ChooseOption { choice }) => {
            !options.is_empty() && !options.iter().any(|option| option == choice)
        }
        (WaitingFor::ChooseOneOfBranch { branches, .. }, GameAction::ChooseBranch { index }) => {
            *index >= branches.len()
        }
        (
            WaitingFor::ActivationCostOneOfChoice {
                player,
                costs,
                pending_cast,
            },
            GameAction::ChooseActivationCostBranch { index },
        ) => costs.get(*index).is_none_or(|cost| {
            !casting::activation_one_of_branch_payable(state, *player, pending_cast, cost)
        }),
        (
            WaitingFor::DamageSourceChoice { options, .. },
            GameAction::ChooseDamageSource { source },
        ) => !options.contains(source),
        (WaitingFor::LearnChoice { hand_cards, .. }, GameAction::LearnDecision { choice }) => {
            match choice {
                crate::types::actions::LearnOption::Rummage { card_id } => {
                    !hand_cards.contains(card_id) || !state.objects.contains_key(card_id)
                }
                crate::types::actions::LearnOption::Skip => false,
            }
        }
        (
            WaitingFor::OutsideGameChoice {
                choices,
                count,
                up_to,
                constraint,
                ..
            },
            GameAction::ChooseOutsideGameCards { selections },
        ) => {
            use crate::types::actions::OutsideGameSelection;
            use crate::types::game_state::OutsideGameChoiceSource;
            let valid_count = if *up_to {
                selections.len() <= *count
            } else {
                selections.len() == *count
            };
            let mut sideboard_counts: HashMap<usize, usize> = HashMap::new();
            let mut limited_basic_counts: HashMap<
                crate::types::ability::BasicLandType,
                usize,
            > = HashMap::new();
            let mut exile_seen: HashSet<ObjectId> = HashSet::new();
            let mut exile_dup = false;
            let mut pack_slots_seen: HashSet<usize> = HashSet::new();
            let mut pack_slot_dup = false;
            let mut companion_selections = 0usize;
            for selection in selections {
                match selection {
                    OutsideGameSelection::Sideboard { sideboard_index } => {
                        *sideboard_counts.entry(*sideboard_index).or_insert(0) += 1;
                    }
                    OutsideGameSelection::LimitedBasicLand { land_type } => {
                        *limited_basic_counts.entry(*land_type).or_insert(0) += 1;
                    }
                    OutsideGameSelection::FaceUpExile { object_id } => {
                        if !exile_seen.insert(*object_id) {
                            exile_dup = true;
                        }
                    }
                    OutsideGameSelection::BoosterPack { pack_slot } => {
                        if !pack_slots_seen.insert(*pack_slot) {
                            pack_slot_dup = true;
                        }
                    }
                    OutsideGameSelection::Companion => companion_selections += 1,
                }
            }
            let bad_companion = companion_selections > 1
                || (companion_selections == 1
                    && !choices.iter().any(|choice| {
                        matches!(choice.source, OutsideGameChoiceSource::Companion { .. })
                    }));
            let bad_sideboard = sideboard_counts.iter().any(|(idx, count)| {
                choices
                    .iter()
                    .find(|choice| {
                        matches!(
                            &choice.source,
                            OutsideGameChoiceSource::Sideboard { sideboard_index, .. }
                                if sideboard_index == idx
                        )
                    })
                    .is_none_or(|choice| *count > choice.count as usize)
            });
            let bad_limited_basic = limited_basic_counts.iter().any(|(land_type, count)| {
                choices
                    .iter()
                    .find(|choice| {
                        matches!(
                            &choice.source,
                            OutsideGameChoiceSource::LimitedBasicLand { land_type: lt, .. }
                                if lt == land_type
                        )
                    })
                    .is_none_or(|choice| *count > choice.count as usize)
            });
            let bad_exile =
                exile_seen.iter().any(|object_id| {
                    !choices.iter().any(|choice| matches!(
                    &choice.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id: oid } if oid == object_id
                ))
                });
            let bad_pack_slot = pack_slots_seen.iter().any(|pack_slot| {
                !choices.iter().any(|choice| matches!(
                    &choice.source,
                    OutsideGameChoiceSource::BoosterPack { pack_slot: slot, .. } if slot == pack_slot
                ))
            });
            !valid_count
                || exile_dup
                || pack_slot_dup
                || bad_sideboard
                || bad_limited_basic
                || bad_exile
                || bad_pack_slot
                || bad_companion
                || !crate::game::effects::search_outside_game::selection_satisfies_constraint(
                    state, choices, selections, constraint,
                )
        }
        (WaitingFor::PairChoice { choices, .. }, GameAction::ChoosePair { partner }) => {
            partner.is_some_and(|partner| !choices.contains(&partner))
        }
        (
            WaitingFor::CastOffer {
                kind: CastOfferKind::Discover { .. },
                ..
            },
            GameAction::DiscoverChoice { .. },
        )
        | (
            WaitingFor::CastOffer {
                kind: CastOfferKind::GraveyardPaidCast { .. },
                ..
            },
            GameAction::GraveyardPaidCastChoice { .. },
        )
        | (WaitingFor::RevealUntilKeptChoice { .. }, GameAction::DecideOptionalEffect { .. })
        | (WaitingFor::RepeatDecision { .. }, GameAction::DecideOptionalEffect { .. })
        | (
            WaitingFor::CastOffer {
                kind: CastOfferKind::Cascade { .. },
                ..
            },
            GameAction::CascadeChoice { .. },
        )
        | (WaitingFor::MulliganDecision { .. }, GameAction::MulliganDecision { .. })
        | (WaitingFor::BetweenGamesChoosePlayDraw { .. }, GameAction::ChoosePlayDraw { .. })
        | (WaitingFor::ChooseStartingPlayer { .. }, GameAction::ChooseStartingPlayer { .. })
        | (WaitingFor::ChooseDrawStepOrder { .. }, GameAction::ChooseDrawStepPlayer { .. })
        | (WaitingFor::TopOrBottomChoice { .. }, GameAction::ChooseTopOrBottom { .. })
        | (WaitingFor::ClashChooseOpponent { .. }, GameAction::ChooseClashOpponent { .. })
        | (
            WaitingFor::ChooseFromZoneOpponentChooser { .. },
            GameAction::ChooseZoneOpponentChooser { .. },
        )
        | (WaitingFor::ClashCardPlacement { .. }, GameAction::ChooseTopOrBottom { .. })
        | (WaitingFor::OptionalCostChoice { .. }, GameAction::DecideOptionalCost { .. })
        | (WaitingFor::SpliceOffer { .. }, GameAction::RespondToSpliceOffer { .. })
        | (WaitingFor::DefilerPayment { .. }, GameAction::DecideOptionalCost { .. })
        | (WaitingFor::OptionalEffectChoice { .. }, GameAction::DecideOptionalEffect { .. })
        | (
            WaitingFor::OptionalEffectChoice {
                may_trigger_key: Some(_),
                ..
            },
            GameAction::DecideOptionalEffectAndRemember { .. },
        )
        | (WaitingFor::OpponentMayChoice { .. }, GameAction::DecideOptionalEffect { .. })
        | (WaitingFor::TributeChoice { .. }, GameAction::DecideOptionalEffect { .. })
        | (WaitingFor::UnlessPayment { .. }, GameAction::PayUnlessCost { .. })
        | (
            WaitingFor::UnlessBlightChoice { .. },
            GameAction::PayUnlessCost { pay: false },
        )
        | (WaitingFor::UnlessPaymentChooseCost { .. }, GameAction::ChooseUnlessCostBranch { .. })
        | (WaitingFor::CombatTaxPayment { .. }, GameAction::PayCombatTax { .. })
        | (
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            },
            GameAction::ChooseAdventureFace { .. },
        )
        | (WaitingFor::ModalFaceChoice { .. }, GameAction::ChooseModalFace { .. })
        | (WaitingFor::AlternativeCastChoice { .. }, GameAction::ChooseAlternativeCast { .. })
        | (WaitingFor::CastingVariantChoice { .. }, GameAction::ChooseCastingVariant { .. }) => {
            false
        }
        // CR 107.1c + CR 107.14: Submitted amount must fall within [min, max].
        (WaitingFor::PayAmountChoice { min, max, .. }, GameAction::SubmitPayAmount { amount }) => {
            *amount < *min || *amount > *max
        }
        // CR 103.5: SelectCards is invalid if (a) no pending entry exists for
        // any player whose hand contains all the selected cards, or (b) the
        // count doesn't match the pending entry's owed bottom count. Because
        // the actor identity is carried via authorization upstream, this filter
        // only validates the count against any pending entry whose hand fits.
        (WaitingFor::MulliganDecision { pending, .. }, GameAction::SelectCards { cards }) => {
            pending.iter().all(|entry| match &entry.phase {
                MulliganDecisionPhase::Declare => true,
                MulliganDecisionPhase::BottomCards { count, then } => {
                    let excluded_hit = matches!(
                        then,
                        PendingMulliganAction::UseSerumPowder { object_id } if cards.contains(object_id)
                    );
                    excluded_hit
                        || selection_mismatch(
                            cards,
                            &state.players[entry.player.0 as usize].hand,
                            Some((*count).into()),
                        )
                }
            })
        }
        (WaitingFor::OpeningHandBottomCards { pending, .. }, GameAction::SelectCards { cards }) => {
            pending.iter().all(|entry| {
                selection_mismatch(
                    cards,
                    &state.players[entry.player.0 as usize].hand,
                    Some(entry.count.into()),
                )
            })
        }
        (
            WaitingFor::LibraryTopArrangement { sets, .. },
            GameAction::ArrangeLibraryTop { arrangements },
        ) => crate::game::engine_resolution_choices::validate_library_top_arrangement(
            state, sets, arrangements,
        ).is_err(),
        (
            WaitingFor::ScryChoice { player: _, cards },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, None),
        (
            WaitingFor::ArrangePlanarDeckTopChoice {
                player: _,
                cards,
                keep_on_top,
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, Some(*keep_on_top)),
        (
            WaitingFor::SurveilChoice { player: _, cards },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, None),
        (
            WaitingFor::RevealChoice {
                player: _,
                cards,
                optional,
                cardinality,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 701.20a: Optional reveals accept an empty selection as "decline".
            if *optional && chosen.is_empty() {
                false
            } else {
                // CR 608.2d: the published cardinality bounds the selection —
                // exactly `count` cards, or (CR 107.1c) any subset for "any number".
                let exact_count = match cardinality {
                    crate::types::ability::ObjectSelectionCardinality::Exactly { count } => {
                        Some(*count as usize)
                    }
                    crate::types::ability::ObjectSelectionCardinality::AnyNumber => None,
                };
                selection_mismatch(chosen, cards, exact_count)
            }
        }
        (
            WaitingFor::SearchChoice {
                player: _,
                cards,
                count,
                up_to,
                allows_partial_find,
                constraint,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 701.23b vs CR 701.23d: hidden-zone stated-quality searches,
            // explicit stated-quality constraints, and "up to" searches may
            // legally find fewer cards than requested — including none. Mirror
            // the submission guard / candidate generation lower bound so the
            // validated legal-action path does not drop legal short picks.
            let lower_bounded = *up_to || *allows_partial_find || constraint.permits_partial_find();
            let invalid_count = if lower_bounded {
                chosen.len() > *count
            } else {
                chosen.len() != *count
            };
            invalid_count
                || !crate::game::effects::search_library::selection_is_distinct_subset(chosen, cards)
        }
        (
            WaitingFor::ChooseFromZoneChoice {
                player: _,
                cards,
                count,
                up_to,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 608.2d: "Up to" permits smaller legal selections while retaining the count ceiling.
            let exact = if *up_to { None } else { Some(*count) };
            selection_mismatch(chosen, cards, exact) || (*up_to && chosen.len() > *count)
        }
        (
            WaitingFor::ConniveDiscard {
                player: _,
                cards,
                count,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        )
        | (
            WaitingFor::DiscardToHandSize {
                player: _,
                cards,
                count,
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, Some(*count)),
        // CR 118.3: Single-object RemoveCounter chooses exactly one counter source.
        (
            WaitingFor::PayCost {
                kind:
                    PayCostKind::RemoveCounter {
                        selection: CounterCostSelection::SingleObject,
                        ..
                    },
                choices,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, choices, Some(1)),
        // CR 118.3: "from among" RemoveCounter submits exact per-object
        // counter counts, not a bare object selection.
        (
            WaitingFor::PayCost {
                kind:
                    PayCostKind::RemoveCounter {
                        selection: CounterCostSelection::AmongObjects,
                        count,
                        ..
                    },
                choices,
                ..
            },
            GameAction::ChooseRemoveCounterCostDistribution { distribution },
        ) => remove_counter_distribution_mismatch(distribution, choices, *count),
        (
            WaitingFor::PayCost {
                kind:
                    PayCostKind::RemoveCounter {
                        selection: CounterCostSelection::AmongObjects,
                        ..
                    },
                ..
            },
            GameAction::SelectCards { .. },
        ) => true,
        // CR 118.3: Sacrifice and optional zone-exile costs honor the
        // [min_count, count] range.
        (
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice | PayCostKind::ExileFromZone { .. },
                choices,
                count,
                min_count,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            selection_mismatch(chosen, choices, None)
                || chosen.len() < *min_count
                || chosen.len() > *count
        }
        // CR 601.2f + CR 107.1b + CR 208.1: the aggregate Crew/Saddle/Teamwork
        // tap cost accepts ANY creature subset (drawn from `choices`, no
        // duplicates) whose summed CURRENT SIGNED power satisfies the
        // advertised comparator — not a fixed cardinality. Evaluates through
        // the same signed total + `satisfied_by` the payment validator
        // (`handle_tap_creatures_for_spell_cost`) uses, so both seams agree
        // on which subsets are legal. The `Fixed`/`VariableX`/`AnyNumber`
        // forms are handled by the range arm immediately below.
        (
            WaitingFor::PayCost {
                kind:
                    PayCostKind::TapCreatures {
                        mode: TapCreaturesSelectionMode::Aggregate(aggregate),
                        ..
                    },
                choices,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let total =
                crate::game::casting_costs::tap_creatures_signed_total_power(state, chosen);
            selection_mismatch(chosen, choices, None) || !aggregate.satisfied_by(total)
        }
        // CR 107.3a + CR 118.3: the Fixed/VariableX/AnyNumber tap-creatures forms honor the
        // [min_count, count] range exactly like the Sacrifice/ExileFromZone arm
        // above — a fixed (non-X) requirement has min_count == count, so this
        // subsumes the exact-match case unchanged; the X-sentinel form additionally
        // permits any count in between, letting the AI consider a non-maximal X.
        (
            WaitingFor::PayCost {
                kind:
                    PayCostKind::TapCreatures {
                        mode:
                            TapCreaturesSelectionMode::Fixed
                            | TapCreaturesSelectionMode::VariableX
                            | TapCreaturesSelectionMode::AnyNumber,
                        ..
                    },
                choices,
                count,
                min_count,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            selection_mismatch(chosen, choices, None)
                || chosen.len() < *min_count
                || chosen.len() > *count
        }
        // CR 118.3 + CR 605.3b: every other PayCost kind selects exactly `count`.
        (WaitingFor::PayCost { choices, count, .. }, GameAction::SelectCards { cards: chosen }) => {
            selection_mismatch(chosen, choices, Some(*count))
        }
        // CR 701.68a: Blight always selects exactly one creature, regardless of N.
        (
            WaitingFor::BlightChoice { creatures, player, counters, .. }
            | WaitingFor::UnlessBlightChoice { creatures, player, counters, .. },
            GameAction::SelectCards { cards: chosen },
        ) => crate::game::effects::blight::validate_blight_selection(
            state, *player, *counters, creatures, chosen,
        ).is_err(),
        (
            WaitingFor::EffectZoneChoice {
                player: _,
                cards,
                count,
                up_to,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let exact = if *up_to { None } else { Some(*count) };
            selection_mismatch(chosen, cards, exact) || (*up_to && chosen.len() > *count)
        }
        (
            WaitingFor::DiscardChoice {
                player: _,
                cards,
                count,
                up_to,
                min_count,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // An "up to" choice spans `min_count..=count` (0 for "any number", CR 107.1c; 1 for "one or more").
            let exact = if *up_to { None } else { Some(*count) };
            selection_mismatch(chosen, cards, exact)
                || (*up_to && chosen.len() > *count)
                || (*up_to && chosen.len() < *min_count)
        }
        // Turtle Team-Up: like DiscardChoice, plus the contribution floor
        // (Krang's minimum) when `up_to`.
        | (
            WaitingFor::HeroEventChoice {
                player: _,
                cards,
                count,
                up_to,
                min,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let exact = if *up_to { None } else { Some(*count) };
            selection_mismatch(chosen, cards, exact)
                || (*up_to && chosen.len() > *count)
                || (*up_to && chosen.len() < *min)
        }
        (
            WaitingFor::DrawnThisTurnTopdeckChoice {
                cards,
                count,
                min_count,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            selection_mismatch(chosen, cards, None)
                || chosen.len() > *count
                || chosen.len() < *min_count
        }
        (
            WaitingFor::DigChoice {
                player: _,
                selectable_cards,
                keep_count,
                up_to,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let exact = if *up_to {
                None
            } else {
                Some((*keep_count).min(selectable_cards.len()))
            };
            selection_mismatch(chosen, selectable_cards, exact)
                || (*up_to && chosen.len() > *keep_count)
        }
        // CR 401.2 + CR 401.4 + CR 608.2c: the response is a full ARRANGEMENT
        // of the fixed remainder pile, not a subset of it — the leading
        // `top_count` entries take the library top and the rest take the
        // bottom. So the legality gate is "exactly the whole pile, no
        // duplicates", the same gate the sibling `RippleBottomOrder`
        // permutation uses.
        (
            WaitingFor::DigRestSplitChoice { cards, .. },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, Some(cards.len())),
        (
            WaitingFor::CollectEvidenceChoice {
                player: _, cards, ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, None),
        (
            WaitingFor::WardDiscardChoice {
                player: _, cards, ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, Some(1)),
        (
            WaitingFor::WardSacrificeChoice {
                player: _,
                permanents: cards,
                min_total_power,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            selection_mismatch(
                chosen,
                cards,
                if min_total_power.is_some() {
                    None
                } else {
                    Some(1)
                },
            ) || min_total_power.is_some_and(|threshold| {
                crate::game::sacrifice::selected_total_power(state, chosen) < threshold
            })
        }
        (
            WaitingFor::ManifestDreadChoice {
                player: _, cards, ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => selection_mismatch(chosen, cards, Some(1)),
        (
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                ..
            },
            GameAction::DeclareAttackers { attacks, .. },
        ) => {
            *player != acting_player
                || attacks.iter().any(|(attacker, _)| {
                    !valid_attacker_ids.contains(attacker) || !state.objects.contains_key(attacker)
                })
        }
        (
            WaitingFor::DeclareBlockers {
                player,
                valid_blocker_ids,
                valid_block_targets,
                ..
            },
            GameAction::DeclareBlockers { assignments },
        ) => {
            *player != acting_player
                || assignments.iter().any(|(blocker, attacker)| {
                    !valid_blocker_ids.contains(blocker)
                        || !state.objects.contains_key(blocker)
                        || !state.objects.contains_key(attacker)
                        || !valid_block_targets
                            .get(blocker)
                            .is_some_and(|targets| targets.contains(attacker))
                })
        }
        _ => false,
    }
}

fn selection_mismatch<'a>(
    chosen: &[ObjectId],
    options: impl IntoIterator<Item = &'a ObjectId>,
    exact_count: Option<usize>,
) -> bool {
    if exact_count.is_some_and(|count| chosen.len() != count) {
        return true;
    }
    let option_set: HashSet<ObjectId> = options.into_iter().copied().collect();
    let mut seen = HashSet::new();
    chosen
        .iter()
        .any(|card| !option_set.contains(card) || !seen.insert(*card))
}

fn remove_counter_distribution_mismatch(
    distribution: &[crate::types::game_state::CounterCostChoice],
    choices: &[ObjectId],
    count: u32,
) -> bool {
    let mut total = 0u32;
    let mut seen = HashSet::new();
    distribution.is_empty()
        || distribution.iter().any(|choice| {
            if choice.count == 0
                || !choices.contains(&choice.object_id)
                || !seen.insert((choice.object_id, choice.counter_type.clone()))
            {
                return true;
            }
            total = total.saturating_add(choice.count);
            false
        })
        || total != count
}

fn matches_target_choice(
    target: &Option<crate::types::ability::TargetRef>,
    valid_targets: &[ObjectId],
) -> bool {
    match target {
        Some(crate::types::ability::TargetRef::Object(target_id)) => {
            valid_targets.contains(target_id)
        }
        _ => false,
    }
}

fn matches_waiting_target_choice(
    valid_targets: &[crate::types::ability::TargetRef],
    target: &Option<crate::types::ability::TargetRef>,
) -> bool {
    match target {
        Some(target) => valid_targets.contains(target),
        None => true,
    }
}

/// True when an `ActivateAbility` action is a meaningful priority decision.
///
/// Non-mana abilities are always meaningful. Mana abilities are meaningful only
/// when their penalty axis says so (today: sacrifice-for-mana per CR 605.3a +
/// CR 603.6, issue #544).
fn activate_ability_is_meaningful_priority(
    state: &GameState,
    source_id: ObjectId,
    ability_index: usize,
) -> bool {
    state.objects.get(&source_id).is_some_and(|obj| {
        obj.abilities.get(ability_index).is_some_and(|ability| {
            !mana_abilities::is_mana_ability(ability)
                || mana_sources::object_mana_ability_penalty(state, source_id, ability)
                    .is_meaningful_priority_activation()
        })
    })
}

fn land_mana_options_for_priority(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
    aura_sources: &[ObjectId],
    mana_activation_gates: &mana_abilities::ManaActivationGates,
) -> Vec<mana_sources::ManaSourceOption> {
    mana_sources::activatable_land_mana_options_indexed_gated(
        state,
        object_id,
        player,
        aura_sources,
        mana_activation_gates,
    )
}

fn resolve_mana_option_for_trigger_probe(
    probe: &mut GameState,
    player: PlayerId,
    option: &mana_sources::ManaSourceOption,
) -> bool {
    let deferred_before = probe.deferred_triggers.len();
    let mut events = Vec::new();
    let Ok(waiting) = mana_sources::activate_mana_source_option_with_output_and_settle(
        probe,
        player,
        option,
        crate::types::mana::ManaSourceOutput::Concrete(option.mana_type),
        &mut events,
        crate::types::game_state::ManaAbilityResume::Priority,
    ) else {
        return false;
    };
    probe.waiting_for = waiting;
    triggers::simulated_action_would_queue_non_mana_trigger(probe, deferred_before, &events)
}

fn activate_mana_action_would_queue_non_mana_trigger(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    aura_sources: &[ObjectId],
    mana_activation_gates: &mana_abilities::ManaActivationGates,
) -> bool {
    let Some(obj) = state.objects.get(&source_id) else {
        return false;
    };

    if obj.card_types.core_types.contains(&CoreType::Land) {
        let options = land_mana_options_for_priority(
            state,
            player,
            source_id,
            aura_sources,
            mana_activation_gates,
        );
        let matching_options = options
            .iter()
            .filter(|option| option.ability_index == Some(ability_index))
            .collect::<Vec<_>>();
        if !matching_options.is_empty() {
            return matching_options.iter().any(|option| {
                let mut probe = state.clone();
                mana_abilities::follow_mana_tails_on_copy(&mut probe);
                resolve_mana_option_for_trigger_probe(&mut probe, player, option)
            });
        }
    }

    let Some(ability_def) = obj.abilities.get(ability_index).cloned() else {
        return false;
    };
    let mut probe = state.clone();
    mana_abilities::follow_mana_tails_on_copy(&mut probe);
    let deferred_before = probe.deferred_triggers.len();
    let mut events = Vec::new();
    if mana_abilities::resolve_mana_ability(
        &mut probe,
        source_id,
        player,
        &ability_def,
        &mut events,
        None,
    )
    .is_err()
    {
        return false;
    }
    triggers::simulated_action_would_queue_non_mana_trigger(&mut probe, deferred_before, &events)
}

fn tap_land_action_would_queue_non_mana_trigger(
    state: &GameState,
    player: PlayerId,
    object_id: ObjectId,
    aura_sources: &[ObjectId],
    mana_activation_gates: &mana_abilities::ManaActivationGates,
) -> bool {
    land_mana_options_for_priority(
        state,
        player,
        object_id,
        aura_sources,
        mana_activation_gates,
    )
    .iter()
    .any(|option| {
        option.penalty.is_meaningful_priority_activation() || {
            let mut probe = state.clone();
            mana_abilities::follow_mana_tails_on_copy(&mut probe);
            resolve_mana_option_for_trigger_probe(&mut probe, player, option)
        }
    })
}

fn grouped_mana_requires_priority(state: &GameState, player: PlayerId) -> bool {
    let aura_sources = mana_sources::taps_for_mana_trigger_sources(state);
    let mana_activation_gates =
        mana_abilities::ManaActivationGates::compute_for(state, ManaActivationPurpose::Explicit);

    mana_sources::mana_actions_for_player(state, player, ManaActivationPurpose::Explicit)
        .iter()
        .any(|action| match action {
            GameAction::TapLandForMana { selection, .. } => {
                tap_land_action_would_queue_non_mana_trigger(
                    state,
                    player,
                    selection.source.object_id,
                    &aura_sources,
                    &mana_activation_gates,
                )
            }
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } => activate_mana_action_would_queue_non_mana_trigger(
                state,
                player,
                *source_id,
                *ability_index,
                &aura_sources,
                &mana_activation_gates,
            ),
            GameAction::ActivateManaSource { selection } => {
                selection.ability_index.is_some_and(|ability_index| {
                    activate_mana_action_would_queue_non_mana_trigger(
                        state,
                        player,
                        selection.source.object_id,
                        ability_index,
                        &aura_sources,
                        &mana_activation_gates,
                    )
                })
            }
            _ => false,
        })
}

/// The flat-list half of [`has_meaningful_priority_action`]: any non-pass,
/// non-standalone-mana priority action in the caller-supplied `actions` list
/// (or a sacrifice-for-mana injected into the flat list by a test/probe).
/// Extracted so the auto-pass gate and the CR 733.5 loop-shortcut firewall
/// classifier consume the SAME primitive and cannot drift.
fn flat_actions_have_meaningful_priority(state: &GameState, actions: &[GameAction]) -> bool {
    actions
        .iter()
        .any(|action| match classify_flat_priority_action(action) {
            FlatPriorityActionClass::Pass => false,
            FlatPriorityActionClass::ActivateAbility {
                source_id,
                ability_index,
            } => activate_ability_is_meaningful_priority(state, source_id, ability_index),
            FlatPriorityActionClass::CastSpell
            | FlatPriorityActionClass::EndContinuousEffect
            | FlatPriorityActionClass::Other => true,
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlatPriorityActionClass {
    Pass,
    CastSpell,
    ActivateAbility {
        source_id: ObjectId,
        ability_index: usize,
    },
    EndContinuousEffect,
    Other,
}

/// Exhaustive classifier shared by both flat priority predicates.
///
/// Keeping the full [`GameAction`] census here makes a newly added action fail
/// compilation until its loop-firewall and auto-pass semantics are reviewed.
fn classify_flat_priority_action(action: &GameAction) -> FlatPriorityActionClass {
    match action {
        GameAction::PassPriority => FlatPriorityActionClass::Pass,
        GameAction::CastSpell { .. } => FlatPriorityActionClass::CastSpell,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => FlatPriorityActionClass::ActivateAbility {
            source_id: *source_id,
            ability_index: *ability_index,
        },
        // CR 116.2c + CR 733.4 + CR 104.4b: paying to end an effect is
        // optional, so it is meaningful to the loop firewall even though the
        // own-upkeep/draw classifier below deliberately auto-passes it.
        GameAction::EndContinuousEffect { .. } => FlatPriorityActionClass::EndContinuousEffect,
        GameAction::ChooseMeldPair { .. }
        | GameAction::ChooseEntryAttackTarget { .. }
        | GameAction::PlayLand { .. }
        | GameAction::Foretell { .. }
        | GameAction::DeclareAttackers { .. }
        | GameAction::DeclareBlockers { .. }
        | GameAction::ChooseUntap { .. }
        | GameAction::ChooseExert { .. }
        | GameAction::ChooseEnlist { .. }
        | GameAction::ChooseClashOpponent { .. }
        | GameAction::ChooseZoneOpponentChooser { .. }
        | GameAction::ChoosePileOpponent { .. }
        | GameAction::ChooseAnnouncingOpponent { .. }
        | GameAction::ChooseGiftRecipient { .. }
        | GameAction::ChooseAssistPlayer { .. }
        | GameAction::CommitAssistPayment { .. }
        | GameAction::MulliganDecision { .. }
        | GameAction::ReorderHand { .. }
        | GameAction::TapLandForMana { .. }
        | GameAction::ActivateManaSource { .. }
        | GameAction::BackToManaPayment
        | GameAction::UntapLandForMana { .. }
        | GameAction::SpendPoolMana { .. }
        | GameAction::UnspendPoolMana { .. }
        | GameAction::SelectCards { .. }
        | GameAction::ChooseRemoveCounterCostDistribution { .. }
        | GameAction::SelectCoinFlips { .. }
        | GameAction::SelectDieRolls { .. }
        | GameAction::ChooseOutsideGameCards { .. }
        | GameAction::SelectTargets { .. }
        | GameAction::ChooseTarget { .. }
        | GameAction::ChooseReplacement { .. }
        | GameAction::ChooseReplacementAndRemember { .. }
        | GameAction::ChooseEntryController { .. }
        | GameAction::OrderTriggers { .. }
        | GameAction::OrderCostReductions { .. }
        | GameAction::CancelCast
        | GameAction::Equip { .. }
        | GameAction::CrewVehicle { .. }
        | GameAction::ActivateStation { .. }
        | GameAction::SaddleMount { .. }
        | GameAction::Transform { .. }
        | GameAction::PlayFaceDown { .. }
        | GameAction::TurnFaceUp { .. }
        | GameAction::SubmitSideboard { .. }
        | GameAction::ChoosePlayDraw { .. }
        | GameAction::ChooseStartingPlayer { .. }
        | GameAction::ChooseDrawStepPlayer { .. }
        | GameAction::ChooseOption { .. }
        | GameAction::SubmitBid { .. }
        | GameAction::SubmitVoteCandidate { .. }
        | GameAction::SubmitSpellbookDraft { .. }
        | GameAction::SubmitPilePartition { .. }
        | GameAction::ChoosePile { .. }
        | GameAction::ChooseBranch { .. }
        | GameAction::SubmitLifeRedistribution { .. }
        | GameAction::ChooseDamageSource { .. }
        | GameAction::SelectModes { .. }
        | GameAction::DecideOptionalCost { .. }
        | GameAction::ChooseAdventureFace { .. }
        | GameAction::ChooseModalFace { .. }
        | GameAction::ChooseAlternativeCast { .. }
        | GameAction::ChooseCastingVariant { .. }
        | GameAction::KeepAllCopyTargets
        | GameAction::ChoosePermanentTypeSlot { .. }
        | GameAction::ActivateNinjutsu { .. }
        | GameAction::CastSpellAsSneak { .. }
        | GameAction::CastSpellAsWebSlinging { .. }
        | GameAction::CastSpellForFree { .. }
        | GameAction::CastSpellAsMiracle { .. }
        | GameAction::CastSpellAsMadness { .. }
        | GameAction::DecideOptionalEffect { .. }
        | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
        | GameAction::RespondToSpliceOffer { .. }
        | GameAction::DecideOptionalEffectAndRemember { .. }
        | GameAction::PayUnlessCost { .. }
        | GameAction::SayPhrase { .. }
        | GameAction::ChooseUnlessCostBranch { .. }
        | GameAction::ChooseActivationCostBranch { .. }
        | GameAction::PayCombatTax { .. }
        | GameAction::ChooseRingBearer { .. }
        | GameAction::ChoosePair { .. }
        | GameAction::ChooseDungeon { .. }
        | GameAction::ChooseDungeonRoom { .. }
        | GameAction::UnlockRoomDoor { .. }
        | GameAction::RollPlanarDie
        | GameAction::ChooseRoomDoor { .. }
        | GameAction::TapForConvoke { .. }
        | GameAction::HarmonizeTap { .. }
        | GameAction::ChooseSecretAgendaNames { .. }
        | GameAction::DeclareCompanion { .. }
        | GameAction::CompanionToHand
        | GameAction::DiscoverChoice { .. }
        | GameAction::GraveyardPaidCastChoice { .. }
        | GameAction::CascadeChoice { .. }
        | GameAction::RippleChoice { .. }
        | GameAction::FreeCastWindowChoice { .. }
        | GameAction::ChooseTopOrBottom { .. }
        | GameAction::ChooseMutateMergeSide { .. }
        | GameAction::CipherEncode { .. }
        | GameAction::ChooseLegend { .. }
        | GameAction::ChooseBattleProtector { .. }
        | GameAction::SetAutoPass { .. }
        | GameAction::CancelAutoPass
        | GameAction::SetPhaseStops { .. }
        | GameAction::SetPriorityPassingMode { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::SetReplacementAutoChoice { .. }
        | GameAction::UnAction { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::SetLoopRecordingKey { .. }
        | GameAction::AssignCombatDamage { .. }
        | GameAction::AssignBlockerDamage { .. }
        | GameAction::DistributeAmong { .. }
        | GameAction::ChooseCounterMoveDistribution { .. }
        | GameAction::ChooseCountersToRemove { .. }
        | GameAction::SubmitPayAmount { .. }
        | GameAction::RetargetSpell { .. }
        | GameAction::LearnDecision { .. }
        | GameAction::SelectCategoryPermanents { .. }
        | GameAction::ChooseKeptCreatures { .. }
        | GameAction::ChooseKeptPermanents { .. }
        | GameAction::ChooseX { .. }
        | GameAction::SubmitPhyrexianChoices { .. }
        | GameAction::ChooseManaColor { .. }
        | GameAction::PayManaAbilityMana { .. }
        | GameAction::CastPreparedCopy { .. }
        | GameAction::ChooseSpecializeColor { .. }
        | GameAction::CastParadigmCopy { .. }
        | GameAction::PassParadigmOffer
        | GameAction::Debug(_)
        | GameAction::GrantDebugPermission { .. }
        | GameAction::RevokeDebugPermission { .. }
        | GameAction::Concede { .. }
        | GameAction::DeclareShortcut { .. }
        | GameAction::RespondToShortcut { .. }
        | GameAction::DeclineShortcut
        | GameAction::PrecastCopyShortcut { .. }
        | GameAction::BeginResolveAll { .. }
        | GameAction::RespondResolveAllConsent { .. }
        | GameAction::ArrangeLibraryTop { .. }
        | GameAction::RevokeResolveAllConsent { .. } => FlatPriorityActionClass::Other,
    }
}

/// G2 upkeep/draw gate: like [`flat_actions_have_meaningful_priority`] but a
/// merely-castable spell (`CastSpell`) does NOT count. Per the locked design
/// decision, a castable instant at your own upkeep/draw keeps auto-passing
/// (MTGA parity — see the existing
/// `auto_passes_initial_upkeep_and_draw_priority_with_instant_speed_actions`
/// regression); only a genuine non-cast action (a meaningful activated ability,
/// morph flip, and other non-cast special actions) holds the initial
/// upkeep/draw window open. Kept SEPARATE from
/// `flat_actions_have_meaningful_priority` because that primitive is wired into
/// the CR 733.5 loop-detection firewall (`has_meaningful_priority_action`) and
/// must stay byte-identical. Delegates to the same
/// `activate_ability_is_meaningful_priority` classifier — the only added logic
/// is the explicit `CastSpell => false` arm.
fn flat_actions_have_meaningful_noncast_priority(
    state: &GameState,
    actions: &[GameAction],
) -> bool {
    actions
        .iter()
        .any(|action| match classify_flat_priority_action(action) {
            FlatPriorityActionClass::Pass
            | FlatPriorityActionClass::CastSpell
            | FlatPriorityActionClass::EndContinuousEffect => false,
            FlatPriorityActionClass::ActivateAbility {
                source_id,
                ability_index,
            } => activate_ability_is_meaningful_priority(state, source_id, ability_index),
            FlatPriorityActionClass::Other => true,
        })
}

/// Issue #544: sacrifice-for-mana abilities (KCI, Phyrexian Altar, etc.) are
/// grouped-only (absent from the flat `legal_actions` list) but remain a real
/// board-changing action. Structural, state-driven scan — no downstream-use
/// judgement here (that belongs to the auto-pass gate, not the loop firewall).
fn has_activatable_sacrifice_for_mana(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. })
        && mana_actions_include_meaningful_sacrifice(state, &activatable_object_mana_actions(state))
}

/// The mana activations [`has_activatable_sacrifice_for_mana`] counts, as
/// items rather than as a yes/no.
///
/// SINGLE AUTHORITY for the predicate; `mana_actions_include_meaningful_sacrifice`
/// is defined as its emptiness.
fn meaningful_sacrifice_mana_actions<'a>(
    state: &'a GameState,
    object_mana_actions: &'a [GameAction],
) -> impl Iterator<Item = &'a GameAction> {
    object_mana_actions.iter().filter(move |action| {
        matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index, ..
            } if activate_ability_is_meaningful_priority(state, *source_id, *ability_index)
        )
    })
}

/// Slice-taking core of [`has_activatable_sacrifice_for_mana`]: given a
/// precomputed activatable mana-action sweep, true iff any action is a
/// meaningful (sacrifice-for-mana) mana activation. Extracted so
/// `auto_pass_recommended` can compute the sweep ONCE and share it between the
/// G1 beneficial-mana-tap hold (rung 5) and this rung-9 sac check, avoiding the
/// PR #5229 double-evaluation of the mana-action sweep.
///
/// `Iterator::any(p)` and `.filter(p).next().is_some()` agree on every input
/// (both are the first-match short-circuit over the same predicate), so this
/// re-expression leaves the loop-firewall and auto-pass answers unchanged.
fn mana_actions_include_meaningful_sacrifice(
    state: &GameState,
    object_mana_actions: &[GameAction],
) -> bool {
    meaningful_sacrifice_mana_actions(state, object_mana_actions)
        .next()
        .is_some()
}

/// True when `actions` contains a priority action that materially changes the
/// game beyond passing or producing standalone mana.
///
/// Sacrifice-for-mana activations are omitted from the flat `legal_actions`
/// list (they live in `legal_actions_by_object` only) but remain meaningful
/// priority decisions, so during `WaitingFor::Priority` this also scans
/// `activatable_object_mana_actions`. Recomposed from the two building blocks
/// above so the auto-pass gate reuses the identical primitives — behavior is
/// byte-identical to the previous inline form (loop-firewall safe).
pub fn has_meaningful_priority_action(state: &GameState, actions: &[GameAction]) -> bool {
    flat_actions_have_meaningful_priority(state, actions)
        || has_activatable_sacrifice_for_mana(state)
}

/// `state` re-parked at `polled_player`'s priority with auto-pass cleared and
/// layers flushed, plus that state's flat priority actions. Mirrors
/// `game::engine`'s `no_living_player_has_meaningful_priority_action` recipe,
/// scoped to the single polled player.
fn shortcut_probe(
    state: &GameState,
    polled_player: PlayerId,
) -> (casting::PriorityCastProbe, Vec<GameAction>) {
    let mut probe_state = state.clone();
    probe_state.auto_pass.clear();
    // CR 724.5: the polled player holds priority; their controller submits.
    crate::game::public_state::sync_waiting_for(
        &mut probe_state,
        &WaitingFor::Priority {
            player: polled_player,
        },
    );
    layers::flush_layers(&mut probe_state);
    let probe = casting::PriorityCastProbe::from_flushed_state(probe_state, polled_player);
    let actions = flat_priority_actions_with_probe(probe.state(), Some(&probe));
    (probe, actions)
}

/// Which of the actions available at the probed place a Shorten gate counts as "a different
/// choice" than the proposed pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceReading {
    /// The loop family's reading: only a meaningful priority action counts, so mana-only and
    /// pass-equivalent activations never make a loop shortenable at every mana tap.
    LoopFirewall,
    /// The pre-cast family's reading: every legal action other than the pass counts: the
    /// meaningful ones, any other validated entry of the flat priority list (a hand- or
    /// graveyard-zone mana ability such as Elvish Spirit Guide's), and a mana ability on the
    /// board map.
    EveryLegalAction,
}

/// CR 733.2b + CR 733.2c: whether `seat` has a game choice at `at` other than the pass the shortcut
/// proposed for it (CR 117.3d). The one body both Shorten gates read; `reading` says which actions
/// count, and nothing else differs between the two readings. `LoopFirewall` is the meaningful-action
/// test alone, as before; `EveryLegalAction` is a superset of it.
fn has_different_choice(at: &GameState, seat: PlayerId, reading: ChoiceReading) -> bool {
    let (probe, actions) = shortcut_probe(at, seat);
    let meaningful = has_meaningful_priority_action(probe.state(), &actions);
    match reading {
        ChoiceReading::LoopFirewall => meaningful,
        ChoiceReading::EveryLegalAction => {
            meaningful
                || flat_list_holds_a_non_pass_action(&actions)
                || has_activatable_mana_action(probe.state())
        }
    }
}

/// True when the validated flat priority list holds any action other than the pass. The list is
/// the one the candidate generator built for the probed seat, so this reads the generator's own
/// authority for off-battlefield mana abilities (hand: CR 605.1a + CR 113.6b, an ability that states
/// its zone functions only there) instead of a second predicate.
fn flat_list_holds_a_non_pass_action(actions: &[GameAction]) -> bool {
    actions
        .iter()
        .any(|action| classify_flat_priority_action(action) != FlatPriorityActionClass::Pass)
}

/// True when the seat at `state`'s priority has an untapped, usable mana ability on the grouped
/// board map (`activatable_object_mana_actions`, the list the board offers and
/// `interaction::actor_candidates` adds as explicit mana).
fn has_activatable_mana_action(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. })
        && !activatable_object_mana_actions(state).is_empty()
}

/// The loop family's reading of CR 733.2b: a different choice is a meaningful priority action, and
/// standalone mana does not count. The loop path's `extend_shorten_run` asks this; it is
/// unchanged by the pre-cast reading below.
pub fn has_different_priority_choice(at: &GameState, seat: PlayerId) -> bool {
    has_different_choice(at, seat, ChoiceReading::LoopFirewall)
}

/// The pre-cast family's reading of CR 733.2b: any validated priority action other than the pass
/// (including a hand- or graveyard-zone mana ability), or any activatable mana ability on the board
/// map, is a different game choice (CR 733.1: "either taking an action or passing priority";
/// CR 605.3a and CR 117.1d: a player may activate a mana ability whenever they have priority).
/// Undoing a mana tap is a takeback, not counted here. A payable turn-up counts with
/// or without X: the player can announce X through the offered action (CR 107.3d).
pub fn has_different_game_choice(at: &GameState, seat: PlayerId) -> bool {
    has_different_choice(at, seat, ChoiceReading::EveryLegalAction)
}

/// CR 733.2c: the priority state `seat` reaches when the reducer takes `shorten` and every later
/// responder accepts, with the divergence latch cleared so a pass stays answerable there; `None`
/// unless the take latches `seat` at its own priority.
pub fn shortened_priority_state(
    state: &GameState,
    seat: PlayerId,
    shorten: &GameAction,
) -> Option<GameState> {
    let _probe = crate::game::engine::SimulationProbeGuard::enter();
    let mut scratch = state.clone();
    let mut answer = shorten.clone();
    loop {
        crate::game::engine::apply_as_current_for_simulation(&mut scratch, answer).ok()?;
        answer = match &scratch.waiting_for {
            WaitingFor::RespondToShortcut { .. } => GameAction::RespondToShortcut {
                response: crate::analysis::loop_check::ShortcutResponse::Accept,
            },
            WaitingFor::RespondToPrecastCopyShortcut { epoch, .. } => {
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: crate::types::actions::PrecastCopyShortcutResponse::Accept,
                }
            }
            _ => break,
        };
    }
    (scratch.precast_shortcut_runtime.must_diverge == Some(seat)
        && scratch.waiting_for == WaitingFor::Priority { player: seat })
    .then(|| {
        scratch.precast_shortcut_runtime.must_diverge = None;
        scratch
    })
}

/// CR 733.2a: the count `window`'s proposer is shown, read from the offer's suggestion; for a
/// period that draws from the proposer's library, the most repetitions that leave it the cards
/// the turn structure takes (`draw_buffer`) up to and including its next turn's draw step
/// (CR 504.1 + CR 704.5b). Draws from other abilities, such as Phyrexian Arena's, are not counted.
/// `None` for a `WithoutEnd` suggestion, or when no repetition leaves those cards.
pub(crate) fn proposer_count(window: &GameState) -> Option<u32> {
    use crate::analysis::decision_template::IterationCount;
    use crate::analysis::resource::SignatureScope;

    let WaitingFor::LoopShortcut {
        proposer,
        predicted_winner,
        schema,
        certificate,
        period,
        ..
    } = &window.waiting_for
    else {
        return None;
    };
    let IterationCount::Fixed(suggestion) = schema.iteration_count else {
        return None;
    };
    let proposer = *proposer;
    // A take the proposer wins needs no library afterwards (CR 104.2a); every scope's `period`
    // states its first repetition, so one that leaves the library is outside the draw class.
    let Some(signature) = certificate.per_cycle.as_ref().filter(|signature| {
        *predicted_winner != Some(proposer)
            && signature
                .period
                .delta
                .library_delta
                .get(&proposer)
                .is_some_and(|moved| *moved < 0)
    }) else {
        return Some(suggestion);
    };
    let library = i64::try_from(window.library_of(proposer).len()).unwrap_or(i64::MAX);
    let buffer = i64::try_from(draw_buffer(window, proposer)).unwrap_or(i64::MAX);
    (1..=suggestion).rev().find(|&n| match signature.scope {
        SignatureScope::EveryRepetition | SignatureScope::Unbounded => {
            let moved = signature
                .period
                .total_over(n)
                .library_delta
                .get(&proposer)
                .copied()
                .unwrap_or(0);
            library.saturating_add(moved) >= buffer
        }
        // The counting replay counted this offer from its frame and recorded each repetition's
        // library; a repetition past the record keeps nothing.
        SignatureScope::OneRepetition => period
            .replayed_library(n)
            .is_some_and(|cards| i64::from(cards) >= buffer),
    })
}

/// CR 733.2a: `offer` as its proposer's priority after no repetition, one, two and so on, each
/// performed as it is asked for, for a bounded offer whose only gain is mana that the proposer can
/// spend only at this moment; it ends before a repetition that does not come round. `None` for any
/// other offer.
pub fn mana_offer_frames(offer: &GameState) -> Option<impl Iterator<Item = GameState> + '_> {
    use crate::analysis::resource::{PeriodSignature, ResourceAxis};
    use crate::game::engine::{reseed_take, SimulationProbeGuard};
    use crate::game::period_confirm::{perform_cycle, CycleEnd, PeriodPerformance, TakeRun};
    use crate::game::{mana_burn, static_abilities::player_unspent_mana_loss_causes_life_loss};

    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        certificate,
        declaration,
        period,
        ..
    } = &offer.waiting_for
    else {
        return None;
    };
    let signature = (certificate.per_cycle.as_ref()).and_then(PeriodSignature::bounding)?;
    let axes = signature.period.delta.unbounded_axes_for(*proposer);
    // The AI weighs another player's mana only for the life that losing it (CR 106.4) may cost.
    let is_worthless = |owner| {
        !mana_burn::applies(offer) && !player_unspent_mana_loss_causes_life_loss(offer, owner)
    };
    let gains_only_mana = !axes.is_empty()
        && (axes.iter()).all(|axis| {
            matches!(axis, ResourceAxis::Mana(owner, _)
                if owner == proposer || is_worthless(*owner))
        });
    // The AI leaves out mana it can as well make while it pays, as mana abilities can (CR 605.3a).
    let made_while_paying = period.performance() == Some(PeriodPerformance::ManaAbilitiesOnly);
    if !gains_only_mana
        || made_while_paying
        || !schema.is_bounded()
        || !mana_ends_with_the_moment(offer, *proposer)
    {
        return None;
    }
    let mut frame = Box::new(offer.clone());
    period.standing.answer_frame(&mut frame);
    reseed_take(&mut frame, *proposer);
    let declared = schema.suggestion(declaration.as_ref());
    let run = TakeRun::of(&frame, period, *proposer, None, declared);
    let mut repetitions = 0..;
    let mut is_offer = true;
    Some(std::iter::from_fn(move || {
        if !std::mem::take(&mut is_offer) {
            let _probe = SimulationProbeGuard::enter();
            let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
            let answers = declared.zip(repetitions.next());
            let end = perform_cycle(&mut frame, period, &run, answers, &mut Vec::new());
            if !matches!(end, CycleEnd::CameRound) {
                return None;
            }
        }
        Some(GameState::clone(&frame))
    }))
}

/// Whether no sorcery-speed play waits on a stack below `window`'s priority (CR 307.1 +
/// CR 116.2a) and `proposer`'s pool empties as the step ends (CR 500.5), no unit of it kept or
/// restricted (CR 106.6) and no effect keeping or changing it.
fn mana_ends_with_the_moment(window: &GameState, proposer: PlayerId) -> bool {
    let kept = (window.players.iter())
        .find(|player| player.id == proposer)
        .is_some_and(|player| {
            (player.mana_pool)
                .count_where(|shape| shape.expiry.is_some() || !shape.restrictions.is_empty())
                > 0
        });
    window.stack.is_empty()
        && !kept
        && crate::game::turns::scan_step_end_mana_handlers(window, proposer).is_empty()
}

/// The cards `proposer`'s library must hold at `window` for the draws the turn structure makes
/// it take up to and including its next turn's draw step.
fn draw_buffer(window: &GameState, proposer: PlayerId) -> usize {
    use crate::game::{functioning_abilities, players, topology, turns};

    let before_draw = window.phase < Phase::Draw;
    // CR 504.1: the proposer's next turn's draw step.
    let mut buffer = 1;
    // CR 504.1 + CR 805.4a: this turn's draw step is still ahead of every turn player.
    if before_draw && players::is_turn_player(window, proposer) {
        buffer += 1;
    }
    // CR 102.3: a grant's "each opponent's" condition holds in every draw step counted below, so
    // the statics are read unconditioned rather than against `window`'s turn.
    let grants = turns::draw_step_grants(
        functioning_abilities::game_functioning_statics(window),
        proposer,
    );
    if grants > 0 {
        // CR 805.4: each team takes turns, so the proposer is compared by its team's turn slot.
        let me = topology::normalize_shared_turn_recipient(window, proposer);
        let skipped = window
            .turns_to_skip
            .get(usize::from(me.0))
            .copied()
            .map_or(0, |turns| turns as usize);
        // CR 614.10 + CR 500.7: each skipped proposer turn lets a round of opponents' turns
        // precede its next one, and each queued extra turn adds one; the walk stops at the
        // proposer's first slot, so a wider cap never over-counts.
        let max_slots = 1
            + window.seat_order.len() * (1 + skipped)
            + window.extra_turns.len()
            + window.scheduled_turn_controls.len();
        let this_turn = usize::from(before_draw && players::is_opponents_turn(window, proposer));
        let ahead = turns::projected_turn_order(window, max_slots)
            .into_iter()
            .skip(1)
            .take_while(|&slot| slot != me)
            .filter(|&slot| players::is_opponent(window, proposer, slot))
            .count();
        buffer += grants * (this_turn + ahead);
    }
    buffer
}

/// CR 733.2b: whether the proposer of the sequence `window`'s responder window offers can still
/// perform it from `frame`, a priority the proposer holds; `None` unless `window` is a
/// `RespondToShortcut` window.
pub fn period_performability(
    window: &GameState,
    frame: &GameState,
    budget: &mut DefuseBudget,
) -> Option<Performability> {
    let WaitingFor::RespondToShortcut { proposal, .. } = &window.waiting_for else {
        return None;
    };
    Some(crate::game::period_confirm::performability(
        window,
        frame,
        &proposal.period,
        proposal.proposer,
        budget,
    ))
}

/// CR 733.2b: a responder's zero place: the shorten that names it, the priority frame it reaches,
/// the seat that answers there, and who performs the proposed sequence after its answer.
#[derive(Debug, Clone)]
pub struct ZeroPlace {
    pub shorten: GameAction,
    pub place: GameState,
    pub seat: PlayerId,
    pub stop: ZeroPlaceStop,
}

/// One answer at a zero place: its actions from the place frame, the state where its seat next
/// holds priority, and the stack entries in that state the place frame did not hold.
#[derive(Debug, Clone)]
pub struct ZeroPlaceAnswer {
    pub actions: Vec<GameAction>,
    pub end: GameState,
    pub entries: Vec<ObjectId>,
}

/// Who performs the proposed sequence, and how far the stack settles before it is judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZeroPlaceStop {
    /// CR 733.2a: a recorded period, its plays made above `floor`.
    Loop { proposer: PlayerId, floor: usize },
    /// The pre-cast route, performed by resolving the offer's spell.
    Precast { caster: PlayerId },
}

impl ZeroPlaceStop {
    pub fn holder(self) -> PlayerId {
        match self {
            ZeroPlaceStop::Loop { proposer, .. } => proposer,
            ZeroPlaceStop::Precast { caster } => caster,
        }
    }

    /// CR 117.3b + CR 117.3d: a priority the holder holds with none of `entries` on the stack, and
    /// for a period, the stack no higher than its floor (CR 405.5).
    pub fn settled(self, state: &GameState, entries: &[ObjectId]) -> bool {
        let floor_ok = match self {
            ZeroPlaceStop::Loop { floor, .. } => state.stack.len() <= floor,
            ZeroPlaceStop::Precast { .. } => true,
        };
        state.waiting_for
            == WaitingFor::Priority {
                player: self.holder(),
            }
            && floor_ok
            && !state.stack.iter().any(|entry| entries.contains(&entry.id))
    }
}

/// How many of the seat's prompts an answer may answer after its first action.
const ANSWER_PROMPT_LIMIT: usize = 8;

/// CR 733.2b: the shorten that names `seat`'s zero place at `window`: place 0 of a loop proposal,
/// or the breakpoint the live pre-cast offer issued to `seat` (every pre-cast breakpoint precedes
/// the route). `None` for any other window.
pub fn zero_place_shorten(
    window: &GameState,
    seat: PlayerId,
) -> Option<(GameAction, ZeroPlaceStop)> {
    match &window.waiting_for {
        WaitingFor::RespondToShortcut {
            player, proposal, ..
        } if *player == seat && proposal.shortening_places().contains(&0) => Some((
            GameAction::RespondToShortcut {
                response: crate::analysis::loop_check::ShortcutResponse::Shorten {
                    at_iteration: 0,
                },
            },
            ZeroPlaceStop::Loop {
                proposer: proposal.proposer,
                floor: proposal.period.floor(),
            },
        )),
        WaitingFor::RespondToPrecastCopyShortcut { player, epoch, .. } if *player == seat => {
            let offer = window.precast_shortcut_runtime.offer.as_ref()?;
            let breakpoint = offer.breakpoints.iter().find(|b| b.owner == seat)?;
            Some((
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: crate::types::actions::PrecastCopyShortcutResponse::Shorten {
                        breakpoint_id: breakpoint.id,
                    },
                },
                ZeroPlaceStop::Precast {
                    caster: offer.caster,
                },
            ))
        }
        _ => None,
    }
}

/// CR 733.2b: `seat`'s zero place at `window`: the shorten that names it and the priority frame
/// it reaches; [`ZeroPlace::first_answer`] searches its answers.
pub fn zero_place(window: &GameState, seat: PlayerId) -> Option<ZeroPlace> {
    let (shorten, stop) = zero_place_shorten(window, seat)?;
    let place = shortened_priority_state(window, seat, &shorten)?;
    Some(ZeroPlace {
        shorten,
        place,
        seat,
        stop,
    })
}

/// Admits the options of a state the zero-place search expands.
type AnswerAdmit<'a> = dyn FnMut(&GameState, Vec<CandidateAction>) -> Vec<CandidateAction> + 'a;
/// Accepts an answer the zero-place search reaches, spending from the search's budget.
type AnswerProof<'a> = dyn FnMut(&ZeroPlaceAnswer, &mut DefuseBudget) -> bool + 'a;

impl ZeroPlace {
    /// CR 733.2b + CR 733.2c: the first answer at the place, searched depth first, that `proven`
    /// accepts: a priority action other than the pass and a mana ability, then each option at each
    /// of the seat's prompts that follow, up to the seat's next priority (CR 117.3c); `admit`
    /// filters the options of every state expanded, the place included.
    /// Each state expanded and each option applied spends one trial of `budget`, which `proven`
    /// shares; once a trial is refused the search ends with `None`.
    pub fn first_answer(
        &self,
        budget: &mut DefuseBudget,
        mut admit: impl FnMut(&GameState, Vec<CandidateAction>) -> Vec<CandidateAction>,
        mut proven: impl FnMut(&ZeroPlaceAnswer, &mut DefuseBudget) -> bool,
    ) -> Option<ZeroPlaceAnswer> {
        let _probe = crate::game::engine::SimulationProbeGuard::enter();
        match self.search(
            self.place.clone(),
            Vec::new(),
            budget,
            &mut admit,
            &mut proven,
        ) {
            std::ops::ControlFlow::Break(found) => found,
            std::ops::ControlFlow::Continue(()) => None,
        }
    }

    /// Searches on from `state`, which the answer `actions` reached; `Break(None)` once the budget
    /// refuses a trial. A path reaching another seat's decision is no answer.
    fn search(
        &self,
        state: GameState,
        actions: Vec<GameAction>,
        budget: &mut DefuseBudget,
        admit: &mut AnswerAdmit<'_>,
        proven: &mut AnswerProof<'_>,
    ) -> std::ops::ControlFlow<Option<ZeroPlaceAnswer>> {
        use std::ops::ControlFlow::{Break, Continue};
        let at_place = actions.is_empty();
        if !at_place {
            if state.waiting_for == (WaitingFor::Priority { player: self.seat }) {
                let entries = (state.stack.iter())
                    .map(|entry| entry.id)
                    .filter(|id| !self.place.stack.iter().any(|entry| entry.id == *id))
                    .collect();
                let answer = ZeroPlaceAnswer {
                    actions,
                    end: state,
                    entries,
                };
                return if proven(&answer, budget) {
                    Break(Some(answer))
                } else {
                    Continue(())
                };
            }
            if actions.len() > ANSWER_PROMPT_LIMIT
                || state.waiting_for.acting_player() != Some(self.seat)
            {
                return Continue(());
            }
        }
        if !budget.spend() {
            return Break(None);
        }
        let options: Vec<CandidateAction> = validated_candidate_actions(&state)
            .into_iter()
            .filter(|candidate| {
                if at_place {
                    candidate.action != GameAction::PassPriority
                        && !activates_mana_ability(&state, &candidate.action)
                } else {
                    candidate.action != GameAction::CancelCast
                }
            })
            .collect();
        for option in admit(&state, options).into_iter().map(|c| c.action) {
            if !budget.spend() {
                return Break(None);
            }
            let mut next = state.clone();
            if crate::game::engine::apply_as_current_for_simulation(&mut next, option.clone())
                .is_ok()
            {
                let mut longer = actions.clone();
                longer.push(option);
                self.search(next, longer, budget, admit, proven)?;
            }
        }
        Continue(())
    }
}

/// CR 733.2a: the proposer's recorded answer to the prompt `state` holds, when the prompt admits
/// it; `None` unless `window` is a `RespondToShortcut` window.
pub fn recorded_answer(window: &GameState, state: &GameState) -> Option<GameAction> {
    let WaitingFor::RespondToShortcut { proposal, .. } = &window.waiting_for else {
        return None;
    };
    let legal = legal_actions(state);
    proposal
        .period
        .proposer_answers(proposal.proposer, state)
        .find(|action| legal.contains(action))
}

/// Whether, at `frame`, the spell `window` offers has left the stack or its caster has lost the
/// last matching magecraft observer. Without the observer the spell can still be copied, but the
/// copies no longer drain. `false` without a live offer.
pub fn precast_defused(window: &GameState, frame: &GameState) -> bool {
    let Some(offer) = window.precast_shortcut_runtime.offer.as_ref() else {
        return false;
    };
    !frame.stack.iter().any(|entry| entry.id == offer.spell_id)
        || !crate::game::precast_copy_shortcut::has_fixed_magecraft_observer(frame, offer.caster)
}

/// The place an AI responder shortens at when it proves no stop at its zero place: one
/// repetition, so the proposer sees their loop land before the AI answers it (a play-style
/// choice, not a rule).
pub const AI_SHORTEN_PLACE: u32 = 1;

fn auto_passes_initial_priority_by_default(state: &GameState) -> bool {
    state.stack.is_empty() && matches!(state.phase, Phase::Upkeep | Phase::Draw)
}

/// CR 117.1d + CR 601.2g: True when the player has a spell the castability gate
/// accepts via manual mana-ability payment even though the simulation oracle
/// (`SimulationFilter`) rejects the Auto-mode `CastSpell` candidate (issue #562,
/// #583). Frontends surface these via `spell_costs` + manual cast dispatch.
fn has_feasibly_castable_spell(
    state: &GameState,
    player: PlayerId,
    probe: Option<&crate::game::casting::PriorityCastProbe>,
) -> bool {
    crate::game::casting::spell_objects_available_to_cast(state, player)
        .iter()
        .any(|&object_id| {
            crate::game::casting::can_cast_object_now_with_probe(state, player, object_id, probe)
        })
}

/// CR 605.3a + CR 603.6 + CR 117.1d: A sacrifice-for-mana activation blocks
/// frontend auto-pass ONLY when the sacrifice or its mana enables a concrete
/// follow-up. Case (1) — a feasibly castable spell — is already resolved by the
/// castability rungs above `auto_pass_recommended`'s sac branch (both count
/// sac-for-mana mana via `feasible_mana_capacity`), so it is structurally
/// `false` here and intentionally NOT re-checked (hot-path perf — re-calling
/// `has_feasibly_castable_spell` would repeat the whole hand sweep). This gate
/// covers the two remaining downstream channels:
///   (2) a mana-costed non-mana activated ability the produced mana could feed, and
///   (3) a leaves-the-battlefield / dies / sacrifice trigger (CR 603.6c) where the
///       sacrifice itself is the payoff (aristocrats / altars).
/// Both are conservative presence checks (hold on presence, not on proven net
/// benefit) — they err toward HOLDING (today's behavior), so no real play is
/// ever silently auto-passed. This is a live query over current game state; it
/// snapshots nothing.
fn sacrifice_for_mana_enables_followup(state: &GameState, player: PlayerId) -> bool {
    state.battlefield.iter().any(|id| {
        let Some(obj) = state.objects.get(id) else {
            return false;
        };
        if obj.controller != player {
            return false;
        }
        // Case (2): a non-mana activated ability with a mana component in its
        // cost — the produced mana could pay it (CR 602.2: activating an ability
        // is putting it on the stack and paying its costs).
        let case2 = obj.abilities.iter().any(|ability| {
            ability.kind == AbilityKind::Activated
                && !mana_abilities::is_mana_ability(ability)
                && mana_abilities::mana_sub_cost_of(&ability.cost).is_some()
        });
        // Case (3): a trigger that fires when a controlled permanent leaves the
        // battlefield — the sacrifice is itself the payoff (CR 603.6c).
        let case3 = obj
            .trigger_definitions
            .iter_all()
            .any(|entry| trigger_fires_on_leaving_battlefield(entry.definition()));
        case2 || case3
    })
}

/// CR 603.6c + CR 701.21: True when this trigger fires on a permanent moving off
/// the battlefield (leaves / dies / sacrificed / destroyed). Bounded structural
/// predicate over `TriggerMode` plus the zone-change source constraint.
fn trigger_fires_on_leaving_battlefield(trigger: &TriggerDefinition) -> bool {
    use crate::types::triggers::TriggerMode::*;
    match trigger.mode {
        // CR 603.6c / CR 701.21 / CR 701.8: direct leaves-the-battlefield,
        // sacrifice, and destroy triggers always fire on a battlefield exit.
        LeavesBattlefield | Sacrificed | SacrificedOnce | Destroyed => true,
        // A general zone-change trigger is a battlefield-exit payoff only when
        // its source-zone constraint admits the battlefield. `matches_from`
        // answers "would an object leaving the battlefield satisfy this origin?"
        // — correctly rejecting `NotEquals(Battlefield)` ("from anywhere other
        // than the battlefield") while admitting `Any` / `Equals(Battlefield)` /
        // `OneOf([.. Battlefield ..])` and the disjunctive `zone_change_clauses`
        // shape (Syr Konrad: the leaves-battlefield event lives only in a clause,
        // not the scalar `origin`/`origin_zones`).
        ChangesZone | ChangesZoneAll => {
            trigger.origin == Some(Zone::Battlefield)
                || trigger.origin_zones.contains(&Zone::Battlefield)
                || trigger
                    .zone_change_clauses
                    .iter()
                    .any(|clause| clause.origin.matches_from(&Some(Zone::Battlefield)))
        }
        // All other modes (enters, cast, damage, attack, tap, counters, life, …)
        // are NOT battlefield-exit events — a sacrifice does not feed them.
        _ => false,
    }
}

/// G1 — stage 2 of the beneficial mana-tap trigger hold (CR 605.1b window).
///
/// The caller has already confirmed the cheap stage-1 gate (own-turn,
/// empty-stack main phase) and that `beneficial_sources` — the player's
/// permanents carrying a *beneficial* non-mana `TapsForMana` / `ManaAdded`
/// trigger — is non-empty. This stage sweeps the (already-computed, §C.3-shared)
/// activatable mana-action list and returns `true` iff tapping one of the
/// player's own currently-activatable mana sources would actually FIRE such a
/// trigger (CR 106.12a). Post-filter this is hold-on-presence again: a single
/// firing beneficial trigger justifies holding priority.
///
/// Self-quiescing: once the source is tapped it drops out of the mana-action
/// sweep, so the hold releases on the next call (no infinite hold).
fn beneficial_mana_tap_trigger_hold(
    state: &GameState,
    player: PlayerId,
    object_mana_actions: &[GameAction],
    beneficial_sources: &[ObjectId],
) -> bool {
    object_mana_actions.iter().any(|action| {
        // CR 106.12a: only a mana ability whose activation cost includes {T}
        // emits the `TappedForMana` event these triggers key off. The
        // `TapLandForMana` shortcut is always a single {T} option (its tap
        // component is trivially satisfied); an `ActivateAbility` may be a
        // non-tap mana ability, so consult the ability's cost.
        let mana_source = match action {
            GameAction::TapLandForMana { selection, .. } => selection.source.object_id,
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } => {
                let has_tap = state
                    .objects
                    .get(source_id)
                    .and_then(|obj| obj.abilities.get(*ability_index))
                    .is_some_and(|ability| mana_sources::has_tap_component(&ability.cost));
                if !has_tap {
                    return false;
                }
                *source_id
            }
            GameAction::ActivateManaSource { selection } => {
                let Some(ability_index) = selection.ability_index else {
                    return false;
                };
                let object_id = selection.source.object_id;
                let has_tap = state
                    .objects
                    .get(&object_id)
                    .and_then(|obj| obj.abilities.get(ability_index))
                    .is_some_and(|ability| mana_sources::has_tap_component(&ability.cost));
                if !has_tap {
                    return false;
                }
                object_id
            }
            _ => return false,
        };

        beneficial_sources.iter().any(|&trigger_source| {
            let Some(obj) = state.objects.get(&trigger_source) else {
                return false;
            };
            let source_context = triggers::trigger_source_context_for_latch(state, obj);
            obj.trigger_definitions.iter_all().any(|trigger| {
                let trigger = trigger.definition();
                if !mana_sources::is_non_mana_tap_trigger(trigger)
                    || !mana_sources::trigger_chain_benefits_controller(trigger)
                {
                    return false;
                }
                match trigger.mode {
                    // CR 106.12a: the card-identity + tapping-player authority is
                    // `taps_for_mana_card_matches` + `valid_player_matches`, the
                    // same predicates the trigger resolver uses. `taps_for_mana_card_matches`
                    // ignores `taps_for_mana_produced`, so a produced-mana filter is
                    // treated as matching (over-approx, err-to-hold).
                    crate::types::triggers::TriggerMode::TapsForMana
                    | crate::types::triggers::TriggerMode::ManaAbilityProduced => {
                        crate::game::trigger_matchers::taps_for_mana_card_matches(
                            trigger,
                            state,
                            mana_source,
                            &source_context,
                        ) && crate::game::trigger_matchers::valid_player_matches(
                            trigger,
                            state,
                            player,
                            &source_context,
                        )
                    }
                    // CR 605.1b: a `ManaAdded` trigger has no card filter
                    // (`match_mana_added` matches any mana-added event), so it fires
                    // on any own mana activation — over-approximate to firing
                    // (err-to-hold; zero such beneficial cards printed today).
                    crate::types::triggers::TriggerMode::ManaAdded => {
                        crate::game::trigger_matchers::valid_player_matches(
                            trigger,
                            state,
                            player,
                            &source_context,
                        )
                    }
                    _ => false,
                }
            })
        })
    })
}

/// Determines whether the frontend should auto-pass the current priority window.
///
/// Returns `true` when auto-passing is recommended:
/// - Only `PassPriority` is available (no spells, abilities, or lands to play)
/// - Initial upkeep/draw priority without an explicit phase stop (MTGA-style)
/// - Player's own spell/ability is on top of the stack (MTGA-style: let your
///   own spells resolve without pausing), unless resolving it can remove a
///   mana source the player can activate now, or it is their own activated
///   ability and would waste an untap on its own untapped mana source
///
/// This centralizes the "meaningful action" classification in the engine so
/// frontends don't need to inspect game objects or card types.
pub fn auto_pass_recommended(state: &GameState, actions: &[GameAction]) -> bool {
    let flushed;
    let state = if state.layers_dirty.is_dirty() {
        flushed = {
            let mut state = state.clone();
            layers::flush_layers(&mut state);
            state
        };
        &flushed
    } else {
        state
    };

    let player = match &state.waiting_for {
        WaitingFor::Priority { player } => *player,
        _ => return false,
    };
    // CR 724.5: a player controlling another player makes that player's
    // decisions. Preferences belong to the authenticated decision maker, while
    // rules-facing priority checks continue to use the semantic priority seat.
    let mode_owner = crate::game::turn_control::authorized_submitter_for_player(state, player);

    // CR 117.1 + CR 117.3d: a live fence, a bounded request that is passing this
    // window, or a standing mode decides the window before the ordinary ladder.
    // `None` leaves it to the ladder below.
    if let Some(pass) = crate::game::engine::automatic_pass_authorization(state, player) {
        return pass;
    }

    // A phase stop on the current phase (empty stack = initial priority window)
    // means the authorized decision maker asked to pause here — never recommend
    // auto-pass. Moved
    // from the frontend so the engine is the single authority. Disjoint from the
    // CR 117.3d yield short-circuit below, which requires a NON-empty stack
    // (`stack.back()` is `Some`); this branch requires an EMPTY stack.
    //
    // CR 724.5: while controlling another player, the controller makes the
    // controlled player's choices. Preference ownership therefore follows the
    // same authorized submitter as `PriorityPassingMode`; consulting the
    // controlled seat here would both honor the wrong user's preference and
    // reveal it through the viewer-scoped recommendation bit.
    if state.stack.is_empty() && state.phase_stop_hit(player) {
        return false;
    }

    // CR 117.1 + CR 117.3d: the ladder's standing rungs — Full Control refuses,
    // a yield to the top trigger or the player's own object on top passes —
    // decided by the one authority the stack-resolution session also executes,
    // so the recommendation and the engine-side pass cannot disagree about the
    // same window. A yield or own object outranks every castability and
    // meaningful-action hold below, including the issue #4388 opponent-turn
    // mana-window hold (MTGA parity). CR 117.1d + CR 605.3a: an own object
    // that can move one of the player's activatable mana sources off the
    // battlefield holds instead, and so does an own activated ability that
    // would waste an untap on its own source — the rungs below never count a mana
    // activation as meaningful, so falling through would still pass that window.
    match standing_priority_pass(state, player, state.stack.back()) {
        StandingPriorityPass::Withheld | StandingPriorityPass::Held => return false,
        StandingPriorityPass::Granted => return true,
        StandingPriorityPass::Undecided => {}
    }

    // CR 805.4: whether the window seat acts on the active turn — the active
    // player themselves, or any living teammate on a shared team turn. The
    // preference-map reads below still use `mode_owner`; only turn-scope
    // evaluation moves to the seat's team turn.
    let on_own_turn = crate::game::restrictions::acts_on_active_turn(state, player);

    if state.priority_passing_mode(mode_owner) == PriorityPassingMode::SkipLowUseWindows {
        // CR 117.3a + CR 503.1 + CR 504.2 + CR 513.1: the active player gets
        // the ordinary priority window in these steps after turn-based actions
        // and beginning-of-step triggers have been handled. CR 117.3d governs
        // individual passing. CR 117.6 + CR 805.5b govern shared-team priority.
        // This opt-in mode is a pre-commitment to pass these empty-stack windows
        // even when a meaningful instant-speed action exists, on ANY turn: the
        // seat's own team turn (CR 805.4) and an opponent's turn alike, so an
        // opponent's end step no longer holds a flash or instant window. The
        // turn scope is deliberately not read (`on_own_turn` is not consulted).
        // Everything above this rung still outranks it: phase stops (of every
        // scope, including `OpponentsTurns`) and the standing Full Control /
        // yield rungs. A non-empty stack is never skipped by this rung; the
        // other rungs decide that window.
        // The ordinary priority pipeline still handles each submitted PassPriority.
        if state.stack.is_empty() && matches!(state.phase, Phase::Upkeep | Phase::Draw | Phase::End)
        {
            return true;
        }
    }

    ordinary_pass_recommended(state, player, actions, on_own_turn)
}

/// Whether `owner`, holding priority over the current stack, has a response the
/// ordinary Standard ladder would keep the window for (a castable spell, a
/// meaningful activation, a held mana activation).
///
/// This is the question a reaction-aware Pass turn asks at an object on top of
/// the stack. It is asked of a scratch clone with every shortcut and every
/// priority-passing mode cleared (so it reads as Standard and cannot recurse
/// into the reaction-aware decision), with the window parked at `owner` and
/// the priority seat at its authorized submitter (CR 724.5), exactly as
/// [`viewer_pass_recommendation`] parks another seat. It never reads
/// `auto_pass_recommended`, which would reach this function again.
pub(crate) fn priority_response_available(state: &GameState, owner: PlayerId) -> bool {
    crate::game::perf_counters::record_pass_turn_response_probe();
    let submitter = crate::game::turn_control::authorized_submitter_for_player(state, owner);
    let mut scratch = state.clone();
    crate::game::priority::clear_pass_automation_for_probe(&mut scratch);
    if scratch.layers_dirty.is_dirty() {
        layers::flush_layers(&mut scratch);
    }
    scratch.waiting_for = WaitingFor::Priority { player: owner };
    scratch.priority_player = submitter;
    let actions = flat_priority_actions(&scratch);
    let on_own_turn = crate::game::restrictions::acts_on_active_turn(&scratch, owner);
    !ordinary_pass_recommended(&scratch, owner, &actions, on_own_turn)
}

/// The ordinary ladder from the beneficial-tap hold (rung 5) to the final
/// meaningful-action hold: what remains once a standing answer, a phase stop
/// and the opt-in empty-window pass have not decided the window.
///
/// `state` has its layers flushed and `on_own_turn` is
/// `acts_on_active_turn(state, player)` (CR 805.4). Split from
/// [`auto_pass_recommended`] so the reaction probe for a turn-boundary request
/// asks exactly this question of a scratch state.
fn ordinary_pass_recommended(
    state: &GameState,
    player: PlayerId,
    actions: &[GameAction],
    on_own_turn: bool,
) -> bool {
    // Lazy, compute-once locals shared across rungs (§C):
    //  - `cast_probe`: one `PriorityCastProbe` built when the first castability
    //    rung is reached (rungs 7/8 are mutually exclusive on `on_own_turn` (CR 805.4),
    //    so it is built at most once), reused so the auto-tap source cache and
    //    layer flush are not rebuilt per candidate spell.
    //  - `object_mana_actions`: one activatable mana-action sweep shared by the
    //    G1 beneficial-tap hold (rung 5) and the rung-9 sac-for-mana check,
    //    avoiding the PR #5229 double-evaluation.
    let mut cast_probe: Option<crate::game::casting::PriorityCastProbe> = None;
    let mut object_mana_actions: Option<Vec<GameAction>> = None;
    let mut grouped_mana_priority: Option<bool> = None;

    // Rung 5 — G1 (CR 605.1b + CR 603.3): hold priority when tapping one of the
    // player's own currently-activatable mana sources would fire a *beneficial*
    // non-mana tap trigger (opponent-scoped damage/life-loss or controller-scoped
    // life gain — Zhur-Taa Druid's "deals 1 damage to each opponent"). Such a
    // trigger USES THE STACK (it fails CR 605.1b's mana-ability test), so a real
    // priority window exists to hold in. Scoped to the window seat's own team
    // turn (CR 805.4) on empty-stack MAIN phases (the deliberate residual
    // instant-speed windows delegate to phase stops). Stage 1 is a clone-free
    // AST gate (§C.2); the mana-action sweep is computed lazily only past the
    // gate and shared with the rung-9 sac check.
    if state.stack.is_empty()
        && on_own_turn
        && matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
    {
        let beneficial_sources =
            mana_sources::beneficial_non_mana_tap_trigger_sources(state, player);
        if !beneficial_sources.is_empty() {
            let sweep =
                object_mana_actions.get_or_insert_with(|| activatable_object_mana_actions(state));
            if beneficial_mana_tap_trigger_hold(
                state,
                player,
                sweep.as_slice(),
                &beneficial_sources,
            ) {
                return false;
            }
        }
    }

    // CR 117.1d (issue #4388): On an opposing team turn (CR 805.4) the priority player may
    // hold to cast an instant/flash spell paid for with their own mana
    // abilities (Gaea's Cradle, Itlimoc, basic lands). Hold ONLY when they
    // actually have a feasibly castable spell to spend that mana on — a bare
    // mana source with nothing castable is not a meaningful priority window, so
    // let auto-pass fire. `has_feasibly_castable_spell` covers the full
    // activatable-capacity space (auto-tap AND manual-float payment,
    // game/casting.rs:11375-11461), so it subsumes the old
    // `activatable_object_mana_actions` proxy while dropping the false HOLD.
    // Meaningful non-mana activated abilities, grouped mana that would queue
    // non-mana triggers, and issue #544 sac-for-mana on an opponent's turn are
    // held below by the same engine-authoritative legality predicates.
    if !on_own_turn {
        let probe: &_ = cast_probe.get_or_insert_with(|| {
            crate::game::casting::PriorityCastProbe::from_flushed_state(state.clone(), player)
        });
        if has_feasibly_castable_spell(probe.state(), player, Some(probe)) {
            return false;
        }
        if *grouped_mana_priority
            .get_or_insert_with(|| grouped_mana_requires_priority(state, player))
        {
            return false;
        }
    }

    // Own-turn upkeep/draw fast path (G2, gated). This MUST stay above the
    // own-turn castability rung so a routine own upkeep/draw window
    // short-circuits here BEFORE any hand sweep (perf; preserves today's
    // behavior). The rung above is gated on `!on_own_turn` (CR 805.4) and the
    // rung below on `on_own_turn`, so the two are mutually
    // exclusive: `has_feasibly_castable_spell` runs at most once per call, and
    // zero times on your own upkeep/draw.
    //
    // Gated (G2) so it fast-passes ONLY a genuinely empty window:
    //  - `on_own_turn`: the "own team-turn upkeep/draw" intent this rung
    //    claims. On an OPPONENT's upkeep/draw the meaningful-action holds below
    //    must still apply, so this fast path must not fire there.
    //  - `!flat_actions_have_meaningful_noncast_priority`: a meaningful NON-cast
    //    flat action (a meaningful activated ability, morph flip, other special
    //    actions) at your own upkeep/draw is a real decision — hold for it. A
    //    merely-castable instant (`CastSpell`) deliberately does NOT hold here
    //    (MTGA parity — see the noncast predicate's doc and the
    //    `auto_passes_initial_upkeep_and_draw_priority_with_instant_speed_actions`
    //    regression). The distinct noncast predicate is used (not
    //    `flat_actions_have_meaningful_priority`) precisely so casts pass while
    //    the CR 733.5 loop-firewall primitive stays byte-identical.
    if on_own_turn
        && auto_passes_initial_priority_by_default(state)
        && !flat_actions_have_meaningful_noncast_priority(state, actions)
    {
        return true;
    }

    if on_own_turn {
        let probe: &_ = cast_probe.get_or_insert_with(|| {
            crate::game::casting::PriorityCastProbe::from_flushed_state(state.clone(), player)
        });
        if has_feasibly_castable_spell(probe.state(), player, Some(probe)) {
            return false;
        }
    }

    // A genuinely meaningful non-mana priority action always holds. Grouped
    // mana holds when activating it would queue a non-mana trigger. A
    // sacrifice-for-mana ability (issue #544) holds ONLY when the sacrifice or
    // its mana enables a concrete downstream follow-up — case (1) a feasibly
    // castable spell is already resolved by the castability rungs above, so
    // cases (2) mana-costed activated ability and (3) leaves-battlefield trigger
    // are checked here (CR 605.3a + CR 603.6). A bare sac-for-mana source with
    // no downstream use is not a meaningful priority window — let auto-pass fire.
    // Short-circuit order preserves perf: the followup scan runs only when the
    // flat list is not already meaningful AND a sac-for-mana source is present.
    let holds = flat_actions_have_meaningful_priority(state, actions)
        || *grouped_mana_priority
            .get_or_insert_with(|| grouped_mana_requires_priority(state, player))
        || {
            // Short-circuit: only sweep (or reuse the rung-5 sweep) when the flat
            // list is not already meaningful AND a sac-for-mana source is present.
            let sweep =
                object_mana_actions.get_or_insert_with(|| activatable_object_mana_actions(state));
            mana_actions_include_meaningful_sacrifice(state, sweep.as_slice())
                && sacrifice_for_mana_enables_followup(state, player)
        };
    !holds
}

/// Viewer-scoped auto-pass recommendation for transport adapters.
///
/// CR 117.1 + CR 724.5: only a viewer authorized to submit the current
/// semantic player's decision may receive a positive recommendation. The
/// authoritative helper still resolves which player's standing preference
/// applies, including turn-control redirection.
pub fn auto_pass_recommended_for_viewer(
    state: &GameState,
    viewer: PlayerId,
    actions: &[GameAction],
) -> bool {
    viewer_pass_recommendation(state, viewer, Some(actions))
}

/// The viewer's pass recommendation over every pending seat they answer for.
/// `holder_actions` is the priority holder's already-built action list, when
/// the caller has one.
pub(crate) fn viewer_pass_recommendation(
    state: &GameState,
    viewer: PlayerId,
    holder_actions: Option<&[GameAction]>,
) -> bool {
    viewer_pass_recommendation_with_reason(state, viewer, holder_actions).0
}

/// [`viewer_pass_recommendation`] plus the stack object a reaction-aware Pass
/// turn is held for (CR 117.3d): the first seat the viewer answers for whose
/// armed request stopped because that seat can respond. The reason is read
/// from the same evaluation as the recommendation, never from a second one,
/// and a seat that cannot hold such a request is not evaluated again once the
/// recommendation is already negative.
pub(crate) fn viewer_pass_recommendation_with_reason(
    state: &GameState,
    viewer: PlayerId,
    holder_actions: Option<&[GameAction]>,
) -> (bool, Option<ObjectId>) {
    use crate::game::turn_control;

    let WaitingFor::Priority { player } = state.waiting_for else {
        return (false, None);
    };

    // CR 805.5b: the representative's action list and recommendation do not
    // authorize a teammate's pass. A viewer submitting for several seats must
    // have a pass for each one their submission would pass.
    let bindings = turn_control::pending_decision_bindings(state);
    let mut owned = bindings
        .iter()
        .filter(|binding| binding.authorized_actor == viewer);
    let Some(first) = owned.next() else {
        return (false, None);
    };
    let mut recommended = true;
    let mut response_to = None;
    for binding in std::iter::once(first).chain(owned) {
        let owner = binding.semantic_owner;
        // Once a seat has refused the pass, only a seat whose armed request is
        // live (a record the reader honours) can still name a held response, so
        // every other seat is skipped exactly as the base `all` short-circuit
        // skipped it.
        if !recommended && crate::game::priority::pass_turn_shortcut(state, owner).is_none() {
            continue;
        }
        let authorization = crate::game::engine::pass_authorization(state, owner);
        let pass = if let Some(pass) = authorization.pass {
            pass
        } else if owner == player {
            match holder_actions {
                Some(actions) => auto_pass_recommended(state, actions),
                None => auto_pass_recommended(state, &flat_priority_actions(state)),
            }
        } else {
            // Both flat and grouped action queries need this seat's hand,
            // permanents and costs, never the representative's private list.
            let mut window = state.clone();
            window.waiting_for = WaitingFor::Priority { player: owner };
            window.priority_player = viewer;
            auto_pass_recommended(&window, &flat_priority_actions(&window))
        };
        recommended &= pass;
        if response_to.is_none() {
            response_to = authorization.response_to;
        }
    }
    (recommended, response_to)
}

/// CR 702.24a: whether the open unless-payment prompt continues a repeated
/// payment already begun, so paying is its only answer.
pub fn unless_payment_only_continues(state: &GameState) -> bool {
    crate::game::engine_payment_choices::awaits_payment_continuation(state)
}

/// Returns the legal actions for the current game state.
///
/// This is the flat list only: it builds neither the spell-cost map nor the
/// per-object grouping, and it is identical, in order, to
/// `legal_actions_full(state).0` because both read it from
/// `with_flat_legal_actions`.
///
/// Mana actions are omitted from the flat list returned by [`legal_actions`].
/// They are still exposed through `legal_actions_by_object` by
/// [`legal_actions_full`] so the frontend can render and dispatch
/// engine-authoritative mana affordances without treating them as meaningful
/// priority decisions.
pub fn legal_actions(state: &GameState) -> Vec<GameAction> {
    with_flat_legal_actions(state, |_, actions| actions)
}

/// Engine-authored, stable-order projection of the live CR 116.2c
/// pay-to-end offers in a legal-action snapshot.
///
/// Presentation layers render this list unchanged instead of reclassifying
/// [`GameAction`] variants client-side.
pub fn end_continuous_effect_offers(actions: &[GameAction]) -> Vec<GameAction> {
    actions
        .iter()
        .filter(|action| matches!(action, GameAction::EndContinuousEffect { .. }))
        .cloned()
        .collect()
}

/// Returns legal actions plus effective mana costs for castable spells.
///
/// The spell costs map contains the post-reduction effective cost for each
/// CastSpell action's object_id, reflecting all modifiers (alt costs, commander
/// tax, battlefield reducers, affinity). Frontends use this to display dynamic
/// mana cost overlays on cards in hand.
///
/// It does not build the per-object grouping that [`legal_actions_full`]
/// additionally returns.
pub fn legal_actions_with_costs(
    state: &GameState,
) -> (Vec<GameAction>, HashMap<ObjectId, ManaCost>) {
    with_flat_legal_actions(state, |state, actions| {
        let spell_costs = display_spell_costs(state);
        (actions, spell_costs)
    })
}

/// Tuple returned by `legal_actions_full`: flat actions, spell-cost map,
/// per-source-object action grouping.
pub type LegalActionsFull = (
    Vec<GameAction>,
    HashMap<ObjectId, ManaCost>,
    HashMap<ObjectId, Vec<GameAction>>,
);

/// Return only the engine-computed targets for the current target-selection slot.
///
/// Unlike broad candidate enumeration, this accessor never falls back to a
/// slot-wide target list or a fresh legality scan. Tactical policies that need
/// to compare sibling targets must use this exact prompt-local authority.
pub fn current_target_selection_targets(state: &GameState) -> Option<&[TargetRef]> {
    match &state.waiting_for {
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => {
            Some(selection.current_legal_targets.as_slice())
        }
        _ => None,
    }
}

fn target_selection_actions_without_simulation(state: &GameState) -> Option<Vec<GameAction>> {
    let (target_slots, current_slot) = match &state.waiting_for {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        }
        | WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => (target_slots, selection.current_slot),
        _ => return None,
    };

    let current_legal_targets = current_target_selection_targets(state)?;

    let mut actions: Vec<GameAction> = current_legal_targets
        .iter()
        .cloned()
        .map(|target| GameAction::ChooseTarget {
            target: Some(target),
        })
        .collect();

    if target_slots
        .get(current_slot)
        .is_some_and(|slot| slot.optional)
    {
        actions.push(GameAction::ChooseTarget { target: None });
    }

    Some(actions)
}

/// Returns target choices that cannot complete target declaration without
/// cloning the game state. Terminal choices and cancellation remain on the
/// validation pipeline because they can immediately advance into cost payment.
fn target_selection_actions_with_nonterminal_fast_path(
    state: &GameState,
) -> Option<Vec<GameAction>> {
    let WaitingFor::TargetSelection {
        pending_cast,
        target_slots,
        selection,
        ..
    } = &state.waiting_for
    else {
        return None;
    };

    let pipeline = FilterPipeline::default_pipeline();
    let mut actions = Vec::new();
    for candidate in candidate_actions(state) {
        let advances_without_completion = match &candidate.action {
            GameAction::ChooseTarget { target } => matches!(
                choose_target_for_ability(
                    state,
                    &pending_cast.ability,
                    target_slots,
                    &pending_cast.target_constraints,
                    selection,
                    target.clone(),
                ),
                Ok(TargetSelectionAdvance::InProgress(_))
            ),
            _ => false,
        };
        if advances_without_completion || pipeline.accepts(state, &candidate) {
            actions.push(candidate.action);
        }
    }
    Some(actions)
}

/// The flat priority-action list: validated candidate actions minus mana
/// abilities. This is the single authority for the non-target-selection action
/// body so the auto-pass probe (`priority_player_has_meaningful_action`) and
/// `with_flat_legal_actions` (behind `legal_actions` and `legal_actions_full`)
/// cannot drift. Auto-pass consumes only this list; it does
/// not need the spell-cost map or the grouped per-object map that
/// `legal_actions_full` additionally builds.
pub fn flat_priority_actions(state: &GameState) -> Vec<GameAction> {
    flat_priority_actions_with_probe(state, None)
}

pub fn flat_priority_actions_with_probe(
    state: &GameState,
    probe: Option<&crate::game::casting::PriorityCastProbe>,
) -> Vec<GameAction> {
    validated_candidate_actions_with_probe(state, probe)
        .into_iter()
        .map(|candidate| candidate.action)
        .filter(|action| !action.is_mana_ability())
        .collect()
}

/// The single authority for the flat legal-action list and for the state every
/// legal-action product is read from.
///
/// Prepares the state (payment-shadow projection, then the layer flush, wrapped
/// in a `PriorityCastProbe` at priority), computes the flat list against it,
/// and hands both to `finish`. Every public entry point ([`legal_actions`],
/// [`legal_actions_with_costs`], [`legal_actions_full`]) is a finisher over
/// this function, so their flat lists cannot drift. `finish` is a function
/// pointer (only a non-capturing closure coerces to it), not an `impl FnOnce`,
/// so a finisher cannot capture and read the unprepared state.
fn with_flat_legal_actions<R>(
    state: &GameState,
    finish: fn(&GameState, Vec<GameAction>) -> R,
) -> R {
    crate::game::casting::with_untap_witness_search_scope(|| {
        with_flat_legal_actions_inner(state, finish)
    })
}

fn with_flat_legal_actions_inner<R>(
    state: &GameState,
    finish: fn(&GameState, Vec<GameAction>) -> R,
) -> R {
    // CR 601.2h + CR 608.2c: enumerate against the replayed payment shadow so
    // the live choice remains actionable while canonical resources stay staged.
    let payment_projected;
    let state = if state.payment_transaction.is_some() {
        payment_projected = crate::game::payment_transaction::project(state);
        &payment_projected
    } else {
        state
    };
    let priority_probe_storage;
    let flushed_storage;
    let (state, priority_probe) = match &state.waiting_for {
        WaitingFor::Priority { player } => {
            priority_probe_storage = if state.layers_dirty.is_dirty() {
                crate::game::perf_counters::record_priority_cast_probe_state_clone();
                let mut flushed = state.clone();
                layers::flush_layers(&mut flushed);
                crate::game::casting::PriorityCastProbe::from_flushed_state(flushed, *player)
            } else {
                crate::game::casting::PriorityCastProbe::new(state, *player)
            };
            (
                priority_probe_storage.state(),
                Some(&priority_probe_storage),
            )
        }
        // These candidates are protocol answers, not actions on the current
        // board. The admission gate replays its own boundary and needs the live memo.
        WaitingFor::RespondToPrecastCopyShortcut { .. } => (state, None),
        _ if state.layers_dirty.is_dirty() => {
            flushed_storage = {
                let mut state = state.clone();
                layers::flush_layers(&mut state);
                state
            };
            (&flushed_storage, None)
        }
        _ => (state, None),
    };

    let mut actions: Vec<GameAction> =
        if context::target_selection_requires_reducer_validation(state) {
            target_selection_actions_with_nonterminal_fast_path(state).unwrap_or_else(|| {
                validated_candidate_actions(state)
                    .into_iter()
                    .map(|candidate| candidate.action)
                    .collect()
            })
        } else {
            target_selection_actions_without_simulation(state)
                .unwrap_or_else(|| flat_priority_actions_with_probe(state, priority_probe))
        };

    // Withdrawal is a human escape, not a tactical answer: offering it to
    // search would permit an endless open/cancel cycle at a shortened place.
    if state.waiting_for.is_turn_face_up_announcement() {
        actions.push(GameAction::CancelCast);
    }

    // This preference-setting action is intentionally excluded from AI candidate
    // generation: it changes future prompt behavior rather than making a tactical
    // game decision. It remains a legal player action, however, and must be present
    // in the engine snapshot so a queued UI choice is not discarded as stale.
    if matches!(
        &state.waiting_for,
        WaitingFor::OptionalEffectChoice {
            may_trigger_key: Some(_),
            ..
        }
    ) {
        actions.extend([
            GameAction::DecideOptionalEffectAndRemember {
                choice: AutoMayChoice::Accept,
                scope: crate::types::game_state::MayTriggerAutoChoiceScope::ExactInstance,
            },
            GameAction::DecideOptionalEffectAndRemember {
                choice: AutoMayChoice::Decline,
                scope: crate::types::game_state::MayTriggerAutoChoiceScope::ExactInstance,
            },
        ]);
        if matches!(
            &state.waiting_for,
            WaitingFor::OptionalEffectChoice {
                same_card_may_trigger_choice_available: true,
                ..
            }
        ) {
            actions.extend([
                GameAction::DecideOptionalEffectAndRemember {
                    choice: AutoMayChoice::Accept,
                    scope: crate::types::game_state::MayTriggerAutoChoiceScope::SameCard,
                },
                GameAction::DecideOptionalEffectAndRemember {
                    choice: AutoMayChoice::Decline,
                    scope: crate::types::game_state::MayTriggerAutoChoiceScope::SameCard,
                },
            ]);
        }
    }

    finish(state, actions)
}

/// Returns legal actions, spell costs, AND a per-permanent action grouping.
///
/// `legal_actions_by_object` maps each permanent (or hand-zone card) to the
/// engine-authoritative actions the frontend may offer for that object. The
/// grouped map includes mana actions that are intentionally absent from the
/// flat `actions` list; auto-pass consumes the flat list, while board
/// interaction consumes the grouped map.
///
/// It is the flat list from `with_flat_legal_actions` plus both display
/// products, read from the same prepared state.
pub fn legal_actions_full(state: &GameState) -> LegalActionsFull {
    with_flat_legal_actions(state, |state, actions| {
        let spell_costs = display_spell_costs(state);
        let grouped = group_legal_actions_by_object(state, &actions);
        (actions, spell_costs, grouped)
    })
}

/// The engine-effective display cost of every spell in a castable zone that the
/// priority holder (or, on a shared turn, each teammate) is permitted to cast,
/// whether or not it is castable or affordable right now, keyed by object. Empty outside
/// `WaitingFor::Priority`. Reads the state prepared by
/// `with_flat_legal_actions`.
fn display_spell_costs(state: &GameState) -> HashMap<ObjectId, ManaCost> {
    // Build spell costs map. The frontend display layer needs the
    // engine-effective cost (after Affinity / ReduceCost / commander tax / etc.)
    // for every spell the player owns in a castable zone — not just spells the
    // player can pay for right now. Otherwise the UI falls back to the printed
    // mana cost (e.g., Witherbloom, the Balancer would always show {5}{B}{G}
    // instead of the Affinity-reduced cost the engine actually charges).
    //
    // `display_spell_cost` is the single engine-authoritative source for cost
    // display — it suppresses situational restrictions (timing, mana, can't-cast
    // statics) but applies every cost-modifying static the cast pipeline would.
    let WaitingFor::Priority { player } = &state.waiting_for else {
        return HashMap::new();
    };
    let mut spell_costs = HashMap::new();
    crate::game::perf_counters::record_legal_actions_spell_cost_sweep();
    // CR 805.5a: every living teammate may cast when the team has priority,
    // so costs sweep for each member's castables — not just the holder's.
    // Objects are overwhelmingly single-owner (hands), so the merge rarely
    // collides; a shared-permission object both members can cast keeps the
    // last member's cost (viewer-scoped costs are the follow-up).
    let cost_owners: Vec<PlayerId> =
        if crate::game::topology::side_takes_shared_turn(state, *player) {
            crate::game::topology::team_members(state, *player)
        } else {
            vec![*player]
        };
    // Zone pre-filter is performance-only: skips the battlefield/stack/library
    // walk that has no chance of yielding a castable spell. Eligibility
    // (controller, foreign-cast permissions, zone) is decided centrally by
    // `display_spell_cost`. Do NOT filter by `obj.controller` here — Etali /
    // Dire Fleet Daredevil / Light-Paws-style `CastFromZone` permissions let
    // the active player cast cards owned/controlled by an opponent, and a
    // controller pre-filter would silently hide those cost displays.
    for owner in cost_owners {
        for obj in state.objects.values() {
            if !matches!(
                obj.zone,
                crate::types::zones::Zone::Hand
                    | crate::types::zones::Zone::Command
                    | crate::types::zones::Zone::Exile
                    | crate::types::zones::Zone::Graveyard
                    | crate::types::zones::Zone::Library
            ) {
                continue;
            }
            if let Some(cost) = crate::game::casting::display_spell_cost(state, owner, obj.id) {
                spell_costs.insert(obj.id, cost);
            }
        }
    }
    spell_costs
}

/// Groups the flat legal actions plus the activatable object mana actions by
/// source object (the board map). Reads the state prepared by
/// `with_flat_legal_actions`.
fn group_legal_actions_by_object(
    state: &GameState,
    actions: &[GameAction],
) -> HashMap<ObjectId, Vec<GameAction>> {
    // Group by source object using the engine-authoritative classifier.
    let object_mana_actions = {
        let _phase = crate::game::perf_counters::LegalityClonePhaseGuard::enter(
            crate::game::perf_counters::LegalityClonePhase::GroupedManaReadiness,
        );
        activatable_object_mana_actions(state)
    };
    let mut grouped: HashMap<ObjectId, Vec<GameAction>> = HashMap::new();
    for action in actions.iter().chain(object_mana_actions.iter()) {
        if let Some(id) = action.source_object() {
            // Dedup per object. During WaitingFor::ManaPayment the flat
            // candidate list already contains non-land mana abilities (e.g.
            // Birds of Paradise's ActivateAbility, emitted by
            // `mana_payment_actions` so the AI/server can pay), and the
            // `activatable_object_mana_actions` extension above re-derives the
            // same ones. `is_mana_ability()` only strips land taps, so the flat
            // copy is not filtered out — without this guard the per-object map
            // (the frontend ability picker) lists an identical mana ability
            // twice (the convoke "Add one mana of any color" duplicate).
            let bucket = grouped.entry(id).or_default();
            if !bucket.contains(action) {
                bucket.push(action.clone());
            }
        }
    }
    grouped
}

/// Engine-authored action sequence for the "tap all lands" mana-payment shortcut.
///
/// This is presentation policy, not a new game action: preserve battlefield order
/// and include a source only when it has exactly one legal land-mana action. A
/// source with multiple legal mana rows is deliberately omitted because choosing
/// among them is a player decision, not a deterministic shortcut.
pub fn mana_payment_shortcut_actions(
    state: &GameState,
    legal_actions_by_object: &HashMap<ObjectId, Vec<GameAction>>,
) -> Vec<GameAction> {
    if !matches!(state.waiting_for, WaitingFor::ManaPayment { .. }) {
        return Vec::new();
    }

    state
        .battlefield
        .iter()
        .filter_map(|object_id| {
            let mut options = legal_actions_by_object
                .get(object_id)?
                .iter()
                .filter(|action| matches!(action, GameAction::TapLandForMana { .. }));
            let action = options.next()?;
            options.next().is_none().then(|| action.clone())
        })
        .collect()
}

/// Returns `legal_actions_full` scoped to a specific viewer. Empty tuple if
/// `viewer` has no current action authority.
///
/// CR 117.1 — "which player can take actions at any given time is determined by
/// a system of priority. The player with priority may cast spells, activate
/// abilities, and take special actions." `WaitingFor::acting_player()` is the
/// engine's authoritative answer — it covers priority *and* non-priority
/// decision points like target selection during resolution.
///
/// This is the single engine-side authority for "what does player X need to
/// know" and exists to keep game-logic gating out of transport adapters. The
/// P2P multiplayer host broadcasts a filtered state + legal-actions payload
/// per guest; the Resolve All consent protocol additionally exposes each
/// frozen grantor's own revocation while a different representative is queued.
pub fn legal_actions_for_viewer(state: &GameState, viewer: PlayerId) -> LegalActionsFull {
    if let Some(actions) = resolve_all_actions_for_viewer(state, viewer) {
        return (actions, HashMap::new(), HashMap::new());
    }
    // CR 103.5: For simultaneous-decision states (MulliganDecision,
    // OpeningHandBottomCards), every pending player has a
    // legal action set, so guests in a multiplayer mulligan can see and submit
    // their own decisions concurrently.
    //
    // CR 724.5 + CR 724.8: Under a turn-control effect (Mindslaver, Emrakul,
    // Word of Command, Opposition Agent) the *controller* makes the controlled
    // player's choices while still making their own — but the controlled
    // player remains the active player (CR 724.3), so `acting_players()`
    // reports the controlled seat, not the authorized submitter. Authorize the
    // viewer through `is_authorized_submitter`, which maps every acting seat to
    // its authorized submitter, so the controller receives the controlled
    // turn's legal actions instead of an empty set (which would freeze the
    // controlled turn for them). Coincides with `acting_players().contains`
    // whenever no turn-control effect is active.
    if crate::game::turn_control::is_authorized_submitter(state, viewer) {
        let (actions, spell_costs, grouped) = legal_actions_full(state);
        (
            with_viewer_actions(state, viewer, actions),
            spell_costs,
            grouped,
        )
    } else {
        (Vec::new(), HashMap::new(), HashMap::new())
    }
}

/// Adds to a seat-agnostic enumeration the actions only `viewer`'s own seat is
/// offered. `UseSerumPowder` (CR 103.5b) and `FreeReveal` (CR 103.5, Dandan free
/// reveal) depend on one seat's hand, so no unscoped enumerator carries them:
/// they are emitted here, from the viewer's own pending entry, and a surface that
/// skips this call simply lacks them.
pub fn with_viewer_actions(
    state: &GameState,
    viewer: PlayerId,
    mut actions: Vec<GameAction>,
) -> Vec<GameAction> {
    for object_id in crate::game::mulligan::serum_powders_offered_to(state, viewer) {
        actions.push(GameAction::MulliganDecision {
            choice: MulliganChoice::UseSerumPowder { object_id },
        });
    }
    if crate::game::mulligan::free_reveal_offered_to(state, viewer) {
        actions.push(GameAction::MulliganDecision {
            choice: MulliganChoice::FreeReveal,
        });
    }
    actions
}

/// CR 118.3: maximum TOTAL read-out entries summed across every object bucket
/// in one `activation_block_reasons` result.
///
/// **On the total, NOT the key count.** The map is vector-valued
/// (`ObjectId -> Vec<AbilityBlockEntry>`), so its correct sibling is
/// `MAX_SNAPSHOT_LEGAL_ACTIONS_BY_OBJECT_TOTAL`, whose guard sums
/// `map.values().map(Vec::len).sum()` — NOT `MAX_SNAPSHOT_SPELL_COSTS`, which is
/// a key-count bound and is complete only because `spell_costs` holds one scalar
/// per key. A key-count bound here would leave every per-object vector
/// unbounded, which is the exact failure class this read-out's design exists to
/// avoid.
///
/// The bound lives in the ENGINE rather than in `server-core`'s wire guard
/// because the guard returns `Result` and a broadcast site drops the whole
/// message on `Err` — so a bound on a DISPLAY map could suppress a FUNCTIONAL
/// broadcast. `activation_block_reasons` truncates and returns a map instead:
/// it has no failure mode, so that path is never constructed. CLAUDE.md also
/// puts logic in the engine and keeps the transport a serialization boundary.
///
/// The value is generous by design: the read-out covers one acting seat, so a real board produces tens of entries, not thousands.
pub const MAX_ACTIVATION_BLOCK_TOTAL: usize = 1_000;

/// CR 113.6b + CR 108.4a: ordinary activations can function in a player's
/// hand or on a public source whose text permits this player to activate it.
fn off_battlefield_activation_sources(
    state: &GameState,
    player: PlayerId,
) -> impl Iterator<Item = ObjectId> + '_ {
    let graveyards = state
        .players
        .iter()
        .filter(|seat| state.zone_storage_seat(Zone::Graveyard, seat.id) == seat.id)
        .flat_map(|seat| state.graveyard_of(seat.id));
    state.players[player.0 as usize]
        .hand
        .iter()
        .chain(graveyards)
        .chain(&state.exile)
        .copied()
        .filter(move |id| {
            state.objects.get(id).is_some_and(|obj| {
                obj.controller_or_owner() == player
                    || casting::object_permits_non_controller_activation(state, player, obj)
            })
        })
}

/// CR 113.6b + CR 605.1a: resolve the origin and actor of each non-mana
/// definition before probing its costs. Library Plot is restricted to the
/// separately authorized ability on the top card.
fn ordinary_activation_indices(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    required_activation_zone: Option<Zone>,
) -> impl Iterator<Item = usize> + '_ {
    casting::activated_ability_definitions(state, source)
        .into_iter()
        .filter_map(move |(index, def)| {
            (def.kind == AbilityKind::Activated
                && required_activation_zone.is_none_or(|zone| def.activation_zone == Some(zone))
                && !mana_abilities::is_mana_ability(&def)
                && casting::activation_source_and_activator_are_structurally_eligible(
                    state, player, source, &def,
                ))
            .then_some(index)
        })
}

/// CR 118.3: collect one object's unaffordable non-mana activated abilities.
fn collect_activation_block_reasons_for_object(
    state: &GameState,
    player: PlayerId,
    gates: &restrictions::ActivationRestrictionStaticGates,
    obj_id: ObjectId,
    required_activation_zone: Option<Zone>,
    examined: &mut usize,
    out: &mut HashMap<ObjectId, Vec<AbilityBlockEntry>>,
) {
    let mut entries: Vec<AbilityBlockEntry> = Vec::new();
    for ability_index in
        ordinary_activation_indices(state, player, obj_id, required_activation_zone)
    {
        *examined += 1;
        if let Some(reason) =
            casting::activation_cost_block_reason(state, player, obj_id, ability_index, gates)
        {
            entries.push(AbilityBlockEntry {
                ability_index,
                reason,
            });
        }
    }
    if !entries.is_empty() {
        out.insert(obj_id, entries);
    }
}

/// CR 118.3 + CR 602.5: per-object read-out of activated abilities the acting
/// player is NOT being offered solely because they can't pay the cost right now.
///
/// TRANSPORT CALLERS MUST USE [`activation_block_reasons_for_viewer`].
///
/// CR 117.1: this function is UNSCOPED. It returns the acting player's read-out
/// regardless of who is asking. It is `pub` only for the viewer-less
/// `engine-wasm` entry point (`get_legal_actions_js`), which no client surface
/// reads. Publishing this map from a
/// multi-recipient transport leaks a controller-relative payability read-out to
/// opponents — the disclosure defect this design exists to avoid.
///
/// Deliberately NOT part of `LegalActionsFull`. Learning the reason requires
/// running the target-legality tail that `ActivationQuery::Legality`
/// short-circuits past at the CR 118.3 exit, so this is strictly more work than
/// enforcement needs. `server-core::session`, the three `phase-ai` policies and
/// `legal_actions_bench` call `legal_actions_full` and must never pay for it —
/// a separate entry point is how they don't. Same split as
/// `flat_priority_actions` deliberately doing less than `legal_actions_full`.
///
/// CR 117.1b — "A player may activate an activated ability any time they have
/// priority" — is why this is gated on `WaitingFor::Priority` rather than
/// computed on every tick: an activated ability can ONLY be activated at
/// priority, so an explanation of why you cannot activate one is only
/// actionable in that window. The gate is the rule, not an optimisation.
///
/// The source and activator gates are shared with the offered actions. The
/// hand stays private; graveyard and exile sources can authorize another seat.
///
/// Bounded by [`MAX_ACTIVATION_BLOCK_TOTAL`]. Returns a map, never a `Result`.
/// Runs in one shared untap-witness search budget/memo scope so a display
/// refresh cannot repeat the bounded BFS per ability outside the legal-action
/// snapshot's scope.
pub fn activation_block_reasons(state: &GameState) -> HashMap<ObjectId, Vec<AbilityBlockEntry>> {
    crate::game::casting::with_untap_witness_search_scope(|| activation_block_reasons_inner(state))
}

fn activation_block_reasons_inner(state: &GameState) -> HashMap<ObjectId, Vec<AbilityBlockEntry>> {
    // CR 117.1b: only actionable at priority.
    let WaitingFor::Priority { player } = &state.waiting_for else {
        return HashMap::new();
    };
    let player = *player;

    // CR 613.1: the read-out must be produced from the SAME state binding the
    // offered actions come from, or `activated_ability_definitions`'
    // layer-sensitive ability indices disagree with the indices the offered
    // `GameAction::ActivateAbility`s carry. Same layers-flush handling
    // `legal_actions_full` uses, and the same counter, so the once-per-call
    // whole-state clone is visible to a clone-budget measurement.
    let flushed_owned;
    let state: &GameState = if state.layers_dirty.is_dirty() {
        crate::game::perf_counters::record_priority_cast_probe_state_clone();
        flushed_owned = {
            let mut flushed = state.clone();
            layers::flush_layers(&mut flushed);
            flushed
        };
        &flushed_owned
    } else {
        state
    };

    // Share one restriction snapshot across the read-out.
    let gates = restrictions::ActivationRestrictionStaticGates::compute(state);
    let mut blocked: HashMap<ObjectId, Vec<AbilityBlockEntry>> = HashMap::new();
    let mut examined = 0usize;

    // CR 602.2: controllers and explicitly permitted activators can act.
    for &obj_id in &state.battlefield {
        if let Some(obj) = state.objects.get(&obj_id) {
            if obj.controller == player
                || casting::object_permits_non_controller_activation(state, player, obj)
            {
                collect_activation_block_reasons_for_object(
                    state,
                    player,
                    &gates,
                    obj_id,
                    None,
                    &mut examined,
                    &mut blocked,
                );
            }
        }
    }

    // CR 408.3: the command zone holds specially designated cards only in the
    // casual variants that define them (Commander, Planechase, ...), so this
    // scan costs formats without one nothing.
    if state.format_config.command_zone {
        for &obj_id in &state.command_zone {
            if let Some(obj) = state.objects.get(&obj_id) {
                if obj.controller == player {
                    collect_activation_block_reasons_for_object(
                        state,
                        player,
                        &gates,
                        obj_id,
                        None,
                        &mut examined,
                        &mut blocked,
                    );
                }
            }
        }
    }

    for obj_id in off_battlefield_activation_sources(state, player) {
        collect_activation_block_reasons_for_object(
            state,
            player,
            &gates,
            obj_id,
            None,
            &mut examined,
            &mut blocked,
        );
    }

    // CR 702.170b: the plot special action on the top card of this player's own
    // library. Player-scoped BY CONSTRUCTION (it is the top of that player's
    // library), not by an `obj.controller` filter — as in the offer path.
    if let Some((top_id, _src_id)) = casting::top_of_library_plot_source(state, player) {
        collect_activation_block_reasons_for_object(
            state,
            player,
            &gates,
            top_id,
            Some(Zone::Library),
            &mut examined,
            &mut blocked,
        );
    }

    crate::game::perf_counters::record_activation_block_display_abilities_examined(examined);

    truncate_activation_block_reasons(blocked)
}

/// CR 118.3: enforce [`MAX_ACTIVATION_BLOCK_TOTAL`] on the TOTAL entry count
/// across every bucket, deterministically.
///
/// Truncation walks objects in `ObjectId` order and abilities in
/// `ability_index` order, so the same board truncates identically for every
/// recipient and across repeated calls. Returns a map and cannot fail.
fn truncate_activation_block_reasons(
    mut blocked: HashMap<ObjectId, Vec<AbilityBlockEntry>>,
) -> HashMap<ObjectId, Vec<AbilityBlockEntry>> {
    let total: usize = blocked.values().map(Vec::len).sum();
    if total <= MAX_ACTIVATION_BLOCK_TOTAL {
        return blocked;
    }
    let mut ids: Vec<ObjectId> = blocked.keys().copied().collect();
    ids.sort_unstable();
    let mut remaining = MAX_ACTIVATION_BLOCK_TOTAL;
    let mut truncated: HashMap<ObjectId, Vec<AbilityBlockEntry>> = HashMap::new();
    for id in ids {
        if remaining == 0 {
            break;
        }
        let Some(mut entries) = blocked.remove(&id) else {
            continue;
        };
        entries.sort_unstable_by_key(|entry| entry.ability_index);
        entries.truncate(remaining);
        remaining -= entries.len();
        if !entries.is_empty() {
            truncated.insert(id, entries);
        }
    }
    truncated
}

/// CR 117.1: viewer-scoped sibling of [`activation_block_reasons`], mirroring
/// `legal_actions_for_viewer` — empty for any viewer without action authority.
///
/// This is the entry point every multi-recipient transport must call.
pub fn activation_block_reasons_for_viewer(
    state: &GameState,
    viewer: PlayerId,
) -> HashMap<ObjectId, Vec<AbilityBlockEntry>> {
    if crate::game::turn_control::is_authorized_submitter(state, viewer) {
        activation_block_reasons(state)
    } else {
        HashMap::new()
    }
}

fn resolve_all_actions_for_viewer(state: &GameState, viewer: PlayerId) -> Option<Vec<GameAction>> {
    let epoch = match &state.waiting_for {
        WaitingFor::ResolveAllConsent { epoch, .. } | WaitingFor::ResolveAllReady { epoch } => {
            *epoch
        }
        _ => return None,
    };
    let run = state
        .resolve_all_consent_run
        .as_ref()
        .filter(|run| run.epoch == epoch)?;
    let mut actions = Vec::new();
    if let WaitingFor::ResolveAllConsent { representative, .. } = &state.waiting_for {
        if run.authorized_submitter_for(*representative) == Some(viewer) {
            actions.extend([
                GameAction::RespondResolveAllConsent {
                    epoch,
                    decision: crate::types::actions::ResolveAllConsentDecision::Grant,
                },
                GameAction::RespondResolveAllConsent {
                    epoch,
                    decision: crate::types::actions::ResolveAllConsentDecision::Decline,
                },
            ]);
        }
    }
    actions.extend(run.participants.iter().filter_map(|participant| {
        (participant.granted
            && crate::game::turn_control::resolve_all_granted_submitter(
                state,
                epoch,
                participant.representative,
            ) == Some(viewer))
        .then_some(GameAction::RevokeResolveAllConsent {
            epoch,
            representative: participant.representative,
        })
    }));
    Some(actions)
}

/// Non-fatal diagnostic describing a wedged decision point.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StuckDecisionDiagnostic {
    pub waiting_for_kind: &'static str,
    pub stuck_players: Vec<PlayerId>,
}

/// Detects an engine-level progress wedge: a decision is owed but no authorized
/// submitter can produce any legal action, so the game cannot advance. This is
/// an engine anomaly detector (a misrouted/unsatisfiable `WaitingFor`), NOT a
/// rules implementation, so it carries no CR citation. Surfaced as a non-fatal
/// diagnostic; does NOT mutate state.
///
/// Returns `None` for `Priority` (passing priority is always legal) and for
/// states with no acting player (e.g. `GameOver`), and only fires when *every*
/// authorized submitter has an empty legal-action set.
pub fn stuck_decision_diagnostic(state: &GameState) -> Option<StuckDecisionDiagnostic> {
    // Cheap pre-gate: `Priority` (passing is always legal) and states with no
    // acting player are never wedged, and this branch enumerates no actions.
    if state.waiting_for.acting_players().is_empty()
        || matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        return None;
    }
    let submitters = crate::game::turn_control::authorized_submitters(state);
    if submitters.is_empty() {
        return None;
    }
    // Every authorized submitter resolves to the same global legal-action set
    // (`legal_actions_for_viewer` returns `legal_actions_full`, whose flat list is
    // `legal_actions`, for any of them), so compute the emptiness once rather
    // than per submitter. When empty, no submitter can act and all submitter
    // seats are stuck.
    if !legal_actions(state).is_empty() {
        return None;
    }
    Some(StuckDecisionDiagnostic {
        waiting_for_kind: state.waiting_for.variant_name(),
        stuck_players: submitters,
    })
}

/// CR 117.1d + CR 605.3a: the player who may activate mana abilities at the
/// live prompt, if any — the single gate for the grouped board map
/// (`activatable_object_mana_actions`) and the human interaction projection
/// (`interaction::actor_candidates`); the dispatch arms refuse the same
/// actions where it answers `None`.
pub(crate) fn mana_action_player(state: &GameState) -> Option<PlayerId> {
    match &state.waiting_for {
        // CR 605.3a: an unless payment that asks for no mana admits no mana
        // ability, at its offer and at its continuation;
        // `refuse_mana_where_none_is_asked` refuses the same actions.
        WaitingFor::UnlessPayment { .. }
            if crate::game::engine_payment_choices::unless_prompt_asks_for_no_mana(state) =>
        {
            None
        }
        // CR 605.3a + CR 608.2d: an optional-effect offer admits mana abilities
        // only when its "may" pays mana; `optional_effect_pays_mana` is the
        // single predicate, and the dispatch arms refuse the same actions.
        WaitingFor::OptionalEffectChoice { player, .. }
            if crate::game::engine_payment_choices::optional_effect_pays_mana(state) =>
        {
            Some(*player)
        }
        WaitingFor::Priority { player }
        | WaitingFor::ManaPayment { player, .. }
        | WaitingFor::ManaAbilityManaPayment { player, .. }
        | WaitingFor::UnlessPayment { player, .. } => Some(*player),
        _ => None,
    }
}

/// CR 605.3a: Enumerate activatable mana abilities for the acting player.
///
/// Mirrors the per-ability scan pattern in `mana_sources::scan_mana_abilities` rather
/// than using the single `mana_ability_index` derived field, since a permanent may have
/// multiple mana abilities. Per-ability tap/sickness guards match `scan_mana_abilities`:
/// only abilities with a tap cost component require the permanent to be untapped and
/// free of summoning sickness (CR 302.6). Mana abilities don't use the stack (CR 605.3a).
fn activatable_object_mana_actions(state: &GameState) -> Vec<GameAction> {
    let Some(player) = mana_action_player(state) else {
        return Vec::new();
    };

    // CR 805.5a: every living teammate may activate mana abilities when the
    // team has priority — merge each member's sources (disjoint objects, so
    // no collisions) instead of the holder's alone. The grouped map is what
    // the frontend offers each player (CR 605.3a).
    if matches!(&state.waiting_for, WaitingFor::Priority { .. })
        && crate::game::topology::side_takes_shared_turn(state, player)
    {
        return crate::game::topology::team_members(state, player)
            .into_iter()
            .flat_map(|member| {
                mana_sources::mana_actions_for_player(
                    state,
                    member,
                    ManaActivationPurpose::Explicit,
                )
            })
            .collect();
    }
    mana_sources::mana_actions_for_player(state, player, ManaActivationPurpose::Explicit)
}

/// Construct one bounded choice. For an opposing library, deny its best cards
/// first and leave the least valuable cards closest to the next draw.
pub fn library_top_arrangement_action(
    chooser: crate::types::player::PlayerId,
    sets: &[crate::types::game_state::LibraryTopSet],
    value: impl Fn(crate::types::player::PlayerId, crate::types::identifiers::ObjectId) -> f64,
) -> GameAction {
    let arrangements = sets
        .iter()
        .map(|set| {
            let mut cards = set.cards.clone();
            cards.sort_by(|a, b| value(set.holder, *b).total_cmp(&value(set.holder, *a)));
            let (top, bottom) = if set.holder == chooser {
                (cards, Vec::new())
            } else {
                let mut top = cards.split_off(cards.len().div_ceil(2));
                top.reverse();
                (top, cards)
            };
            crate::types::actions::LibraryTopArrangement {
                holder: set.holder,
                top,
                bottom,
            }
        })
        .collect();
    GameAction::ArrangeLibraryTop { arrangements }
}

#[cfg(test)]
mod tests {
    use crate::types::game_state::TargetEffectDetail;
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::{
        candidate_actions, cheap_reject_candidate, end_continuous_effect_offers, legal_actions,
        legal_actions_for_viewer, legal_actions_full, stuck_decision_diagnostic,
        validated_candidate_actions,
    };
    use crate::game::engine::apply_as_current;
    use crate::game::mana_sources;
    use crate::game::priority::{standing_priority_pass, StandingPriorityPass};
    use crate::game::zones::create_object;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::EffectKind;
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ChoiceType, ContinuousModification,
        ControllerRef, Effect, FilterProp, ManaContribution, ManaProduction, QuantityExpr,
        ResolvedAbility, SacrificeCost, SearchSelectionConstraint, StaticDefinition,
        TapCreaturesSelectionMode, TargetFilter, TargetRef, TriggerDefinition, TypeFilter,
        TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{
        CastingVariant, ConvokeMode, CostResume, DistributionUnit, EndEffectGroupId, GameState,
        MulliganDecisionEntry, MulliganDecisionPhase, PayCostKind, PendingCast,
        PendingMulliganAction, PriorityPassingMode, StackEntry, StackEntryKind, WaitingFor,
    };
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::{Keyword, KeywordKind};
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use crate::types::phase::{Phase, PhaseStop, PhaseStopScope};
    use crate::types::player::PlayerId;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    fn setup_priority() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state
    }

    const PROBE_FERTILE: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color.";
    const PROBE_NYKTHOS: &str = "{T}: Add {C}.\n{2}, {T}: Choose a color. Add an amount of mana of that color equal to your devotion to that color. (Your devotion to a color is the number of mana symbols of that color in the mana costs of permanents you control.)";

    fn selected_probe_option(
        state: &GameState,
        land: ObjectId,
        aura: ObjectId,
        base: ManaType,
        extra: ManaType,
    ) -> mana_sources::ManaSourceOption {
        let option =
            mana_sources::activatable_land_mana_options(state, land, PlayerId(0))
                .into_iter()
                .find(|option| {
                    option.mana_type == base
                && option.taps_for_mana_overrides.iter().any(|(reference, value)|
                    reference.source.object_id == aura
                    && *value == crate::types::game_state::ProductionOverride::SingleColor(extra))
                })
                .expect("the real producer exposes an exact selected Aura color");
        assert_eq!(option.taps_for_mana_overrides.len(), 1);
        let refs: Vec<_> = crate::game::functioning_abilities::active_trigger_definitions(
            state,
            &state.objects[&aura],
        )
        .map(|active| active.definition_ref)
        .collect();
        assert_eq!(refs.len(), 1);
        assert_eq!(option.taps_for_mana_overrides[0].0, refs[0]);
        option
    }

    fn forest_probe_board(
        intrinsic: bool,
        observer: bool,
    ) -> (crate::game::scenario::GameRunner, ObjectId, ObjectId) {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::parse_mtgjson_mana_cost;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // Empty Oracle here is explicitly the existing helper-domain subtype
        // fallback, not a claim that an ordinary printed Forest is unindexed.
        let forest = scenario
            .add_land_from_oracle(P0, "Forest", if intrinsic { "" } else { "({T}: Add {G}.)" })
            .with_subtypes(vec!["Forest"])
            .id();
        let aura = scenario
            .add_enchantment_from_oracle(P0, "Fertile Ground", PROBE_FERTILE)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        if observer {
            scenario.add_enchantment_from_oracle(P0, "Manabarbs",
                "Whenever a player taps a land for mana, this enchantment deals 1 damage to that player.")
                .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"));
        }
        let mut runner = scenario.build();
        crate::game::effects::attach::attach_to(runner.state_mut(), aura, forest);
        crate::game::layers::evaluate_layers(runner.state_mut());
        if intrinsic {
            let land = runner.state_mut().objects.get_mut(&forest).unwrap();
            land.abilities = Arc::new(Vec::new());
            land.base_abilities = Arc::new(Vec::new());
        }
        (runner, forest, aura)
    }

    /// CR 106.3 + CR 608.2d + CR 605.4a: the actual candidate-clone handoff
    /// retains selected G (GG), while the independent W choice gives GW.
    #[test]
    fn mana_option_trigger_probe_keeps_selected_aura_color() {
        let (mut runner, forest, aura) = forest_probe_board(false, false);
        let original = serde_json::to_value(runner.state()).unwrap();
        for extra in [ManaType::Green, ManaType::White] {
            let option =
                selected_probe_option(runner.state(), forest, aura, ManaType::Green, extra);
            assert!(option.ability_index.is_some());
            let mut probe = runner.state().clone();
            assert!(!super::resolve_mana_option_for_trigger_probe(
                &mut probe,
                PlayerId(0),
                &option
            ));
            assert!(probe.objects[&forest].tapped);
            let units: Vec<_> = probe.players[0].mana_pool.units().collect();
            assert_eq!(units.len(), 2);
            assert_eq!(
                units
                    .iter()
                    .filter(|unit| unit.source_id == forest && unit.color == ManaType::Green)
                    .count(),
                1
            );
            assert_eq!(
                units.iter().filter(|unit| unit.source_id == aura).count(),
                1
            );
            assert_eq!(
                probe.players[0].mana_pool.count_color(ManaType::Green),
                if extra == ManaType::Green { 2 } else { 1 },
                "the selected handoff must produce GG rather than the default GW: {units:?}"
            );
            assert_eq!(
                units
                    .iter()
                    .filter(|unit| unit.source_id == aura && unit.color == extra)
                    .count(),
                1
            );
            assert!(probe.pending_taps_for_mana_overrides.is_empty());
            assert!(matches!(
                probe.waiting_for,
                WaitingFor::Priority {
                    player: PlayerId(0)
                }
            ));
            assert!(probe.stack.is_empty());
        }
        assert_eq!(serde_json::to_value(runner.state()).unwrap(), original);
        let (_, _, grouped) = legal_actions_full(runner.state());
        let action = grouped[&forest].iter().find(|action| matches!(action,
            GameAction::TapLandForMana { selection, .. }
                if selection.taps_for_mana.iter().any(|selected|
                    selected.source.object_id == aura
                    && selected.production_override == crate::types::game_state::ProductionOverride::SingleColor(ManaType::Green))))
            .expect("the public counterpart offers the selected G action").clone();
        let events = runner.act(action).unwrap().events;
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Green),
            2
        );
        for source in [forest, aura] {
            assert_eq!(events.iter().filter(|event| matches!(event,
                crate::types::events::GameEvent::ManaAdded { source_id, mana_type: ManaType::Green, .. }
                    if *source_id == source)).count(), 1);
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    /// CR 305.6 + CR 605.4a: the legacy subtype-only route uses the same
    /// real activation/event authority and settles its nondefault Aura once.
    #[test]
    fn mana_option_trigger_probe_settles_intrinsic_selected_aura() {
        let (runner, forest, aura) = forest_probe_board(true, false);
        let option = selected_probe_option(
            runner.state(),
            forest,
            aura,
            ManaType::Green,
            ManaType::Green,
        );
        assert_eq!(option.ability_index, None);
        let mut probe = runner.state().clone();
        assert!(!super::resolve_mana_option_for_trigger_probe(
            &mut probe,
            PlayerId(0),
            &option
        ));
        assert!(probe.objects[&forest].tapped);
        assert_eq!(probe.players[0].mana_pool.total(), 2);
        assert_eq!(probe.players[0].mana_pool.count_color(ManaType::Green), 2);
        assert_eq!(
            probe.players[0]
                .mana_pool
                .units()
                .filter(|unit| unit.source_id == aura)
                .count(),
            1
        );
        assert!(probe.pending_taps_for_mana_overrides.is_empty());
        assert!(matches!(probe.waiting_for, WaitingFor::Priority { .. }));
        assert!(probe.stack.is_empty());
        assert!(!runner.state().objects[&forest].tapped);
        assert!(runner.state().players[0].mana_pool.is_empty());
    }

    /// CR 118.3 + CR 700.5 + CR 605.4a: independently paid C/C precedes
    /// Nykthos's live devotion and selected U. Real observers and pauses keep
    /// their own outcome; choosing a different color is not an observer.
    #[test]
    fn mana_option_trigger_probe_uses_cost_and_observer_boundaries() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::events::GameEvent;
        use crate::types::mana::parse_mtgjson_mana_cost;
        for observer in [false, true] {
            let (mut runner, forest, aura) = forest_probe_board(false, observer);
            let sources = mana_sources::taps_for_mana_trigger_sources(runner.state());
            let gates = crate::game::mana_abilities::ManaActivationGates::compute(runner.state());
            let option = selected_probe_option(
                runner.state(),
                forest,
                aura,
                ManaType::Green,
                ManaType::Green,
            );
            assert_eq!(
                super::activate_mana_action_would_queue_non_mana_trigger(
                    runner.state(),
                    P0,
                    forest,
                    option.ability_index.unwrap(),
                    &sources,
                    &gates
                ),
                observer
            );
            assert_eq!(
                super::tap_land_action_would_queue_non_mana_trigger(
                    runner.state(),
                    P0,
                    forest,
                    &sources,
                    &gates
                ),
                observer
            );
            assert_eq!(
                super::grouped_mana_requires_priority(runner.state(), P0),
                observer
            );
            let mut probe = runner.state().clone();
            assert_eq!(
                super::resolve_mana_option_for_trigger_probe(&mut probe, P0, &option),
                observer
            );
            assert_eq!(probe.players[0].mana_pool.count_color(ManaType::Green), 2);
            let (_, _, grouped) = legal_actions_full(runner.state());
            let action = grouped[&forest].iter().find(|action| matches!(action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.taps_for_mana.iter().any(|selected|
                        selected.production_override == crate::types::game_state::ProductionOverride::SingleColor(ManaType::Green))))
                .unwrap().clone();
            runner.act(action).unwrap();
            if observer {
                assert!(!runner.state().stack.is_empty());
                runner.advance_until_stack_empty();
                // CR 120.3a: the real Manabarbs observer deals one damage.
                assert_eq!(runner.state().players[0].life, 19);
            } else {
                assert_eq!(runner.state().players[0].life, 20);
            }
            assert_eq!(runner.state().players[0].mana_pool.total(), 2);
            assert!(runner.state().stack.is_empty());
        }
        for aura_controller in [P0, P1] {
            for paused in [false, true] {
                let mut scenario = GameScenario::new();
                scenario.at_phase(Phase::PreCombatMain);
                let nykthos = scenario
                    .add_land_from_oracle(P0, "Nykthos, Shrine to Nyx", PROBE_NYKTHOS)
                    .as_legendary()
                    .id();
                scenario
                    .add_creature_from_oracle(P0, "Leatherback Baloth", 4, 5, "")
                    .with_subtypes(vec!["Beast"])
                    .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}{G}"));
                let aura = scenario
                    .add_enchantment_from_oracle(aura_controller, "Fertile Ground", PROBE_FERTILE)
                    .with_subtypes(vec!["Aura"])
                    .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
                    .id();
                let funders = if paused {
                    scenario.add_enchantment_from_oracle(P1, "Rest in Peace",
                        "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.")
                        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"));
                    scenario.add_enchantment_from_oracle(P1, "Leyline of the Void",
                        "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.")
                        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{B}"));
                    vec![scenario
                        .add_creature_from_oracle(
                            P0,
                            "Basal Thrull",
                            1,
                            2,
                            "{T}, Sacrifice this creature: Add {B}{B}.",
                        )
                        .with_subtypes(vec!["Thrull"])
                        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
                        .id()]
                } else {
                    (0..2)
                        .map(|_| {
                            scenario
                                .add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.")
                                .id()
                        })
                        .collect::<Vec<_>>()
                };
                let mut runner = scenario.build();
                crate::game::effects::attach::attach_to(runner.state_mut(), aura, nykthos);
                crate::game::layers::evaluate_layers(runner.state_mut());
                let green = if aura_controller == P0 { 4 } else { 3 };
                assert_eq!(
                    crate::game::devotion::count_devotion(runner.state(), P0, &[ManaColor::Green]),
                    green
                );
                let option = selected_probe_option(
                    runner.state(),
                    nykthos,
                    aura,
                    ManaType::Green,
                    ManaType::Blue,
                );
                assert_eq!(option.ability_index, Some(1));
                let original = serde_json::to_value(runner.state()).unwrap();
                let mut probe = runner.state().clone();
                assert!(!super::resolve_mana_option_for_trigger_probe(
                    &mut probe, P0, &option
                ));
                assert_eq!(serde_json::to_value(runner.state()).unwrap(), original);
                if paused {
                    assert!(matches!(
                        probe.waiting_for,
                        WaitingFor::ReplacementChoice {
                            player: P0,
                            candidate_count: 2,
                            ..
                        }
                    ));
                    assert!(!probe.objects[&nykthos].tapped);
                    assert!(probe.players[0].mana_pool.is_empty());
                    let Some(crate::types::game_state::PendingCostMoveResume::ManaAbilityPayment {
                        cursor,
                        ..
                    }) = &probe.pending_cost_move_resume
                    else {
                        panic!("the real replacement pause retains the activation cursor");
                    };
                    let parent = cursor
                        .parent
                        .as_ref()
                        .expect("the cost-paying child retains Nykthos");
                    assert_eq!(parent.pending.source_id, nykthos);
                    assert_eq!(
                        parent.pending.selected_taps_for_mana,
                        option
                            .semantic_selection(runner.state())
                            .unwrap()
                            .taps_for_mana
                    );
                } else {
                    assert!(probe.objects[&nykthos].tapped);
                    assert!(funders.iter().all(|source| probe.objects[source].tapped));
                    assert_eq!(
                        probe.players[0].mana_pool.count_color(ManaType::Green),
                        green as usize
                    );
                    assert_eq!(probe.players[0].mana_pool.count_color(ManaType::Blue), 1);
                    assert!(matches!(probe.waiting_for, WaitingFor::Priority { .. }));
                }
                let (_, _, grouped) = legal_actions_full(runner.state());
                let action = grouped[&nykthos].iter().find(|action| matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == ManaType::Green
                        && selection.taps_for_mana.iter().any(|selected|
                            selected.source.object_id == aura
                            && selected.production_override == crate::types::game_state::ProductionOverride::SingleColor(ManaType::Blue))))
                    .expect("public independently funded G/U capability").clone();
                let mut events = runner.act(action).unwrap().events;
                if paused {
                    assert!(matches!(
                        runner.state().waiting_for,
                        WaitingFor::ReplacementChoice {
                            player: P0,
                            candidate_count: 2,
                            ..
                        }
                    ));
                    let restored =
                        serde_json::from_slice(&serde_json::to_vec(runner.state()).unwrap())
                            .unwrap();
                    runner = crate::game::scenario::GameRunner::from_state(restored);
                    events.extend(
                        runner
                            .act(GameAction::ChooseReplacement { index: 1 })
                            .unwrap()
                            .events,
                    );
                }
                assert_eq!(
                    runner.state().players[0]
                        .mana_pool
                        .count_color(ManaType::Green),
                    green as usize
                );
                assert_eq!(
                    runner.state().players[0]
                        .mana_pool
                        .count_color(ManaType::Blue),
                    1
                );
                assert!(runner.state().players[1].mana_pool.is_empty());
                for source in &funders {
                    assert_eq!(
                        events
                            .iter()
                            .filter(|event| matches!(event,
                        GameEvent::ManaAdded { source_id, .. } if source_id == source))
                            .count(),
                        if paused { 2 } else { 1 }
                    );
                }
                assert!(runner.state().stack.is_empty());
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                assert!(runner.state().pending_taps_for_mana_overrides.is_empty());
                if !paused {
                    for malformed in [0, 1, 2] {
                        let mut bad = option.clone();
                        let mut state: GameState =
                            serde_json::from_value(original.clone()).unwrap();
                        match malformed {
                            0 => bad.ability_index = Some(usize::MAX),
                            1 => bad.object_id = ObjectId(u64::MAX),
                            2 => state.objects.get_mut(&nykthos).unwrap().controller = P1,
                            _ => unreachable!(),
                        }
                        assert!(!super::resolve_mana_option_for_trigger_probe(
                            &mut state, P0, &bad
                        ));
                        assert!(state.players[0].mana_pool.is_empty());
                        assert!(funders.iter().all(|source| !state.objects[source].tapped));
                    }
                }
            }
        }
    }

    #[test]
    fn end_continuous_effect_offer_projection_preserves_engine_order_and_payload() {
        let first = GameAction::EndContinuousEffect {
            group: EndEffectGroupId(8),
            source_name: "Calming Licid".to_string(),
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            },
        };
        let second = GameAction::EndContinuousEffect {
            group: EndEffectGroupId(13),
            source_name: "Convulsing Licid".to_string(),
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
        };
        let actions = vec![
            GameAction::PassPriority,
            first.clone(),
            GameAction::CancelCast,
            second.clone(),
        ];

        assert_eq!(
            end_continuous_effect_offers(&actions),
            vec![first, second],
            "the engine projection must preserve the legal-action order and exact \
             dispatch/display payload"
        );
    }

    fn setup_opponent_priority(phase: Phase) -> GameState {
        let mut state = setup_priority();
        state.phase = phase;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state
    }

    fn meaningful_priority_actions() -> Vec<GameAction> {
        vec![
            GameAction::PassPriority,
            GameAction::TurnFaceUp {
                object_id: ObjectId(999),
                x: Some(0),
            },
        ]
    }

    #[test]
    fn low_use_window_mode_fast_passes_only_empty_upkeep_draw_and_end_on_any_turn() {
        for phase in [Phase::Upkeep, Phase::Draw, Phase::End] {
            let mut state = setup_priority();
            state.phase = phase;
            let actions = meaningful_priority_actions();

            assert!(
                !super::auto_pass_recommended(&state, &actions),
                "Standard must preserve the meaningful-action hold in {phase:?}"
            );
            state
                .priority_passing_modes
                .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
            assert!(
                super::auto_pass_recommended(&state, &actions),
                "the low-use-window mode should pass the active player's empty {phase:?} window"
            );
        }

        let mut precombat = setup_priority();
        precombat.phase = Phase::PreCombatMain;
        precombat
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
        assert!(!super::auto_pass_recommended(
            &precombat,
            &meaningful_priority_actions()
        ));

        // CR 117.3d: the same three windows pass on an opponent's turn, with the
        // meaningful action held by Standard on that turn first (reach guard).
        for phase in [Phase::Upkeep, Phase::Draw, Phase::End] {
            let mut opponent_turn = setup_opponent_priority(phase);
            assert!(
                !super::auto_pass_recommended(&opponent_turn, &meaningful_priority_actions()),
                "Standard must hold the meaningful action on an opponent's {phase:?}"
            );
            opponent_turn
                .priority_passing_modes
                .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
            assert!(
                super::auto_pass_recommended(&opponent_turn, &meaningful_priority_actions()),
                "the low-use-window mode should pass an opponent's empty {phase:?} window"
            );
        }

        // Other phases of an opponent's turn are still held.
        let mut opponent_main = setup_opponent_priority(Phase::PreCombatMain);
        opponent_main
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
        assert!(!super::auto_pass_recommended(
            &opponent_main,
            &meaningful_priority_actions()
        ));

        let mut non_priority = setup_priority();
        non_priority.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        non_priority
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
        assert!(!super::auto_pass_recommended(
            &non_priority,
            &meaningful_priority_actions()
        ));
    }

    #[test]
    fn low_use_window_mode_uses_only_the_authorized_submitters_phase_stops() {
        let stop = PhaseStop {
            phase: Phase::End,
            scope: PhaseStopScope::AllTurns,
        };
        let mut state = setup_priority();
        state.phase = Phase::End;
        state.turn_decision_controller = Some(PlayerId(1));
        state.priority_player = PlayerId(1);
        state
            .priority_passing_modes
            .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
        let actions = meaningful_priority_actions();

        assert!(super::auto_pass_recommended(&state, &actions));
        state.phase_stops.insert(PlayerId(0), vec![stop]);
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "the controlled seat's private stop must not affect its controller"
        );
        state.phase_stops.clear();
        state.phase_stops.insert(PlayerId(1), vec![stop]);
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "the authorized controller's stop must suppress the recommendation"
        );
        state.phase_stops.clear();
        state.phase_stops.insert(PlayerId(2), vec![stop]);
        assert!(super::auto_pass_recommended(&state, &actions));
    }

    #[test]
    fn viewer_wrapper_reaches_low_use_window_mode_only_for_authorized_submitter() {
        let mut state = setup_priority();
        state.phase = Phase::End;
        state.turn_decision_controller = Some(PlayerId(1));
        state.priority_player = PlayerId(1);
        state
            .priority_passing_modes
            .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
        let actions = meaningful_priority_actions();

        assert!(super::auto_pass_recommended(&state, &actions));
        assert!(super::auto_pass_recommended_for_viewer(
            &state,
            PlayerId(1),
            &actions
        ));
        assert!(!super::auto_pass_recommended_for_viewer(
            &state,
            PlayerId(0),
            &actions
        ));
        assert!(!super::auto_pass_recommended_for_viewer(
            &state,
            PlayerId(2),
            &actions
        ));
    }

    fn create_land(state: &mut GameState, name: &str, subtypes: &[&str]) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types
            .subtypes
            .extend(subtypes.iter().map(|subtype| (*subtype).to_string()));
        id
    }

    fn bucket_has_tap_land(
        grouped: &HashMap<ObjectId, Vec<GameAction>>,
        object_id: ObjectId,
    ) -> bool {
        grouped.get(&object_id).is_some_and(|actions| {
            actions.iter().any(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == object_id)
            })
        })
    }

    fn add_fixed_mana_ability(
        state: &mut GameState,
        object_id: ObjectId,
        color: ManaColor,
    ) -> usize {
        let obj = state.objects.get_mut(&object_id).unwrap();
        let ability_index = obj.abilities.len();
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![color],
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
        ability_index
    }

    fn add_mana_trigger_source(
        state: &mut GameState,
        name: &str,
        mode: TriggerMode,
        effect: Effect,
    ) -> ObjectId {
        let source = create_object(
            state,
            CardId(9100),
            PlayerId(1),
            name.to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.trigger_definitions.push(
                TriggerDefinition::new(mode)
                    .execute(AbilityDefinition::new(AbilityKind::Database, effect))
                    .valid_card(TargetFilter::Typed(TypedFilter::new(TypeFilter::Land))),
            );
        }
        source
    }

    fn draw_controller_effect() -> Effect {
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        }
    }

    fn add_green_mana_effect() -> Effect {
        Effect::Mana {
            produced: ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Additional,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        }
    }

    fn bucket_has(
        grouped: &HashMap<ObjectId, Vec<GameAction>>,
        object_id: ObjectId,
        action: &GameAction,
    ) -> bool {
        grouped
            .get(&object_id)
            .is_some_and(|actions| actions.contains(action))
    }

    fn empty_effect(source_id: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            Vec::new(),
            source_id,
            PlayerId(0),
        )
    }

    fn set_dummy_pending_cast(state: &mut GameState) {
        let source_id = create_object(
            state,
            CardId(0),
            PlayerId(0),
            "Dummy Spell".to_string(),
            Zone::Hand,
        );
        state.pending_cast = Some(Box::new(PendingCast::new(
            source_id,
            CardId(0),
            empty_effect(source_id),
            ManaCost::generic(1),
        )));
        state.stack.push_back(StackEntry {
            id: source_id,
            source_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(0),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
    }

    #[test]
    fn legal_actions_for_viewer_returns_empty_when_not_acting() {
        // Priority to player 0; any other viewer must receive an empty tuple.
        let state = GameState::new_two_player(42);
        // Baseline: the acting player gets the full result.
        let acting = state
            .waiting_for
            .acting_player()
            .expect("new_two_player opens with a priority state");
        let full = legal_actions_for_viewer(&state, acting);
        let expected = legal_actions_full(&state);
        assert_eq!(full.0.len(), expected.0.len());
        assert_eq!(full.1.len(), expected.1.len());
        assert_eq!(full.2.len(), expected.2.len());

        // Non-acting viewer: empty across all three components.
        let other = PlayerId(acting.0 ^ 1);
        let (actions, costs, grouped) = legal_actions_for_viewer(&state, other);
        assert!(
            actions.is_empty(),
            "non-acting viewer must receive no actions"
        );
        assert!(
            costs.is_empty(),
            "non-acting viewer must receive no spell costs"
        );
        assert!(
            grouped.is_empty(),
            "non-acting viewer must receive no grouped actions"
        );
    }

    /// CR 724.3 + CR 724.5 (issue #2012): under a turn-control effect the
    /// controlled player is still the active/acting seat, but the *controller*
    /// makes their choices. `legal_actions_for_viewer` must authorize the
    /// controller (the authorized submitter), returning the controlled turn's
    /// actions to them — not an empty set, which would freeze the turn.
    #[test]
    fn legal_actions_for_viewer_routes_to_turn_controller() {
        use crate::types::player::PlayerId;

        let mut state = GameState::new_two_player(42);
        let controlled = PlayerId(1);
        let controller = PlayerId(0);

        // CR 724.3: P1 is still the active player while controlled by P0.
        state.active_player = controlled;
        state.turn_decision_controller = Some(controller);
        state.waiting_for = WaitingFor::Priority { player: controlled };
        // The authorized submitter is the controller, not the acting seat.
        state.priority_player = crate::game::turn_control::turn_decision_maker(&state);

        // The acting seat (P1) is NOT the authorized submitter, so it gets none.
        let (controlled_actions, _, _) = legal_actions_for_viewer(&state, controlled);
        assert!(
            controlled_actions.is_empty(),
            "the controlled seat is not the authorized submitter"
        );

        // CR 724.5: the controller receives the controlled turn's full set,
        // matching the unfiltered engine view.
        let (controller_actions, _, _) = legal_actions_for_viewer(&state, controller);
        let full = legal_actions_full(&state);
        assert_eq!(
            controller_actions, full.0,
            "CR 724.5: the controller must receive the controlled player's legal actions"
        );
    }

    /// Issue #537 cross-player AI test (5c): Animate Dead in player B's hand
    /// must surface as a castable action even when the only legal target is
    /// a creature card in player A's graveyard. The cross-player axis stresses
    /// that `find_legal_targets` (zone branch) aggregates graveyards across
    /// every player, not just the caster's.
    ///
    /// Pre-fix, the Enchant filter carried a free-text `Subtype: "creature
    /// card in a graveyard"` that matched no real object, so the CastSpell
    /// action was absent from `legal_actions`. Post-fix, the zone-aware filter
    /// admits the cross-player graveyard creature.
    ///
    /// CR 303.4a + CR 702.5a: the Aura's enchant filter scopes the target set.
    #[test]
    fn legal_actions_offers_animate_dead_with_cross_player_graveyard_target() {
        use crate::types::keywords::Keyword;
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use std::str::FromStr;

        // Player B (PlayerId(1)) has priority on their main phase.
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(1);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };

        // Animate Dead in player B's hand.
        let aura_id = create_object(
            &mut state,
            CardId(601),
            PlayerId(1),
            "Animate Dead".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.keywords
                .push(Keyword::from_str("Enchant:creature card in a graveyard").unwrap());
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            };
        }
        state.players[1].mana_pool.add(ManaUnit {
            color: ManaType::Black,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });

        // Creature card in player A's graveyard (cross-player axis).
        let creature_id = create_object(
            &mut state,
            CardId(602),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&creature_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let actions = legal_actions(&state);
        let cast_present = actions
            .iter()
            .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == aura_id));
        assert!(
            cast_present,
            "legal_actions must surface CastSpell for Animate Dead targeting a cross-player graveyard creature; got {:?}",
            actions
        );
    }

    #[test]
    fn legal_actions_for_viewer_gates_on_non_priority_decision_points() {
        // Regression: the viewer-gating wrapper dispatches purely on
        // `acting_player()`, which covers priority *and* non-priority decision
        // points (combat declarations, target selection, mulligan, etc.). If a
        // future refactor breaks `acting_player()` for one of these variants,
        // the wrapper would silently strip legal actions from the player who
        // actually owes the decision. `DeclareAttackers` is the cheapest such
        // variant to construct and stands in for the broader class.
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(1),
            valid_attacker_ids: Vec::new(),
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: Vec::new(),
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
        // Acting player gets the full result (matches `legal_actions_full`).
        let acting = legal_actions_for_viewer(&state, PlayerId(1));
        let expected = legal_actions_full(&state);
        assert_eq!(acting.0.len(), expected.0.len());
        // Non-acting player gets the empty tuple.
        let (actions, costs, grouped) = legal_actions_for_viewer(&state, PlayerId(0));
        assert!(actions.is_empty());
        assert!(costs.is_empty());
        assert!(grouped.is_empty());
    }

    #[test]
    fn legal_actions_for_viewer_empty_on_game_over() {
        // CR 117.1 — only the acting player may act. `WaitingFor::GameOver` has
        // no acting player, so every viewer (including would-be "active" ones)
        // receives the empty tuple.
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::GameOver { winner: None };
        for pid in [PlayerId(0), PlayerId(1)] {
            let (actions, costs, grouped) = legal_actions_for_viewer(&state, pid);
            assert!(
                actions.is_empty(),
                "GameOver: viewer {pid:?} must receive no actions"
            );
            assert!(
                costs.is_empty(),
                "GameOver: viewer {pid:?} must receive no spell costs"
            );
            assert!(
                grouped.is_empty(),
                "GameOver: viewer {pid:?} must receive no grouped actions"
            );
        }
    }

    #[test]
    fn legal_actions_offer_cancel_cast_during_distribution_with_unpayable_pending_cost() {
        let mut state = setup_priority();
        set_dummy_pending_cast(&mut state);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Target Creature".to_string(),
            Zone::Battlefield,
        );
        state.waiting_for = WaitingFor::DistributeAmong {
            player: PlayerId(0),
            total: 1,
            targets: vec![TargetRef::Object(target)],
            unit: DistributionUnit::Damage,
            scope: crate::types::game_state::DistributionScope::AnnouncedTargets,
        };

        let actions = legal_actions(&state);

        assert!(
            actions.contains(&GameAction::CancelCast),
            "pending distribution must remain cancellable when the distribution candidate is rejected"
        );
    }

    #[test]
    fn legal_actions_by_object_groups_flat_list_correctly() {
        // The grouped map may include mana actions that are intentionally
        // absent from the flat list, but every grouped entry must still equal
        // source_object() of its action, and every flat action with Some(id)
        // must appear under that id.
        let state = GameState::new_two_player(42);
        let (flat, _, grouped) = legal_actions_full(&state);

        // Each grouped vector contains only actions whose source_object matches the key.
        for (id, actions) in &grouped {
            for action in actions {
                assert_eq!(
                    action.source_object(),
                    Some(*id),
                    "action {} grouped under wrong id",
                    action.variant_name()
                );
            }
        }

        // Every action in the flat list with a source_object appears in the grouped map.
        for action in &flat {
            if let Some(id) = action.source_object() {
                let bucket = grouped.get(&id).unwrap_or_else(|| {
                    panic!("action {} missing from grouped map", action.variant_name())
                });
                assert!(
                    bucket.contains(action),
                    "action {} not found in its own bucket",
                    action.variant_name()
                );
            }
        }

        // Lookup for a non-existent object returns None (defensive — callers may
        // request hand-zone or battlefield ids that have no legal actions).
        assert!(!grouped.contains_key(&ObjectId(99_999)));
    }

    /// Build a Festering Thicket-shaped object in the active player's hand: a
    /// `CoreType::Land` carrying a hand-zone `AbilityKind::Activated` cycling
    /// ability (composite `{2}` + self-discard cost, `Effect::Draw`). Mirrors
    /// `synthesize_cycling`. Two untapped mana lands are added so the `{2}`
    /// cost is payable and the cycling ability is a legal action.
    fn setup_land_with_cycling(state: &mut GameState) -> ObjectId {
        // CR 305.2 + CR 602.1: PlayLand and hand-zone activations are only
        // offered during a main phase with an empty stack.
        state.phase = crate::types::phase::Phase::PreCombatMain;
        // Two mana sources so the {2} cycling cost can be paid.
        for _ in 0..2 {
            let mana_land = create_land(state, "Forest", &["Forest"]);
            add_fixed_mana_ability(state, mana_land, ManaColor::Green);
        }
        // The card in hand.
        let card = create_object(
            state,
            CardId(7),
            PlayerId(0),
            "Festering Thicket".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&card).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        let mut cycling = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(2),
                },
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::SourceCard,
                },
            ],
        });
        cycling.activation_zone = Some(Zone::Hand);
        Arc::make_mut(&mut obj.abilities).push(cycling);
        card
    }

    /// #506: with the land drop available, a land carrying cycling offers BOTH
    /// `PlayLand` and the cycling `ActivateAbility`.
    #[test]
    fn legal_actions_offers_playland_and_cycling_for_land_with_cycling() {
        let mut state = setup_priority();
        // CR 305.2: land drop available — no land played this turn.
        state.lands_played_this_turn = 0;
        let card = setup_land_with_cycling(&mut state);
        let card_id = state.objects.get(&card).unwrap().card_id;

        let (_, _, grouped) = legal_actions_full(&state);

        assert!(
            bucket_has(
                &grouped,
                card,
                &GameAction::PlayLand {
                    object_id: card,
                    card_id,
                },
            ),
            "land drop available — PlayLand must be offered"
        );
        assert!(
            bucket_has(
                &grouped,
                card,
                &GameAction::ActivateAbility {
                    source_id: card,
                    ability_index: 0,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto
                },
            ),
            "cycling ActivateAbility must be offered"
        );
    }

    /// #506: with the land drop spent (CR 305.2b), the same land offers ONLY
    /// the cycling `ActivateAbility` — no `PlayLand`. This is the single-action
    /// condition the frontend confirmation fix targets.
    #[test]
    fn legal_actions_offers_only_cycling_when_land_drop_spent() {
        let mut state = setup_priority();
        let card = setup_land_with_cycling(&mut state);
        let card_id = state.objects.get(&card).unwrap().card_id;
        // CR 305.2b: land drop spent. Set the counter to an unambiguously large
        // value so it exceeds any plausible effective limit regardless of
        // additional-land-drop effects.
        state.lands_played_this_turn = 99;

        let (_, _, grouped) = legal_actions_full(&state);

        assert!(
            !bucket_has(
                &grouped,
                card,
                &GameAction::PlayLand {
                    object_id: card,
                    card_id,
                },
            ),
            "CR 305.2b: land drop spent — PlayLand must NOT be offered"
        );
        assert!(
            bucket_has(
                &grouped,
                card,
                &GameAction::ActivateAbility {
                    source_id: card,
                    ability_index: 0,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto
                },
            ),
            "cycling ActivateAbility must still be offered"
        );
    }

    #[test]
    fn legal_actions_offer_runtime_granted_typecycling_from_homing_sliver() {
        let mut state = setup_priority();
        state.phase = crate::types::phase::Phase::PreCombatMain;

        let homing_sliver = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Homing Sliver".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&homing_sliver)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::card()
                            .subtype("Sliver".to_string())
                            .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
                    ))
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Typecycling {
                            cost: ManaCost::NoCost,
                            subtype: "Sliver".to_string(),
                        },
                    }]),
            );

        let hand_sliver = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Striking Sliver".to_string(),
            Zone::Hand,
        );
        let printed_len = {
            let obj = state.objects.get_mut(&hand_sliver).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Sliver".to_string());
            obj.base_card_types = obj.card_types.clone();
            obj.abilities.len()
        };

        assert!(
            crate::game::off_zone_characteristics::off_zone_has_keyword_kind(
                &state,
                hand_sliver,
                KeywordKind::Typecycling,
            ),
            "Homing Sliver static should grant Typecycling to the Sliver card in hand"
        );

        let transient_index = printed_len;
        assert!(
            crate::game::casting::can_activate_ability_now(
                &state,
                PlayerId(0),
                hand_sliver,
                transient_index,
            ),
            "runtime-granted Typecycling should be activatable at the first transient index"
        );

        let (_, _, grouped) = legal_actions_full(&state);
        assert!(
            bucket_has(
                &grouped,
                hand_sliver,
                &GameAction::ActivateAbility {
                    source_id: hand_sliver,
                    ability_index: transient_index,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto
                },
            ),
            "legal actions must expose the runtime-granted Slivercycling activation"
        );

        let _result = apply_as_current(
            &mut state,
            GameAction::ActivateAbility {
                source_id: hand_sliver,
                ability_index: transient_index,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("runtime-granted Typecycling activation should be accepted");

        assert!(
            state.stack.iter().any(|entry| {
                matches!(
                    entry.kind,
                    StackEntryKind::ActivatedAbility { source_id, .. } if source_id == hand_sliver
                )
            }),
            "activating runtime-granted Slivercycling should put the ability on the stack"
        );
        assert_eq!(
            state.objects[&hand_sliver].zone,
            Zone::Graveyard,
            "activating runtime-granted Slivercycling should discard the source as a cost"
        );
    }

    #[test]
    fn legal_actions_by_object_exposes_engine_mana_sources_without_flat_actions() {
        let mut state = setup_priority();
        let fetch = create_land(&mut state, "Polluted Delta", &[]);
        let forest = create_land(&mut state, "Forest", &["Forest"]);
        let dual = create_land(&mut state, "Underground Sea", &[]);
        let blue_idx = add_fixed_mana_ability(&mut state, dual, ManaColor::Blue);
        let black_idx = add_fixed_mana_ability(&mut state, dual, ManaColor::Black);

        let (flat, _, grouped) = legal_actions_full(&state);

        assert!(
            !bucket_has_tap_land(&grouped, fetch),
            "fetch land with no mana-producing subtype or explicit mana ability must not be tappable"
        );
        assert!(
            bucket_has_tap_land(&grouped, forest),
            "subtype-only basic land fallback must remain tappable"
        );
        assert!(grouped.get(&dual).is_some_and(|actions| actions.iter().any(
            |action| matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == dual
                    && selection.ability_index == Some(blue_idx))
        )));
        assert!(grouped.get(&dual).is_some_and(|actions| actions.iter().any(
            |action| matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == dual
                    && selection.ability_index == Some(black_idx))
        )));
        assert!(
            !flat
                .iter()
                .any(|action| matches!(action, GameAction::TapLandForMana { selection, .. } if selection.source.object_id == forest)),
            "flat legal actions stay free of land mana actions"
        );
        assert!(
            !flat
                .iter()
                .any(|action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == dual)),
            "flat legal actions stay free of explicit mana abilities"
        );
    }

    #[test]
    fn mana_payment_shortcut_preserves_battlefield_order_and_omits_ambiguous_sources() {
        let mut state = setup_priority();
        let forest = create_land(&mut state, "Forest", &["Forest"]);
        let dual = create_land(&mut state, "Underground Sea", &[]);
        add_fixed_mana_ability(&mut state, dual, ManaColor::Blue);
        add_fixed_mana_ability(&mut state, dual, ManaColor::Black);
        let mountain = create_land(&mut state, "Mountain", &["Mountain"]);
        set_dummy_pending_cast(&mut state);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        let (_, _, grouped) = legal_actions_full(&state);
        let shortcut = super::mana_payment_shortcut_actions(&state, &grouped);
        let sources: Vec<_> = shortcut
            .iter()
            .map(|action| match action {
                GameAction::TapLandForMana { selection, .. } => selection.source.object_id,
                other => panic!("unexpected shortcut action: {other:?}"),
            })
            .collect();

        assert_eq!(sources, vec![forest, mountain]);
    }

    #[test]
    fn legal_actions_by_object_exposes_nonland_mana_abilities_without_flat_actions() {
        let mut state = setup_priority();
        let rock = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mana Rock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&rock)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        let ability_index = add_fixed_mana_ability(&mut state, rock, ManaColor::Green);

        let (flat, _, grouped) = legal_actions_full(&state);

        assert!(bucket_has(
            &grouped,
            rock,
            &GameAction::ActivateAbility {
                source_id: rock,
                ability_index,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto
            },
        ));
        assert!(!flat.iter().any(
            |action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == rock)
        ));
    }

    #[test]
    fn legal_actions_by_object_dedups_mana_ability_during_payment() {
        // Regression: during WaitingFor::ManaPayment the flat candidate list
        // (from `mana_payment_actions`) carries the non-land mana ability so the
        // AI/server can pay, and the `activatable_object_mana_actions` extension
        // re-derives it. `is_mana_ability()` only strips land taps, so without a
        // per-object dedup the grouped map (the frontend ability picker) listed
        // the same ActivateAbility twice — surfacing as Birds of Paradise's "Add
        // one mana of any color" appearing twice in the convoke picker.
        let mut state = setup_priority();
        let rock = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mana Rock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&rock)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        let ability_index = add_fixed_mana_ability(&mut state, rock, ManaColor::Green);
        set_dummy_pending_cast(&mut state);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        let (_, _, grouped) = legal_actions_full(&state);

        let mana_action = GameAction::ActivateAbility {
            source_id: rock,
            ability_index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let count = grouped
            .get(&rock)
            .map(|bucket| bucket.iter().filter(|a| **a == mana_action).count())
            .unwrap_or(0);
        assert_eq!(
            count, 1,
            "the per-object map must offer the mana ability exactly once during ManaPayment, got {count}"
        );
    }

    #[test]
    fn legal_actions_by_object_exposes_filter_land_with_payable_mana_sub_cost() {
        let mut state = setup_priority();
        create_land(&mut state, "Forest", &["Forest"]);
        let skycloud = create_land(&mut state, "Skycloud Expanse", &[]);
        Arc::make_mut(&mut state.objects.get_mut(&skycloud).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::White, ManaColor::Blue],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::generic(1),
                    },
                    AbilityCost::Tap,
                ],
            }),
        );

        let (_, _, grouped) = legal_actions_full(&state);

        assert!(
            grouped.get(&skycloud).is_some_and(|actions| actions.iter().any(
                |action| matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == skycloud
                        && selection.ability_index == Some(0))
            )),
            "Skycloud Expanse should be manually activatable when another mana source can pay its {{1}} cost",
        );
    }

    #[test]
    fn legal_actions_by_object_exposes_no_tap_sacrifice_mana_abilities() {
        let mut state = setup_priority();
        let altar = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Phyrexian Altar".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&altar).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = true;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            color_options: vec![
                                ManaColor::White,
                                ManaColor::Blue,
                                ManaColor::Black,
                                ManaColor::Red,
                                ManaColor::Green,
                            ],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                    1,
                ))),
            );
        }

        let creature = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let (flat, _, grouped) = legal_actions_full(&state);

        assert!(bucket_has(
            &grouped,
            altar,
            &GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto
            },
        ));
        assert!(!flat.iter().any(
            |action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == altar)
        ));
    }

    #[test]
    fn legal_actions_by_object_exposes_mana_actions_during_payment_states() {
        for (waiting_for, needs_pending_cast) in [
            (
                WaitingFor::Priority {
                    player: PlayerId(0),
                },
                false,
            ),
            (
                WaitingFor::ManaPayment {
                    player: PlayerId(0),
                    convoke_mode: None,
                },
                true,
            ),
            (
                WaitingFor::UnlessPayment {
                    player: PlayerId(0),
                    cost: AbilityCost::Mana {
                        cost: ManaCost::generic(1),
                    },
                    pending_effect: Box::new(empty_effect(ObjectId(0)).into()),
                    trigger_event: None,
                    effect_description: None,
                    remaining: Vec::new(),
                    affected_object: None,
                    repeat: None,
                },
                false,
            ),
        ] {
            let mut state = setup_priority();
            if needs_pending_cast {
                set_dummy_pending_cast(&mut state);
            }
            state.waiting_for = waiting_for;
            let forest = create_land(&mut state, "Forest", &["Forest"]);

            let (_, _, grouped) = legal_actions_full(&state);

            assert!(
                bucket_has_tap_land(&grouped, forest),
                "mana actions must be exposed during {:?}",
                state.waiting_for
            );
        }
    }

    /// CR 605.3a + CR 608.2d: an optional-effect offer exposes the board's
    /// mana actions only when its "may" pays mana. `optional_effect_pays_mana`
    /// is the single predicate; the dispatch arms refuse the same actions.
    /// The two offer shapes are reached through real cards and the production
    /// prompt path — Mentor of the Meek's "you may pay {1}" exposes an
    /// untapped Plains' tap at its offer, Wicked Guardian's manaless may
    /// offers none — so removing the predicate or the gated arm fails here.
    #[test]
    fn legal_actions_by_object_expose_mana_actions_only_at_a_paying_optional_offer() {
        use crate::game::scenario_db::GameScenarioDbExt;

        // Without a parked offer the predicate fails closed.
        let mut state = setup_priority();
        let forest = create_land(&mut state, "Forest", &["Forest"]);
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            decision_subject_id: None,
            source_id: ObjectId(9_001),
            source_display_name: Default::default(),
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        let (_, _, grouped) = legal_actions_full(&state);
        assert!(
            !bucket_has_tap_land(&grouped, forest),
            "no parked offer, no mana actions"
        );

        // A real paying offer: Mentor of the Meek's "you may pay {1}" opens
        // when the cast Grizzly Bears enters. The cast pays {1}{G} from four
        // Plains and a Forest, so an untapped Plains remains to be offered.
        let db = crate::test_support::shared_card_db();
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.add_real_card(
            crate::game::scenario::P0,
            "Mentor of the Meek",
            Zone::Battlefield,
            db,
        );
        let mut plains = Vec::new();
        for _ in 0..4 {
            plains.push(scenario.add_basic_land(crate::game::scenario::P0, ManaColor::White));
        }
        scenario.add_basic_land(crate::game::scenario::P0, ManaColor::Green);
        let bears =
            scenario.add_real_card(crate::game::scenario::P0, "Grizzly Bears", Zone::Hand, db);
        let mut runner = scenario.build();
        crate::game::printed_cards::rehydrate_game_from_card_db(runner.state_mut(), db);

        let card_id = runner.state().objects[&bears].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: bears,
                card_id,
                targets: vec![],
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .expect("the cast is offered");
        pass_until_optional_offer(&mut runner, "Mentor of the Meek");
        let (_, _, grouped) = legal_actions_full(runner.state());
        plains
            .iter()
            .copied()
            .find(|&plains_id| {
                !runner.state().objects[&plains_id].tapped
                    && bucket_has_tap_land(&grouped, plains_id)
            })
            .expect("a mana-paying may exposes an untapped Plains' mana actions");

        // A real manaless may: Wicked Guardian's "you may have it deal 2
        // damage …" opens with its {3}{B} paid by four of five Swamps, so the
        // fifth Swamp is untapped and offered nowhere.
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.add_vanilla(crate::game::scenario::P0, 2, 2);
        let mut swamps = Vec::new();
        for _ in 0..5 {
            swamps.push(scenario.add_basic_land(crate::game::scenario::P0, ManaColor::Black));
        }
        let guardian =
            scenario.add_real_card(crate::game::scenario::P0, "Wicked Guardian", Zone::Hand, db);
        let mut runner = scenario.build();
        crate::game::printed_cards::rehydrate_game_from_card_db(runner.state_mut(), db);

        let card_id = runner.state().objects[&guardian].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: guardian,
                card_id,
                targets: vec![],
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .expect("the cast is offered");
        pass_until_optional_offer(&mut runner, "Wicked Guardian");
        let (_, _, grouped) = legal_actions_full(runner.state());
        let held_swamp = swamps
            .iter()
            .copied()
            .find(|&swamp_id| !runner.state().objects[&swamp_id].tapped)
            .expect("the cast leaves the fifth Swamp untapped");
        assert!(
            !bucket_has_tap_land(&grouped, held_swamp),
            "a manaless may offers no mana actions"
        );
    }

    /// Passes priority until an `OptionalEffectChoice` settles, failing if the
    /// game never opens one.
    fn pass_until_optional_offer(runner: &mut crate::game::scenario::GameRunner, card: &str) {
        for _ in 0..12 {
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("priority pass is accepted");
                }
                WaitingFor::OptionalEffectChoice { .. } => return,
                other => panic!("{card}'s offer never opened, got {other:?}"),
            }
        }
        panic!("priority passing never settled on {card}'s offer");
    }

    #[test]
    fn legal_actions_filter_out_reducer_illegal_priority_candidates() {
        let mut state = GameState::new_two_player(42);
        state.priority_player = PlayerId(1);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // CR 724.5: the builder issues no pass the reducer's submitter guard refuses.
        let raw_candidates = candidate_actions(&state);
        assert!(!raw_candidates
            .iter()
            .any(|candidate| { matches!(candidate.action, GameAction::PassPriority) }));

        let validated_candidates = validated_candidate_actions(&state);
        assert!(validated_candidates.is_empty());
        assert!(legal_actions(&state).is_empty());
    }

    #[test]
    fn legal_actions_preserve_reducer_legal_priority_candidates() {
        let state = GameState::new_two_player(42);

        let validated_candidates = validated_candidate_actions(&state);
        assert!(validated_candidates
            .iter()
            .any(|candidate| { matches!(candidate.action, GameAction::PassPriority) }));

        let actions = legal_actions(&state);
        assert!(actions
            .iter()
            .any(|action| matches!(action, GameAction::PassPriority)));
    }

    #[test]
    fn cheap_reject_candidate_rejects_out_of_range_replacement_choice() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 2,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };

        assert!(cheap_reject_candidate(
            &state,
            &GameAction::ChooseReplacement { index: 2 }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::ChooseReplacement { index: 1 }
        ));
    }

    #[test]
    fn cheap_reject_candidate_preserves_ambiguous_priority_pass() {
        let state = GameState::new_two_player(42);
        assert!(!cheap_reject_candidate(&state, &GameAction::PassPriority));
    }

    #[test]
    fn cheap_reject_candidate_zone_choice_count_boundaries() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        // CR 608.2d: Choices must obey both the written count and offered object set.
        for up_to in [true, false] {
            for count in [0, 2] {
                for cards in [choices.clone(), vec![]] {
                    state.waiting_for = WaitingFor::ChooseFromZoneChoice {
                        prior_choices: Default::default(),
                        player: PlayerId(0),
                        cards,
                        count,
                        up_to,
                        constraint: None,
                        source_id: ObjectId(100),
                        reciprocal_role: None,
                    };
                    for chosen in [
                        vec![],
                        vec![choices[0]],
                        vec![choices[0], choices[1]],
                        choices.clone(),
                        vec![choices[0], choices[0]],
                        vec![choices[0], ObjectId(99)],
                    ] {
                        let valid_count = if up_to {
                            chosen.len() <= count
                        } else {
                            chosen.len() == count
                        };
                        let offered = matches!(&state.waiting_for, WaitingFor::ChooseFromZoneChoice { cards, .. }
                            if chosen.iter().all(|id| cards.contains(id)));
                        let distinct = chosen
                            .iter()
                            .enumerate()
                            .all(|(i, id)| !chosen[..i].contains(id));
                        assert_eq!(
                            cheap_reject_candidate(
                                &state,
                                &GameAction::SelectCards {
                                    cards: chosen.clone()
                                }
                            ),
                            !(valid_count && offered && distinct),
                            "up_to={up_to}, count={count}, chosen={chosen:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cheap_reject_candidate_preserves_exact_discard_counts() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        let conniver = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Conniver".to_string(),
            Zone::Battlefield,
        );
        let subject = state
            .capture_connive_subject(conniver)
            .expect("fixture conniver exists");
        // CR 608.2d: Exact discard instructions require exactly the offered count.
        for prompt in [
            WaitingFor::ConniveDiscard {
                player: PlayerId(0),
                conniver: subject,
                source_id: conniver,
                cards: choices.clone(),
                count: 2,
            },
            WaitingFor::DiscardToHandSize {
                player: PlayerId(0),
                cards: choices.clone(),
                count: 2,
            },
        ] {
            state.waiting_for = prompt;
            assert!(!cheap_reject_candidate(
                &state,
                &GameAction::SelectCards {
                    cards: vec![choices[0], choices[1]]
                }
            ));
            for chosen in [
                vec![],
                vec![choices[0]],
                choices.clone(),
                vec![choices[0], choices[0]],
                vec![choices[0], ObjectId(99)],
            ] {
                assert!(cheap_reject_candidate(
                    &state,
                    &GameAction::SelectCards { cards: chosen }
                ));
            }
        }
    }

    /// An up-to `DiscardChoice` over two cards with floor `min_count`.
    fn up_to_discard_prompt(min_count: usize, cards: Vec<ObjectId>) -> WaitingFor {
        WaitingFor::DiscardChoice {
            player: PlayerId(0),
            count: 2,
            cards,
            source_id: ObjectId(100),
            effect_kind: EffectKind::Discard,
            up_to: true,
            min_count,
            unless_filter: None,
            discard_frame: None,
            occurrence_owner: None,
            noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
        }
    }

    /// A floored "discard one or more" prompt (a minimum set by the card's own
    /// text) offers the AI only selections of at least `min_count` cards and
    /// the cheap validity check rejects the empty answer; the floor-0 control
    /// ("any number", CR 107.1c) keeps the empty selection.
    #[test]
    fn floored_discard_choice_candidates_and_validity_honor_min_count() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(&mut state, CardId(1), PlayerId(0), "A".into(), Zone::Hand);
        let b = create_object(&mut state, CardId(2), PlayerId(0), "B".into(), Zone::Hand);
        let selections = |state: &GameState| -> Vec<Vec<ObjectId>> {
            candidate_actions(state)
                .into_iter()
                .filter_map(|candidate| match candidate.action {
                    GameAction::SelectCards { cards } => Some(cards),
                    _ => None,
                })
                .collect()
        };

        state.waiting_for = up_to_discard_prompt(1, vec![a, b]);
        let floored = selections(&state);
        assert!(!floored.is_empty(), "the floored prompt has candidates");
        assert!(
            floored.iter().all(|cards| !cards.is_empty()),
            "no empty selection below the floor: {floored:?}"
        );
        assert!(floored.iter().any(|cards| cards.len() == 2));
        let empty = GameAction::SelectCards { cards: vec![] };
        assert!(cheap_reject_candidate(&state, &empty));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards { cards: vec![a] }
        ));

        state.waiting_for = up_to_discard_prompt(0, vec![a, b]);
        assert!(selections(&state).iter().any(|cards| cards.is_empty()));
        assert!(!cheap_reject_candidate(&state, &empty));
    }

    #[test]
    fn search_guards_share_distinct_subset_and_count_boundaries() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        for (up_to, allows_partial_find) in [(false, false), (true, false), (false, true)] {
            state.waiting_for = WaitingFor::SearchChoice {
                player: PlayerId(0),
                library_owner: None,
                cards: choices.clone(),
                count: 2,
                reveal: false,
                up_to,
                allows_partial_find,
                constraint: SearchSelectionConstraint::None,
                ordering_hint: Default::default(),
                split: None,
            };
            // CR 701.23b + CR 701.23d: quality/up-to permits short finds; quantity does not.
            for (chosen, valid) in [
                (vec![choices[1], choices[0]], true),
                (vec![choices[0], choices[0]], false),
                (vec![choices[0], ObjectId(99)], false),
                (choices.clone(), false),
                (vec![], up_to || allows_partial_find),
                (vec![choices[0]], up_to || allows_partial_find),
            ] {
                let action = GameAction::SelectCards { cards: chosen };
                assert_eq!(
                    super::structurally_valid_search_selection(&state, &action),
                    valid
                );
                assert_eq!(cheap_reject_candidate(&state, &action), !valid);
            }
        }
    }

    #[test]
    fn cheap_reject_candidate_accepts_up_to_search_counts() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: choices.clone(),
            count: 2,
            reveal: false,
            up_to: true,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards { cards: vec![] }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0]]
            }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0], choices[1]]
            }
        ));
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: choices.clone()
            }
        ));
    }

    #[test]
    fn cheap_reject_candidate_preserves_exact_search_count() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2)];
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: choices.clone(),
            count: 2,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0]]
            }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards { cards: choices }
        ));
    }

    /// CR 107.3a: X=0 through X=count are all legal announcements for an
    /// X-sentinel tap-creatures cost, so the AI's cheap rejection filter must
    /// admit every count in `[min_count, count]`. Without the Fixed/VariableX
    /// range arm this falls through to the generic exact-`count` PayCost arm,
    /// which rejects every non-maximal X — the AI can never even consider
    /// announcing a smaller X.
    #[test]
    fn cheap_reject_candidate_honors_variable_x_tap_creatures_range() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::VariableX,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            choices: choices.clone(),
            count: 2,
            min_count: 0,
            resume: CostResume::Resolution,
        };

        // X = 0, 1, 2 are all inside the advertised [0, 2] window.
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards { cards: vec![] }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0]]
            }
        ));
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0], choices[1]]
            }
        ));
        // A third id exceeds the ceiling even though every id is eligible.
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: choices.clone()
            }
        ));
        // The shared `selection_mismatch` dedup still rejects a repeated id.
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0], choices[0]]
            }
        ));
    }

    /// Non-regression pin: a FIXED tap-creatures requirement has
    /// `min_count == count`, so routing it through the new range arm must stay
    /// behaviorally identical to the old exact-`count` fallback.
    #[test]
    fn cheap_reject_candidate_preserves_exact_fixed_tap_creatures_count() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::Fixed,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            choices: choices.clone(),
            count: 2,
            min_count: 2,
            resume: CostResume::Resolution,
        };

        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0], choices[1]]
            }
        ));
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0]]
            }
        ));
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: choices.clone()
            }
        ));
    }

    #[test]
    fn cheap_reject_candidate_permits_partial_constrained_search() {
        // CR 701.23b: a stated-quality (MatchEachFilter) search may legally find
        // fewer cards than requested — including none. The validated legal-action
        // path must NOT cheap-reject a short/empty pick, or the AI freezes.
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2)];
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: choices.clone(),
            count: 2,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::MatchEachFilter {
                filters: vec![TargetFilter::Any, TargetFilter::Any],
            },
            ordering_hint: Default::default(),
            split: None,
        };

        // Empty (full fail-to-find) is legal and must survive cheap-reject.
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards { cards: vec![] }
        ));
        // Partial pick (one of two) is legal and must survive cheap-reject.
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0]]
            }
        ));
        // The full pick is still legal.
        assert!(!cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: choices.clone()
            }
        ));
        // Over the requested count remains rejected.
        assert!(cheap_reject_candidate(
            &state,
            &GameAction::SelectCards {
                cards: vec![choices[0], choices[1], ObjectId(3)]
            }
        ));
    }

    #[test]
    fn auto_pass_does_not_skip_non_mana_land_ability() {
        // Shifting Woodland pattern: a land with both a mana ability and a
        // non-mana activated ability (delirium BecomeCopy). Auto-pass must NOT
        // fire when the non-mana ability is a legal action.
        use crate::game::zones::create_object;
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaProduction, TargetFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaColor;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Land With Non-Mana Ability".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            // Mana ability (index 0)
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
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
            // Non-mana ability (index 1)
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::BecomeCopy {
                    recipient: crate::types::ability::CopyRecipient::Source,
                    target: TargetFilter::Any,
                    duration: Some(crate::types::ability::Duration::UntilEndOfTurn),
                    mana_value_limit: None,
                    additional_modifications: Vec::new(),
                },
            ));
        }

        // Actions include PassPriority + the non-mana ActivateAbility
        let actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: land,
                ability_index: 1,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "Auto-pass must not fire when a non-mana land ability is available"
        );
        assert!(
            super::has_meaningful_priority_action(&state, &actions),
            "Extracted helper must classify non-mana abilities as meaningful"
        );

        // But if only the mana ability is available, auto-pass should fire
        let mana_only = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];
        assert!(
            super::auto_pass_recommended(&state, &mana_only),
            "Auto-pass should fire when only mana abilities are available"
        );
        assert!(
            !super::has_meaningful_priority_action(&state, &mana_only),
            "Extracted helper must ignore standalone mana abilities"
        );

        use crate::game::game_object::ObjectIncarnationRefExt;
        use crate::types::ability::KeywordAction;
        use crate::types::identifiers::ObjectIncarnationRef;
        state.stack.push_back(StackEntry {
            id: ObjectId(100),
            source_id: land,
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::Crew {
                    source: ObjectIncarnationRef::from_object(&state.objects[&land]),
                    paid_creature_ids: Vec::new(),
                },
            },
        });
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "Existing frontend recommendation keeps the own-stack shortcut"
        );
        assert!(
            super::has_meaningful_priority_action(&state, &actions),
            "The reusable helper must not apply the own-stack shortcut"
        );
    }

    // Issue #544 (narrowed): Krark-Clan Ironworks ("Sacrifice an artifact: Add
    // {C}{C}") is a mana ability whose cost sacrifices a permanent. It remains a
    // meaningful priority decision for the CR 733.5 loop firewall (the classifier
    // `has_meaningful_priority_action` still returns true — the sacrifice is a
    // board change). But with a BARE board (no castable spell, no mana-costed
    // activated ability, no leaves-battlefield trigger) the sacrifice enables no
    // concrete follow-up, so the frontend auto-pass recommendation now fires.
    // Classifier and recommendation deliberately DISAGREE for this bare case.
    #[test]
    fn auto_pass_fires_for_bare_sac_for_mana_own_turn() {
        use crate::game::zones::create_object;
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaContribution, ManaProduction,
            QuantityExpr, TargetFilter, TypeFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaColor;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let kci = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Krark-Clan Ironworks".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&kci).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            // KCI's real parsed cost: a BARE Sacrifice with a Typed(Artifact)
            // target (not Composite, not SelfRef). Drive the real classifier.
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            color_options: vec![ManaColor::Red],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                    1,
                ))),
            );
        }

        let actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: kci,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];
        // Classifier reach-guard: the sac-for-mana is still a meaningful
        // priority decision for the loop firewall (CR 605.3a + 603.6) — this
        // assertion is UNCHANGED and proves the classifier and the auto-pass
        // recommendation deliberately disagree for the bare case below.
        assert!(
            super::has_meaningful_priority_action(&state, &actions),
            "A sacrifice-for-mana ability is a meaningful priority decision (CR 605.3a + 603.6)"
        );

        // Production path: flat `legal_actions` omits mana abilities, so the
        // auto-pass gate must consult `activatable_object_mana_actions` instead
        // of relying on the caller to inject the activation.
        let (flat, _, grouped) = legal_actions_full(&state);
        assert!(
            !flat.iter().any(|a| matches!(
                a,
                GameAction::ActivateAbility { source_id, .. } if *source_id == kci
            )),
            "precondition: KCI activation is grouped-only during priority"
        );
        assert!(
            bucket_has(
                &grouped,
                kci,
                &GameAction::ActivateAbility {
                    source_id: kci,
                    ability_index: 0,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto
                },
            ),
            "KCI activation must appear in legal_actions_by_object"
        );
        // NARROWED (this task): with a bare board the grouped sac-for-mana
        // enables no downstream follow-up, so auto-pass now FIRES even though the
        // classifier above still counts it as meaningful. This is the flipped
        // assertion — it fails if the narrowing is reverted.
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "Bare sac-for-mana with no downstream castable spell / mana-costed \
             ability / leaves-battlefield trigger → auto-pass fires"
        );
    }

    /// Issue #4388 (narrowed): a lone mana source (Gaea's Cradle / Itlimoc /
    /// basic land) with nothing castable to spend the mana on is NOT a
    /// meaningful priority window — auto-pass fires even on an opponent's turn
    /// (CR 117.1d covers *permission* to activate, not an obligation to stop).
    #[test]
    fn auto_pass_releases_priority_for_lone_mana_on_opponents_turn() {
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        let state = runner.state();

        // Reach-guard FIRST: prove the Forest's mana ability is genuinely
        // activatable on the opponent's turn, so this test exercises the
        // lone-mana branch rather than passing vacuously.
        assert!(
            !super::activatable_object_mana_actions(state).is_empty(),
            "precondition: Forest mana is activatable"
        );
        assert!(
            super::auto_pass_recommended(state, &super::flat_priority_actions(state)),
            "lone mana source with empty hand on opponent's turn → auto-pass"
        );
    }

    /// Issue #4388: on an opponent's turn, a feasibly castable instant paired
    /// with the mana to cast it is a meaningful priority window — hold (CR
    /// 117.1d + CR 601.2g: mana abilities feed the pending mana payment).
    #[test]
    fn auto_pass_holds_priority_for_castable_spell_on_opponents_turn() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::ManaCostShard;

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Bolt", true, "Draw a card.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            });

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }

        // Positive reach-guard: prove the {G} instant is feasibly castable so
        // the HOLD assertion below cannot pass vacuously.
        assert!(
            super::has_feasibly_castable_spell(runner.state(), P0, None),
            "precondition: the {{G}} instant is feasibly castable"
        );
        assert!(
            !super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "castable instant + mana on opponent's turn → hold"
        );

        // Own-turn control arm: HOLD via the own-turn castability rung (the
        // rung below the upkeep/draw fast path), proving the two castability
        // rungs are gated symmetrically on `on_own_turn` (team-turn membership).
        runner.state_mut().active_player = P0;
        assert!(
            !super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "castable instant on your own turn → hold via own-turn castability rung"
        );
    }

    /// Issue #4387: The Unbeatable Squirrel Girl's controller-owned,
    /// mana-costed non-mana activated ability is a meaningful opponent-turn
    /// priority action. The production action surfaces must expose it, auto-pass
    /// must hold from that exposed action, and the submitted activation must
    /// resolve through the public pipeline.
    #[test]
    fn squirrel_girl_activation_submits_and_resolves_on_opponents_turn() {
        use crate::game::scenario::{GameScenario, P0, P1};

        const SQUIRREL_GIRL_ORACLE: &str = "Do You Like Squirrels? — Whenever The Unbeatable Squirrel Girl enters or attacks, create a 1/1 green Squirrel creature token.\nI LOVE Squirrels! — {1}{G}{G}{G}: Create X 1/1 green Squirrel creature tokens, where X is the number of Squirrels you control.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ],
        );
        let source = scenario
            .add_creature(P0, "The Unbeatable Squirrel Girl", 4, 4)
            .as_legendary()
            .with_subtypes(vec!["Squirrel", "Human", "Hero"])
            .from_oracle_text(SQUIRREL_GIRL_ORACLE)
            .id();

        let mut runner = scenario.build();
        let ability_index = runner.state().objects[&source]
            .abilities
            .iter()
            .position(|ability| ability.kind == AbilityKind::Activated)
            .expect("Squirrel Girl must parse its activated ability");
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }

        let action = GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let flat = super::flat_priority_actions(runner.state());
        assert!(
            flat.contains(&action),
            "controller-owned Squirrel Girl activation must appear in the flat action list"
        );
        assert!(
            bucket_has(&legal_actions_full(runner.state()).2, source, &action),
            "controller-owned Squirrel Girl activation must appear in legal_actions_by_object"
        );
        assert!(
            !super::auto_pass_recommended(runner.state(), &flat),
            "mana-costed non-mana activation on opponent's turn -> hold"
        );

        let before = runner
            .state()
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Battlefield
                    && object.controller == P0
                    && object.is_token
                    && object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Squirrel")
            })
            .count();
        let outcome = runner.activate(source, ability_index).resolve();
        let after = outcome
            .state()
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Battlefield
                    && object.controller == P0
                    && object.is_token
                    && object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Squirrel")
            })
            .count();
        assert_eq!(
            after,
            before + 1,
            "submitted opponent-turn activation must resolve and create one Squirrel token"
        );
    }

    #[test]
    fn auto_pass_holds_when_tapping_land_for_mana_would_queue_non_mana_trigger() {
        let mut state = setup_opponent_priority(Phase::PreCombatMain);
        let land = create_land(&mut state, "Forest", &[]);
        add_fixed_mana_ability(&mut state, land, ManaColor::Green);
        add_mana_trigger_source(
            &mut state,
            "Manabarbs-like Trigger",
            TriggerMode::TapsForMana,
            draw_controller_effect(),
        );

        let flat = super::flat_priority_actions(&state);
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "a non-mana TapsForMana trigger makes tapping the land a meaningful priority action"
        );
    }

    #[test]
    fn auto_pass_passes_when_a_land_tap_sets_off_a_mixed_triggered_mana_ability() {
        use crate::game::scenario::{GameScenario, P0, P1};
        const OVERABUNDANCE: &str = "Whenever a player taps a land for mana, that player adds one mana of any type that land produced, and this enchantment deals 1 damage to the player.";
        const MANABARBS: &str =
            "Whenever a player taps a land for mana, this enchantment deals 1 damage to that player.";
        for (name, oracle, expected) in [
            ("Overabundance", OVERABUNDANCE, true),
            ("Manabarbs", MANABARBS, false),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_enchantment_from_oracle(P0, name, oracle);
            scenario.add_basic_land(P1, ManaColor::Red);
            let mut runner = scenario.build();
            runner.act(GameAction::PassPriority).unwrap();
            let state = runner.state();
            // CR 605.1b + CR 605.4a: Overabundance's tap trigger is a triggered
            // mana ability that resolves without the stack, so tapping creates
            // no priority window to hold for; CR 605.5a: Manabarbs's cannot add
            // mana and uses the stack.
            assert_eq!(
                super::auto_pass_recommended(state, &super::flat_priority_actions(state)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn auto_pass_skips_pure_triggered_mana_bonus_when_no_mana_is_spendable() {
        let mut state = setup_opponent_priority(Phase::PreCombatMain);
        let land = create_land(&mut state, "Forest", &[]);
        add_fixed_mana_ability(&mut state, land, ManaColor::Green);
        add_mana_trigger_source(
            &mut state,
            "Wild Growth-like Trigger",
            TriggerMode::TapsForMana,
            add_green_mana_effect(),
        );

        let flat = super::flat_priority_actions(&state);
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "pure triggered mana should not stop auto-pass when the mana is unusable"
        );
    }

    #[test]
    fn auto_pass_classifies_mana_added_triggers_by_triggered_mana_rules() {
        let mut mana_only = setup_opponent_priority(Phase::PreCombatMain);
        let land = create_land(&mut mana_only, "Forest", &[]);
        add_fixed_mana_ability(&mut mana_only, land, ManaColor::Green);
        add_mana_trigger_source(
            &mut mana_only,
            "Mana Echo",
            TriggerMode::ManaAdded,
            add_green_mana_effect(),
        );
        let flat = super::flat_priority_actions(&mana_only);
        assert!(
            super::auto_pass_recommended(&mana_only, &flat),
            "all-mana ManaAdded triggers are triggered mana abilities and should not stop auto-pass"
        );

        let mut non_mana = setup_opponent_priority(Phase::PreCombatMain);
        let land = create_land(&mut non_mana, "Forest", &[]);
        add_fixed_mana_ability(&mut non_mana, land, ManaColor::Green);
        add_mana_trigger_source(
            &mut non_mana,
            "Mana Draw Trigger",
            TriggerMode::ManaAdded,
            draw_controller_effect(),
        );
        let flat = super::flat_priority_actions(&non_mana);
        assert!(
            !super::auto_pass_recommended(&non_mana, &flat),
            "non-mana ManaAdded triggers should stop auto-pass"
        );
    }

    /// Issue #4388 / #544 (narrowed): on an opponent's turn a BARE sac-for-mana
    /// ability (Krark-Clan Ironworks) with an empty hand and no downstream
    /// follow-up enables nothing — the frontend auto-pass recommendation fires.
    /// The classifier `has_meaningful_priority_action` still returns true (the
    /// loop firewall must keep counting the sacrifice as a board change, CR
    /// 605.3a + 603.6), so the two deliberately disagree for this bare case.
    #[test]
    fn auto_pass_fires_for_bare_sac_for_mana_opponents_turn() {
        use crate::game::zones::create_object;
        use crate::types::ability::TypeFilter;

        let mut state = GameState::new_two_player(42);
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let kci = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Krark-Clan Ironworks".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&kci).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            // Same BARE Sacrifice + Typed(Artifact) cost as the #544 test —
            // drives the real meaningful-priority classifier.
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            color_options: vec![ManaColor::Red],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                    1,
                ))),
            );
        }

        // Production path: the flat `legal_actions` list omits sac-for-mana
        // abilities (they live in `legal_actions_by_object` only, #544), so both
        // the meaningful-priority classifier and the auto-pass gate must reach
        // the KCI activation through the internal `activatable_object_mana_actions`
        // scan — not through a caller-injected activation in the passed vec.
        let (flat, _, grouped) = legal_actions_full(&state);
        assert!(
            !flat.iter().any(|a| matches!(
                a,
                GameAction::ActivateAbility { source_id, .. } if *source_id == kci
            )),
            "precondition: KCI activation is grouped-only during priority, so the \
             hold must flow through the internal sac-for-mana scan"
        );
        assert!(
            bucket_has(
                &grouped,
                kci,
                &GameAction::ActivateAbility {
                    source_id: kci,
                    ability_index: 0,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto
                },
            ),
            "KCI activation must appear in legal_actions_by_object"
        );
        // Reach-guard (UNCHANGED): even with the sac-for-mana omitted from the
        // flat list, the classifier still returns true via its internal-scan
        // branch, so this test truly reaches the auto-pass sac rung and does not
        // pass vacuously (CR 605.3a + 603.6).
        assert!(
            super::has_meaningful_priority_action(&state, &flat),
            "precondition: sac-for-mana is a meaningful priority decision reached via the internal scan"
        );
        // NARROWED (this task): bare sac-for-mana on the opponent's turn with an
        // empty hand and no downstream follow-up → auto-pass FIRES. Flipped
        // assertion — fails if the narrowing is reverted.
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "bare sac-for-mana on opponent's turn with no downstream follow-up → auto-pass fires; \
             classifier stays meaningful for the loop firewall, so the two deliberately disagree"
        );
    }

    /// Sacrifice-for-mana source (KCI-proven cost shape): an artifact whose only
    /// ability is a mana ability whose cost sacrifices an artifact — self-
    /// satisfiable, so a lone source classifies as `ManaSourcePenalty::Sacrifices`
    /// and is activatable. Colorless mana models the Eldrazi-Spawn/altar class.
    fn add_sac_for_mana_source(state: &mut GameState, controller: PlayerId) -> ObjectId {
        add_sac_for_mana_source_producing(
            state,
            controller,
            ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
        )
    }

    fn add_sac_for_mana_source_producing(
        state: &mut GameState,
        controller: PlayerId,
        produced: ManaProduction,
    ) -> ObjectId {
        use crate::types::ability::{TypeFilter, TypedFilter};
        let id = create_object(
            state,
            CardId(700),
            controller,
            "Sacrifice-for-Mana Altar".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.base_card_types = obj.card_types.clone();
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
            1,
        )));
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        Arc::make_mut(&mut obj.base_abilities).push(ability);
        id
    }

    #[test]
    fn sacrificial_mana_selection_auto_cast_remains_offered_and_reaches_source_selection() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        let source = add_sac_for_mana_source(&mut state, PlayerId(0));
        let spell = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Sacrificial Mana Offer Spell".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&spell).unwrap();
            object.card_types.core_types.push(CoreType::Instant);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::generic(1);
            let definition = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            Arc::make_mut(&mut object.abilities).push(definition.clone());
            Arc::make_mut(&mut object.base_abilities).push(definition);
        }
        let raw = candidate_actions(&state);
        let action = raw
            .iter()
            .find_map(|candidate| match &candidate.action {
                GameAction::CastSpell {
                    object_id,
                    payment_mode:
                        crate::types::game_state::CastPaymentMode::AutoExceptSacrificialMana,
                    ..
                } if *object_id == spell => Some(candidate.action.clone()),
                _ => None,
            })
            .expect("the production candidate must select AutoExceptSacrificialMana");
        assert!(legal_actions_full(&state).0.contains(&action));
        apply_as_current(&mut state, action).expect("sacrificial-mana cast must start");
        let WaitingFor::ManaSourceSelection { options, .. } = &state.waiting_for else {
            panic!("AutoExceptSacrificialMana must reach source selection")
        };
        assert!(options
            .iter()
            .any(|option| option.source.object_id == source));
        assert_eq!(
            state
                .pending_cast
                .as_ref()
                .expect("external prompt must preserve the pending cast")
                .object_id,
            spell
        );
    }

    #[test]
    fn sacrificial_colored_requirement_preserves_source_choice_despite_generic_mana() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        let source = add_sac_for_mana_source_producing(
            &mut state,
            PlayerId(0),
            ManaProduction::Fixed {
                colors: vec![ManaColor::Red],
                contribution: ManaContribution::Base,
            },
        );
        let forest = create_land(&mut state, "Forest", &[]);
        add_fixed_mana_ability(&mut state, forest, ManaColor::Green);
        let spell = create_object(
            &mut state,
            CardId(7_011),
            PlayerId(0),
            "Sacrificial Red Requirement".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&spell).unwrap();
            object.card_types.core_types.push(CoreType::Instant);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            };
            let definition = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            Arc::make_mut(&mut object.abilities).push(definition.clone());
            Arc::make_mut(&mut object.base_abilities).push(definition);
        }

        let action = candidate_actions(&state)
            .into_iter()
            .find_map(|candidate| match candidate.action {
                action @ GameAction::CastSpell {
                    object_id,
                    payment_mode:
                        crate::types::game_state::CastPaymentMode::AutoExceptSacrificialMana,
                    ..
                } if object_id == spell => Some(action),
                _ => None,
            })
            .expect("a mandatory sacrificial color source must preserve source choice");
        assert!(legal_actions_full(&state).0.contains(&action));
        apply_as_current(&mut state, action).expect("cast must reach mana-source choice");
        let WaitingFor::ManaSourceSelection { options, .. } = &state.waiting_for else {
            panic!("the generic-only Forest must not make the sacrificial red source automatic")
        };
        assert!(state.objects[&forest].tapped);
        assert!(options
            .iter()
            .any(|option| option.source.object_id == source));
    }

    #[test]
    fn pool_payable_and_no_cost_spells_keep_auto_mode_with_sacrificial_source_available() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        let source = add_sac_for_mana_source(&mut state, PlayerId(0));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(702),
            false,
            Vec::new(),
        ));
        let spell = create_object(
            &mut state,
            CardId(703),
            PlayerId(0),
            "Pool-Payable Offer Spell".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&spell).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::generic(1);
            object.base_mana_cost = object.mana_cost.clone();
        }
        let action = GameAction::CastSpell {
            object_id: spell,
            card_id: state.objects[&spell].card_id,
            targets: Vec::new(),
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let no_cost_spell = create_object(
            &mut state,
            CardId(708),
            PlayerId(0),
            "No-Cost Offer Spell".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&no_cost_spell).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::zero();
            object.base_mana_cost = object.mana_cost.clone();
        }
        let no_cost_action = GameAction::CastSpell {
            object_id: no_cost_spell,
            card_id: state.objects[&no_cost_spell].card_id,
            targets: Vec::new(),
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };

        let candidates = candidate_actions(&state);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.action == action));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.action == no_cost_action));
        let legal = legal_actions_full(&state).0;
        assert!(legal.contains(&action));
        assert!(legal.contains(&no_cost_action));
        apply_as_current(&mut state, action).expect("pool-payable cast must complete payment");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    }

    #[test]
    fn sneak_with_only_sacrificial_mana_preserves_source_choice() {
        let mut state = setup_priority();
        state.turn_number = 2;
        state.phase = Phase::DeclareBlockers;
        let source = add_sac_for_mana_source(&mut state, PlayerId(0));
        let attacker = create_object(
            &mut state,
            CardId(704),
            PlayerId(0),
            "Sneak Return Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.tapped = true;
            object.entered_battlefield_turn = Some(1);
        }
        state.combat = Some(crate::game::combat::CombatState {
            attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
                attacker,
                PlayerId(1),
            )],
            ..Default::default()
        });
        let spell = create_object(
            &mut state,
            CardId(705),
            PlayerId(0),
            "Sacrificial-Mana Sneak Spell".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&spell).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::generic(7);
            object.base_mana_cost = object.mana_cost.clone();
            object.keywords.push(Keyword::Sneak(ManaCost::generic(1)));
            object.base_keywords = object.keywords.clone();
        }

        let action = candidate_actions(&state)
            .into_iter()
            .find_map(|candidate| match candidate.action {
                action @ GameAction::CastSpellAsSneak {
                    hand_object,
                    creature_to_return,
                    payment_mode:
                        crate::types::game_state::CastPaymentMode::AutoExceptSacrificialMana,
                    ..
                } if hand_object == spell && creature_to_return == attacker => Some(action),
                _ => None,
            })
            .expect("Sneak must retain a manual sacrificial-mana cast candidate");
        assert!(legal_actions_full(&state).0.contains(&action));
        apply_as_current(&mut state, action).expect("Sneak cast must reach mana-source choice");
        let WaitingFor::ManaSourceSelection { options, .. } = &state.waiting_for else {
            panic!("Sneak with only sacrificial mana must stop at source selection")
        };
        assert!(options
            .iter()
            .any(|option| option.source.object_id == source));
    }

    #[test]
    fn web_slinging_with_only_sacrificial_mana_preserves_source_choice() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        let source = add_sac_for_mana_source(&mut state, PlayerId(0));
        let returned = create_object(
            &mut state,
            CardId(706),
            PlayerId(0),
            "Web-Slinging Return Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let object = state.objects.get_mut(&returned).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.tapped = true;
        }
        let spell = create_object(
            &mut state,
            CardId(707),
            PlayerId(0),
            "Sacrificial-Mana Web-Slinging Spell".to_string(),
            Zone::Hand,
        );
        {
            let object = state.objects.get_mut(&spell).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.mana_cost = ManaCost::generic(7);
            object.base_mana_cost = object.mana_cost.clone();
            object
                .keywords
                .push(Keyword::WebSlinging(ManaCost::generic(1)));
            object.base_keywords = object.keywords.clone();
        }

        let action = candidate_actions(&state)
            .into_iter()
            .find_map(|candidate| match candidate.action {
                action @ GameAction::CastSpellAsWebSlinging {
                    hand_object,
                    creature_to_return,
                    payment_mode:
                        crate::types::game_state::CastPaymentMode::AutoExceptSacrificialMana,
                    ..
                } if hand_object == spell && creature_to_return == returned => Some(action),
                _ => None,
            })
            .expect("Web-slinging must retain a manual sacrificial-mana cast candidate");
        assert!(legal_actions_full(&state).0.contains(&action));
        apply_as_current(&mut state, action)
            .expect("Web-slinging cast must reach mana-source choice");
        let WaitingFor::ManaSourceSelection { options, .. } = &state.waiting_for else {
            panic!("Web-slinging with only sacrificial mana must stop at source selection")
        };
        assert!(options
            .iter()
            .any(|option| option.source.object_id == source));
    }

    /// V1 (repro fix): on an OPPONENT's turn, a lone sacrifice-for-mana source
    /// with nothing castable in hand and an opponent trigger on the stack must
    /// recommend auto-pass — the sacrifice/its mana enables no concrete follow-up
    /// (CR 605.3a + CR 603.6 + CR 117.1d). Before the fix `auto_pass_recommended`
    /// returned `false` (unconditional sac hold), forcing a pointless stop.
    #[test]
    fn auto_pass_fires_for_bare_sac_for_mana_on_opponents_turn_repro() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // P0 controls the lone sac-for-mana source; P0's hand is empty.
        add_sac_for_mana_source(&mut state, PlayerId(0));

        // Opponent (P1) spell on top of the stack — its controller != P0, so the
        // own-stack auto-pass shortcut (`top.controller == player`) cannot be the
        // path that fires. This isolates the narrowed sac rung as the cause.
        let opp_spell = create_object(
            &mut state,
            CardId(900),
            PlayerId(1),
            "Opponent Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: opp_spell,
            source_id: opp_spell,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(900),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let flat = super::flat_priority_actions(&state);

        // Reach-guards (non-vacuous): the sac source is genuinely activatable AND
        // the classifier counts it meaningful, so we truly reach the sac rung.
        assert!(
            super::has_activatable_sacrifice_for_mana(&state),
            "precondition: the sac-for-mana ability is activatable"
        );
        assert!(
            super::has_meaningful_priority_action(&state, &flat),
            "precondition: the classifier reaches the sac rung (loop firewall intact)"
        );
        // Sibling guard: the top of stack belongs to the opponent.
        assert_ne!(
            state.stack.back().unwrap().controller,
            PlayerId(0),
            "top of stack is the opponent's, so the own-stack shortcut is not under test"
        );
        // Nothing castable — the produced mana would feed no spell (case 1 false).
        assert!(
            !super::has_feasibly_castable_spell(&state, PlayerId(0), None),
            "precondition: empty hand, nothing feasibly castable"
        );

        // Flipped-on-revert assertion: fails if the narrowing is reverted.
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "bare sac-for-mana on opponent's turn with no downstream follow-up → auto-pass fires"
        );
    }

    /// V3 (#544 case 1 preserved): a sac-for-mana source PLUS a feasibly castable
    /// instant on an opponent's turn holds — the mana can pay the spell (CR 117.1d
    /// + CR 601.2g). Hold flows through the castability rung above the sac rung.
    #[test]
    fn sac_for_mana_holds_with_downstream_castable_spell() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::ManaCostShard;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Bolt", true, "Draw a card.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            });
        let mut runner = scenario.build();
        add_sac_for_mana_source(runner.state_mut(), P0);
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }

        // Positive reach-guard: the {G} instant is genuinely castable, so the HOLD
        // cannot pass vacuously.
        assert!(
            super::has_feasibly_castable_spell(runner.state(), P0, None),
            "precondition: the {{G}} instant is feasibly castable"
        );
        assert!(
            !super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "sac-for-mana + castable spell → hold (case 1 via castability rung)"
        );

        // Negative sibling — same board minus the hand spell: a lone sac-for-mana
        // with nothing castable auto-passes.
        let mut bare = GameScenario::new();
        bare.at_phase(Phase::PreCombatMain);
        bare.add_basic_land(P0, ManaColor::Green);
        let mut bare_runner = bare.build();
        add_sac_for_mana_source(bare_runner.state_mut(), P0);
        {
            let state = bare_runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        assert!(
            !super::has_feasibly_castable_spell(bare_runner.state(), P0, None),
            "precondition (negative): no castable spell on the bare board"
        );
        assert!(
            super::auto_pass_recommended(
                bare_runner.state(),
                &super::flat_priority_actions(bare_runner.state())
            ),
            "negative sibling: sac-for-mana with nothing castable → auto-pass fires"
        );
    }

    /// V4 (#544 case 2): a sac-for-mana source PLUS a mana-costed non-mana
    /// activated ability holds — the produced mana could feed the ability
    /// (CR 605.3a + CR 603.6). The ability is present but unaffordable-now (no
    /// floating mana), so it is absent from the flat list — proving the hold
    /// flows through the case-2 followup gate, not the flat meaningful-action path.
    #[test]
    fn sac_for_mana_holds_with_downstream_mana_costed_activated_ability() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        add_sac_for_mana_source(&mut state, PlayerId(0));

        // Separate permanent with "{1}: Draw a card" — a non-mana activated
        // ability with a mana component in its cost.
        let engine = create_object(
            &mut state,
            CardId(710),
            PlayerId(0),
            "Mana-Costed Engine".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&engine).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )
                .cost(AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                }),
            );
        }

        let flat = super::flat_priority_actions(&state);
        // Reach-guard: the flat list carries no meaningful action (the {1} ability
        // is unaffordable now), so the hold MUST come from the case-2 gate.
        assert!(
            !super::flat_actions_have_meaningful_priority(&state, &flat),
            "precondition: the mana-costed ability is unaffordable-now, absent from the flat list"
        );
        assert!(
            super::has_activatable_sacrifice_for_mana(&state),
            "precondition: the sac-for-mana source is activatable (we reach the sac rung)"
        );
        assert!(
            super::sacrifice_for_mana_enables_followup(&state, PlayerId(0)),
            "precondition: case 2 fires on the mana-costed activated ability"
        );
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "sac-for-mana + mana-costed activated ability → hold (case 2)"
        );

        // Negative sibling: replace the mana cost with a bare {T} cost (no mana
        // component) and tap the permanent so it stays out of the flat list. Case
        // 2 requires a mana-consuming cost, so it no longer fires → auto-pass.
        {
            let obj = state.objects.get_mut(&engine).unwrap();
            obj.tapped = true;
            Arc::make_mut(&mut obj.abilities).clear();
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }
        let flat = super::flat_priority_actions(&state);
        assert!(
            !super::flat_actions_have_meaningful_priority(&state, &flat),
            "precondition (negative): the tapped {{T}} ability is absent from the flat list"
        );
        assert!(
            !super::sacrifice_for_mana_enables_followup(&state, PlayerId(0)),
            "negative: a non-mana ({{T}}) cost does not satisfy case 2"
        );
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "negative sibling: no mana-component ability → case 2 fails → auto-pass fires"
        );
    }

    /// V5 (#544 case 3, aristocrat): a sac-for-mana source PLUS a
    /// leaves-the-battlefield trigger on a SEPARATE controlled permanent (Blood
    /// Artist shape: `ChangesZone` origin battlefield → graveyard) holds — the
    /// sacrifice is itself the payoff (CR 603.6c). Multi-authority: the trigger
    /// lives on a different permanent, proving the scan sweeps all permanents.
    #[test]
    fn sac_for_mana_holds_with_beneficial_death_trigger() {
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let sac = add_sac_for_mana_source(&mut state, PlayerId(0));

        // Separate Blood-Artist-shaped permanent: "whenever a creature dies" =
        // ChangesZone from battlefield to graveyard.
        let blood_artist = create_object(
            &mut state,
            CardId(720),
            PlayerId(0),
            "Blood Artist".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&blood_artist).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::ChangesZone)
                    .origin(Zone::Battlefield)
                    .destination(Zone::Graveyard),
            );
        }

        let flat = super::flat_priority_actions(&state);
        assert_ne!(
            sac, blood_artist,
            "the trigger lives on a separate permanent from the sac source"
        );
        assert!(
            !super::flat_actions_have_meaningful_priority(&state, &flat),
            "precondition: no flat meaningful action; the hold must come from case 3"
        );
        assert!(
            super::has_activatable_sacrifice_for_mana(&state),
            "precondition: the sac-for-mana source is activatable"
        );
        assert!(
            super::sacrifice_for_mana_enables_followup(&state, PlayerId(0)),
            "precondition: case 3 fires on the separate leaves-battlefield trigger"
        );
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "sac-for-mana + leaves-battlefield trigger → hold (case 3)"
        );
    }

    /// V5b (disjunctive-clause LTB): a Syr-Konrad-shaped trigger whose
    /// leaves-the-battlefield event lives ONLY in a `zone_change_clauses` clause
    /// (not the scalar `origin`/`origin_zones`) must ALSO hold — the case-3 scan
    /// consults the clause origins. Preserves the "always errs toward holding"
    /// invariant for disjunctive dies/leaves triggers.
    #[test]
    fn sac_for_mana_holds_with_disjunctive_leaves_battlefield_clause_trigger() {
        use crate::types::ability::{OriginConstraint, ZoneChangeClause};
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        add_sac_for_mana_source(&mut state, PlayerId(0));

        let konrad = create_object(
            &mut state,
            CardId(730),
            PlayerId(0),
            "Syr Konrad, the Grim".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&konrad).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            // Disjunctive trigger: scalar origin is None; the battlefield-exit
            // event lives only in a clause.
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::ChangesZone).zone_change_clauses(vec![
                    ZoneChangeClause {
                        origin: OriginConstraint::Equals(Zone::Battlefield),
                        destination: None,
                        destination_constraint: OriginConstraint::Any,
                        valid_card: None,
                    },
                    ZoneChangeClause {
                        origin: OriginConstraint::NotEquals(Zone::Battlefield),
                        destination: Some(Zone::Graveyard),
                        destination_constraint: OriginConstraint::Any,
                        valid_card: None,
                    },
                ]),
            );
        }

        let flat = super::flat_priority_actions(&state);
        assert!(
            super::sacrifice_for_mana_enables_followup(&state, PlayerId(0)),
            "precondition: case 3 fires on the disjunctive battlefield-exit clause"
        );
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "sac-for-mana + disjunctive leaves-battlefield clause trigger → hold (case 3)"
        );
    }

    /// V6 (case 3 negative): a sac-for-mana source PLUS only an enters-battlefield
    /// / spell-cast trigger enables nothing when the permanent is sacrificed, so
    /// auto-pass fires. Boundary: `ChangesZone` with a non-battlefield origin and
    /// `SpellCast` must NOT match `trigger_fires_on_leaving_battlefield`.
    #[test]
    fn sac_for_mana_auto_passes_with_only_non_leaving_trigger() {
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        add_sac_for_mana_source(&mut state, PlayerId(0));

        let etb = create_object(
            &mut state,
            CardId(740),
            PlayerId(0),
            "Enters-Trigger Permanent".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&etb).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            // Enters-the-battlefield: ChangesZone from library → battlefield.
            obj.trigger_definitions.push(
                TriggerDefinition::new(TriggerMode::ChangesZone)
                    .origin(Zone::Library)
                    .destination(Zone::Battlefield),
            );
            // A spell-cast trigger is likewise not a battlefield-exit payoff.
            obj.trigger_definitions
                .push(TriggerDefinition::new(TriggerMode::SpellCast));
        }

        let flat = super::flat_priority_actions(&state);
        assert!(
            super::has_activatable_sacrifice_for_mana(&state),
            "precondition: the sac-for-mana source is activatable (we reach the sac rung)"
        );
        assert!(
            !super::sacrifice_for_mana_enables_followup(&state, PlayerId(0)),
            "precondition: neither the enters nor the spell-cast trigger satisfies case 3"
        );
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "sac-for-mana with only non-leaving triggers → auto-pass fires"
        );
    }

    // ── G1: beneficial mana-tap trigger hold (CR 605.1b) ────────────────────

    /// A `{T}: Add {G}` mana creature (Zhur-Taa Druid shape). `trigger`, when
    /// given, is attached as the TapsForMana beneficial trigger. The creature is
    /// not summoning-sick so its tap ability is genuinely activatable and appears
    /// in `activatable_object_mana_actions`.
    fn add_mana_tap_creature(
        state: &mut GameState,
        controller: PlayerId,
        trigger: Option<TriggerDefinition>,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(810),
            controller,
            "Mana Dork".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.summoning_sick = false;
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Green],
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
        if let Some(trigger) = trigger {
            obj.trigger_definitions.push(trigger);
        }
        id
    }

    /// Zhur-Taa Druid's live trigger: `Whenever you tap ~ for mana, it deals 1
    /// damage to each opponent.` (`valid_card: SelfRef`, `valid_target:
    /// Controller`, execute `DamageEachPlayer { Opponent }`).
    fn zhur_taa_trigger() -> TriggerDefinition {
        use crate::types::ability::PlayerFilter;
        use crate::types::triggers::TriggerMode;
        TriggerDefinition::new(TriggerMode::TapsForMana)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player_filter: PlayerFilter::Opponent,
                    damage_source: None,
                },
            ))
            .valid_card(TargetFilter::SelfRef)
            .valid_target(TargetFilter::Controller)
    }

    fn own_main_priority() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state
    }

    /// False-pass POSITIVE (revert-failing): Zhur-Taa Druid on own PreCombatMain,
    /// empty stack, nothing else to do → HOLD. If the G1 rung is reverted, rung 9
    /// finds no meaningful action (a bare mana ability) and auto-passes, so the
    /// `!auto_pass_recommended` assertion flips.
    #[test]
    fn g1_holds_for_beneficial_mana_tap_trigger_own_main() {
        let mut state = own_main_priority();
        add_mana_tap_creature(&mut state, PlayerId(0), Some(zhur_taa_trigger()));
        let flat = super::flat_priority_actions(&state);

        // Reach-guards (non-vacuous): stage-1 finds the beneficial source AND the
        // tap ability is genuinely activatable (so stage-2 is reached), yet the
        // flat list is NOT meaningful (a bare mana ability), so a HOLD here can
        // only come from the G1 rung.
        assert!(
            !mana_sources::beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0)).is_empty(),
            "precondition: stage-1 AST gate finds the beneficial trigger source"
        );
        assert!(
            !super::activatable_object_mana_actions(&state).is_empty(),
            "precondition: the {{T}} mana ability is activatable (stage-2 reached)"
        );
        assert!(
            !super::flat_actions_have_meaningful_priority(&state, &flat),
            "precondition: the flat list is not meaningful (hold is not from rung 9)"
        );

        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "beneficial mana-tap trigger on own main → HOLD (G1 rung)"
        );
    }

    /// NEGATIVE — Manabarbs shape (`DealDamage { TriggeringPlayer }`): the effect
    /// harms the tapper, not an opponent, so the sign classifier rejects it and
    /// auto-pass fires. Reach-guard: the tap ability is still activatable (so the
    /// pass is due to the sign classifier, not an unreachable stage 2).
    #[test]
    fn g1_auto_passes_for_manabarbs_shape() {
        use crate::types::triggers::TriggerMode;
        let mut state = own_main_priority();
        let manabarbs = TriggerDefinition::new(TriggerMode::TapsForMana)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::TriggeringPlayer,
                    damage_source: None,
                    excess: None,
                },
            ))
            .valid_card(TargetFilter::Typed(TypedFilter::land()));
        add_mana_tap_creature(&mut state, PlayerId(0), Some(manabarbs));
        let flat = super::flat_priority_actions(&state);

        assert!(
            !super::activatable_object_mana_actions(&state).is_empty(),
            "reach-guard: the tap ability is activatable; only the sign rejects it"
        );
        assert!(
            mana_sources::beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0)).is_empty(),
            "the harm-the-tapper effect is not classified beneficial"
        );
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "Manabarbs-shaped self-harm trigger → auto-pass"
        );
    }

    /// Forbidden Orchard token (`Effect::Token` owner Opponent): not a CR
    /// 119/120 life/damage swing, so G1's beneficial sign classifier rejects it,
    /// but the grouped-mana probe still holds because tapping for mana queues a
    /// non-mana token trigger.
    #[test]
    fn auto_pass_holds_for_forbidden_orchard_token_via_grouped_mana() {
        use crate::types::ability::PtValue;
        use crate::types::triggers::TriggerMode;
        let mut state = own_main_priority();
        // Forbidden Orchard's live shape: "target opponent creates a 1/1 Spirit".
        let orchard = TriggerDefinition::new(TriggerMode::TapsForMana)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Token {
                    attack_requirement: None,
                    enters_blocking: None,
                    name: "Spirit".to_string(),
                    power: PtValue::Fixed(1),
                    toughness: PtValue::Fixed(1),
                    types: vec!["Creature".to_string(), "Spirit".to_string()],
                    colors: vec![],
                    keywords: vec![],
                    tapped: false,
                    count: QuantityExpr::Fixed { value: 1 },
                    owner: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![],
                        controller: Some(ControllerRef::Opponent),
                        properties: vec![],
                    }),
                    attach_to: None,
                    enters_attacking: false,
                    attack_destination:
                        crate::types::ability::TokenAttackDestination::ControllerChooses,
                    supertypes: vec![],
                    static_abilities: vec![],
                    enter_with_counters: vec![],
                    additional_members: Vec::new(),
                },
            ))
            .valid_card(TargetFilter::SelfRef);
        add_mana_tap_creature(&mut state, PlayerId(0), Some(orchard));
        let flat = super::flat_priority_actions(&state);

        assert!(
            !super::activatable_object_mana_actions(&state).is_empty(),
            "reach-guard: the tap ability is activatable; only the sign rejects it"
        );
        assert!(
            mana_sources::beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0)).is_empty(),
            "a token-creation rider is not a CR 119/120 benefit"
        );
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "Forbidden-Orchard token rider queues a non-mana trigger → hold"
        );
    }

    /// NEGATIVE — opponent-controlled trigger source (also covers "trigger on the
    /// opponent's battlefield"): the beneficial dork is P1's, so on P0's turn
    /// `beneficial_non_mana_tap_trigger_sources(P0)` is empty and P1's source is
    /// absent from P0's mana sweep → auto-pass. Reach-guard: the SAME dork
    /// controlled by P0 would hold (verified by the positive test).
    #[test]
    fn g1_auto_passes_for_opponent_controlled_source() {
        let mut state = own_main_priority();
        add_mana_tap_creature(&mut state, PlayerId(1), Some(zhur_taa_trigger()));
        let flat = super::flat_priority_actions(&state);

        assert!(
            mana_sources::beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0)).is_empty(),
            "an opponent-controlled beneficial source is not P0's"
        );
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "opponent-controlled beneficial trigger source → auto-pass"
        );
    }

    /// NEGATIVE — the beneficial dork is already tapped, so its tap ability is
    /// absent from the mana sweep: stage 1 still finds the source, but stage 2
    /// finds no activatable matching mana action → auto-pass. Reach-guard:
    /// stage-1 non-empty (so the pass is a stage-2 miss, not a stage-1 miss).
    #[test]
    fn g1_auto_passes_when_source_already_tapped() {
        let mut state = own_main_priority();
        let dork = add_mana_tap_creature(&mut state, PlayerId(0), Some(zhur_taa_trigger()));
        state.objects.get_mut(&dork).unwrap().tapped = true;
        let flat = super::flat_priority_actions(&state);

        assert!(
            !mana_sources::beneficial_non_mana_tap_trigger_sources(&state, PlayerId(0)).is_empty(),
            "reach-guard: stage-1 still finds the beneficial source"
        );
        assert!(
            super::activatable_object_mana_actions(&state).is_empty(),
            "the tapped source has no activatable mana action (stage-2 miss)"
        );
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "tapped beneficial source → auto-pass (self-quiescing)"
        );
    }

    /// NEGATIVE — wrong window (own Upkeep, not a main phase): the G1 window gate
    /// requires PreCombatMain/PostCombatMain, so on own Upkeep the beneficial hold
    /// does not apply. Reach-guard: on the SAME board at PreCombatMain the hold
    /// fires (asserted first), proving only the phase axis flips the result.
    #[test]
    fn g1_auto_passes_on_own_upkeep_wrong_phase() {
        let mut state = own_main_priority();
        add_mana_tap_creature(&mut state, PlayerId(0), Some(zhur_taa_trigger()));
        let flat = super::flat_priority_actions(&state);

        // Reach-guard: at a main phase this exact board HOLDS.
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "reach-guard: the same board holds at PreCombatMain"
        );

        // Flip only the phase to Upkeep — G1's window no longer applies.
        state.phase = Phase::Upkeep;
        assert!(
            super::auto_pass_recommended(&state, &flat),
            "own Upkeep is outside G1's mains-only window → auto-pass"
        );
    }

    /// Opponent's turn: G1 requires `on_own_turn`, but the broader
    /// grouped-mana probe still holds because tapping the source for mana queues
    /// a non-mana tap trigger. Reach-guard: the same board on P0's turn holds.
    #[test]
    fn auto_pass_holds_for_mana_tap_trigger_on_opponents_turn_via_grouped_mana() {
        let mut state = own_main_priority();
        add_mana_tap_creature(&mut state, PlayerId(0), Some(zhur_taa_trigger()));
        let flat = super::flat_priority_actions(&state);

        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "reach-guard: on P0's own turn the board holds"
        );

        // Flip only the turn — it is now the opponent's (P1's) turn.
        state.active_player = PlayerId(1);
        assert!(
            !super::auto_pass_recommended(&state, &flat),
            "opponent's turn is outside G1, but grouped mana still sees the queued non-mana trigger → hold"
        );
    }

    /// V6b (predicate boundary): direct unit coverage of
    /// `trigger_fires_on_leaving_battlefield`, pinning the `OriginConstraint`
    /// semantics for the disjunctive-clause arm (CR 603.6c).
    #[test]
    fn trigger_fires_on_leaving_battlefield_predicate_boundary() {
        use crate::types::ability::{OriginConstraint, ZoneChangeClause};
        use crate::types::triggers::TriggerMode;

        // Direct battlefield-exit modes always fire.
        for mode in [
            TriggerMode::LeavesBattlefield,
            TriggerMode::Sacrificed,
            TriggerMode::SacrificedOnce,
            TriggerMode::Destroyed,
        ] {
            assert!(
                super::trigger_fires_on_leaving_battlefield(&TriggerDefinition::new(mode.clone())),
                "{mode:?} is a battlefield-exit event"
            );
        }
        // ChangesZone with a scalar battlefield origin fires.
        assert!(super::trigger_fires_on_leaving_battlefield(
            &TriggerDefinition::new(TriggerMode::ChangesZone).origin(Zone::Battlefield)
        ));
        // Disjunctive clause whose origin includes the battlefield fires.
        assert!(super::trigger_fires_on_leaving_battlefield(
            &TriggerDefinition::new(TriggerMode::ChangesZone).zone_change_clauses(vec![
                ZoneChangeClause {
                    origin: OriginConstraint::Equals(Zone::Battlefield),
                    destination: None,
                    destination_constraint: OriginConstraint::Any,
                    valid_card: None,
                },
            ])
        ));
        // "from anywhere other than the battlefield" does NOT fire.
        assert!(!super::trigger_fires_on_leaving_battlefield(
            &TriggerDefinition::new(TriggerMode::ChangesZone).zone_change_clauses(vec![
                ZoneChangeClause {
                    origin: OriginConstraint::NotEquals(Zone::Battlefield),
                    destination: Some(Zone::Graveyard),
                    destination_constraint: OriginConstraint::Any,
                    valid_card: None,
                },
            ])
        ));
        // Enters-battlefield (origin Library) and SpellCast do NOT fire.
        assert!(!super::trigger_fires_on_leaving_battlefield(
            &TriggerDefinition::new(TriggerMode::ChangesZone).origin(Zone::Library)
        ));
        assert!(!super::trigger_fires_on_leaving_battlefield(
            &TriggerDefinition::new(TriggerMode::SpellCast)
        ));
    }

    /// V7 (Mana Leak / Daze non-interference): `auto_pass_recommended` must never
    /// suppress a non-`Priority` decision prompt. A "counter unless you pay {1}"
    /// surfaces as `WaitingFor::UnlessPayment` (CR 118.12a), and even with a
    /// sac-for-mana `{C}` source on the payer's board the recommendation returns
    /// `false` — the guard that early-returns for non-`Priority` states
    /// (mod.rs `_ => return false`) makes this safe.
    #[test]
    fn unless_pay_surfaces_pay_cost_prompt_despite_sac_for_mana_autopass() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);

        let sac = add_sac_for_mana_source(&mut state, PlayerId(0));

        // Mana-Leak-shaped prompt: P0 must pay {1} or the effect happens.
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            pending_effect: Box::new(empty_effect(sac).into()),
            trigger_event: None,
            effect_description: Some("counter target spell".to_string()),
            remaining: vec![],
            affected_object: None,
            repeat: None,
        };

        // Reach-guard: the waiting state is genuinely non-`Priority`.
        assert!(
            matches!(state.waiting_for, WaitingFor::UnlessPayment { .. }),
            "precondition: the prompt is UnlessPayment (PayCost class), not Priority"
        );
        // Non-interference: auto-pass never fires for a non-`Priority` prompt.
        assert!(
            !super::auto_pass_recommended(&state, &[]),
            "auto-pass must not suppress an unless-pay prompt despite a sac-for-mana source"
        );
    }

    #[test]
    fn auto_passes_initial_upkeep_and_draw_priority_with_instant_speed_actions() {
        let actions = vec![
            GameAction::PassPriority,
            GameAction::CastSpell {
                object_id: ObjectId(10),
                card_id: CardId(10),
                targets: Vec::new(),

                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];

        for phase in [
            crate::types::phase::Phase::Upkeep,
            crate::types::phase::Phase::Draw,
        ] {
            let mut state = GameState::new_two_player(42);
            state.phase = phase;
            state.active_player = PlayerId(0);
            state.priority_player = PlayerId(0);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };

            assert!(
                super::auto_pass_recommended(&state, &actions),
                "initial {phase:?} priority should auto-pass unless a phase stop/full control gates it"
            );
        }

        let mut main_phase = GameState::new_two_player(42);
        main_phase.phase = crate::types::phase::Phase::PreCombatMain;
        main_phase.active_player = PlayerId(0);
        main_phase.priority_player = PlayerId(0);
        main_phase.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        assert!(
            !super::auto_pass_recommended(&main_phase, &actions),
            "main-phase meaningful actions must still stop auto-pass"
        );
    }

    // Witherbloom, the Balancer regression: the commander sits in the command zone
    // with `Keyword::Affinity(Creature)`. Even when the player has no mana available
    // (so no `CastSpell` action is offered), `legal_actions_full` must still expose
    // the engine-effective cost so the UI can display the Affinity-reduced cost
    // instead of falling back to the printed mana cost.
    #[test]
    fn spell_costs_include_commander_affinity_reduction_without_castability() {
        use crate::types::ability::{TypeFilter, TypedFilter};
        use crate::types::card_type::Supertype;
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaCostShard;

        let mut state = setup_priority();
        state.format_config.command_zone = true;

        let commander_id = create_object(
            &mut state,
            CardId(1000),
            PlayerId(0),
            "Witherbloom, the Balancer".to_string(),
            Zone::Command,
        );
        {
            let obj = state.objects.get_mut(&commander_id).unwrap();
            obj.is_commander = true;
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.supertypes.push(Supertype::Legendary);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Green],
                generic: 5,
            };
            obj.keywords.push(Keyword::Affinity(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: None,
                properties: vec![],
            }));
        }

        for i in 0u64..3 {
            let id = create_object(
                &mut state,
                CardId(1100 + i),
                PlayerId(0),
                format!("Bear {i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let (actions, spell_costs, _grouped) = legal_actions_full(&state);

        let has_cast_action = actions.iter().any(|a| {
            matches!(
                a,
                GameAction::CastSpell { object_id, .. } if *object_id == commander_id
            )
        });
        assert!(
            !has_cast_action,
            "precondition: with no mana available, CastSpell must be absent from legal_actions"
        );

        let displayed = spell_costs
            .get(&commander_id)
            .expect("spell_costs must include the commander even when not currently castable");
        let ManaCost::Cost { generic, shards } = displayed else {
            panic!("expected ManaCost::Cost, got {displayed:?}");
        };
        assert_eq!(
            *generic, 2,
            "Affinity for creatures with 3 creatures on board reduces generic from 5 to 2"
        );
        assert_eq!(
            shards,
            &vec![ManaCostShard::Black, ManaCostShard::Green],
            "colored shards remain untouched by Affinity"
        );
    }

    // Witherbloom's static grants Affinity(Creature) to instant and sorcery spells
    // the controller casts. The display layer must surface that reduction on the
    // cards in hand — including when the player can't currently cast them (e.g.,
    // a sorcery during an opponent's turn, or insufficient mana). Without this
    // coverage, the user "never sees the cost reduced" while Witherbloom is out.
    #[test]
    fn spell_costs_apply_granted_affinity_from_battlefield_static() {
        use crate::types::ability::{
            AbilityKind, Effect, ManaContribution, ManaProduction, TargetFilter, TypeFilter,
            TypedFilter,
        };
        use crate::types::card_type::Supertype;
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaCostShard;
        use crate::types::statics::StaticMode;
        use crate::types::StaticDefinition;

        let mut state = setup_priority();

        // Witherbloom on the battlefield with the granting static.
        let witherbloom_id = create_object(
            &mut state,
            CardId(3000),
            PlayerId(0),
            "Witherbloom, the Balancer".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&witherbloom_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.supertypes.push(Supertype::Legendary);
            let affected = TargetFilter::Or {
                filters: vec![
                    TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Instant],
                        controller: Some(crate::types::ability::ControllerRef::You),
                        properties: vec![],
                    }),
                    TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Sorcery],
                        controller: Some(crate::types::ability::ControllerRef::You),
                        properties: vec![],
                    }),
                ],
            };
            let granted = Keyword::Affinity(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: None,
                properties: vec![],
            });
            let def = StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::CastWithKeyword { keyword: granted },
                affected: Some(affected),
                modifications: vec![],
                condition: None,
                per_player_condition: None,
                affected_zone: None,
                effect_zone: None,
                active_zones: vec![],
                characteristic_defining: false,
                description: Some(
                    "Instant and sorcery spells you cast have affinity for creatures.".to_string(),
                ),
                attack_defended: None,
                source_controller: None,
                source_object: None,
                bypass_beneficiary: None,
                protection_does_not_remove: None,
                room_door: None,
                granting_object: None,
                bound_actor: None,
            };
            obj.static_definitions = vec![def].into();
        }

        // Sorcery in hand with generic cost > 0, and no mana available — so without
        // the display-path fix, no CastSpell action would be produced.
        let sorcery_id = create_object(
            &mut state,
            CardId(3001),
            PlayerId(0),
            "Test Sorcery".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&sorcery_id).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 3,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Red],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            ));
        }

        // 2 additional creatures controlled by the player. Total creatures on
        // battlefield: Witherbloom + 2 = 3.
        for i in 0u64..2 {
            let id = create_object(
                &mut state,
                CardId(3100 + i),
                PlayerId(0),
                format!("Bear {i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let (_actions, spell_costs, _grouped) = legal_actions_full(&state);

        let displayed = spell_costs
            .get(&sorcery_id)
            .expect("spell_costs must surface the granted-Affinity-reduced sorcery cost");
        let ManaCost::Cost { generic, shards } = displayed else {
            panic!("expected ManaCost::Cost, got {displayed:?}");
        };
        assert_eq!(
            *generic, 0,
            "3 creatures (Witherbloom + 2 bears) × Affinity({{1}}) reduces 3 generic to 0"
        );
        assert_eq!(
            shards,
            &vec![ManaCostShard::Red],
            "colored shards remain untouched by Affinity"
        );
    }

    /// CR 118.9a + decision D1: the frontend's `spellCosts` map (from
    /// `legal_actions_full`) must report a hand spell as `NoCost` while Omniscience
    /// is on the battlefield, so the UI can overlay a {0} pip. The cost overlay is
    /// the CHEAPEST-legal-cast floor (Display mode), independent of whether the
    /// printed cost is affordable — the free-vs-printed election lives in the
    /// `CastingVariantChoice` menu at cast time, not in the overlay. This test pins
    /// both the zero-mana case and (as the discriminating extension) the ample-mana
    /// case, so the Display-mode floor cannot silently regress to the printed cost
    /// once a real cast becomes affordable.
    #[test]
    fn spell_costs_report_nocost_for_hand_spell_under_omniscience() {
        use crate::types::ability::{AbilityKind, Effect, TargetFilter};
        use crate::types::mana::ManaCostShard;
        use crate::types::statics::{CastFreeOrigin, CastFrequency, StaticMode};
        use crate::types::StaticDefinition;

        let mut state = setup_priority();

        let omniscience_id = create_object(
            &mut state,
            CardId(4200),
            PlayerId(0),
            "Omniscience".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&omniscience_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            let def = StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::CastFromHandFree {
                    frequency: CastFrequency::Unlimited,
                    origin: CastFreeOrigin::Hand,
                },
                affected: Some(TargetFilter::Any),
                modifications: vec![],
                condition: None,
                per_player_condition: None,
                affected_zone: None,
                effect_zone: None,
                active_zones: vec![],
                characteristic_defining: false,
                description: Some(
                    "You may cast spells from your hand without paying their mana costs."
                        .to_string(),
                ),
                attack_defended: None,
                source_controller: None,
                source_object: None,
                bypass_beneficiary: None,
                protection_does_not_remove: None,
                room_door: None,
                granting_object: None,
                bound_actor: None,
            };
            obj.static_definitions = vec![def].into();
        }

        // A 7UUU spell in hand — the exact class the display overlay should zero.
        let spell_id = create_object(
            &mut state,
            CardId(4201),
            PlayerId(0),
            "Test Spell".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                ],
                generic: 7,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::unimplemented("Test Spell", "test spell"),
            ));
        }

        let (_actions, spell_costs, _grouped) = legal_actions_full(&state);
        let displayed = spell_costs
            .get(&spell_id)
            .expect("spell_costs must surface the Omniscience free-cast hand spell");
        assert!(
            matches!(displayed, ManaCost::NoCost),
            "Omniscience must display the hand spell as NoCost, got {displayed:?}"
        );

        // Discriminating extension (decision D1): give the caster ample mana to
        // afford the printed {7}{U}{U}{U}. The Display-mode overlay must STILL floor
        // to NoCost — the affordable printed cost is only surfaced as a menu option
        // at cast time, never in the overlay. Under the Actual-mode election logic
        // this same board would offer {Normal(printed), HandPermission({0})}; the
        // overlay deliberately does not.
        for _ in 0..7 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }
        for _ in 0..3 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Blue,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }
        let (_actions, spell_costs, _grouped) = legal_actions_full(&state);
        let displayed = spell_costs
            .get(&spell_id)
            .expect("spell_costs must surface the Omniscience free-cast hand spell");
        assert!(
            matches!(displayed, ManaCost::NoCost),
            "Omniscience overlay must stay NoCost even when the printed cost is \
             affordable (Display-mode floor), got {displayed:?}"
        );
    }

    /// Issue #1542: Emergence Zone must expose TapLandForMana alongside its
    /// sacrifice-for-flash activated ability.
    #[test]
    fn emergence_zone_exposes_tap_for_mana() {
        let mut state = setup_priority();
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
        let land_id = create_object(
            &mut state,
            CardId(1542),
            PlayerId(0),
            "Emergence Zone".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land_id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            let parsed = parse_oracle_text(
                "{T}: Add {C}.\n\
                 {1}, {T}, Sacrifice this land: You may cast spells this turn as though they had flash.",
                "Emergence Zone",
                &[],
                &[String::from("Land")],
                &[],
            );
            Arc::make_mut(&mut obj.abilities).extend(parsed.abilities);
        }

        let (_, _, grouped) = legal_actions_full(&state);
        let land_actions = grouped
            .get(&land_id)
            .expect("Emergence Zone should expose legal actions");
        assert!(
            land_actions.iter().any(|action| matches!(
                action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == land_id
            )),
            "expected TapLandForMana in grouped actions, got {land_actions:?}"
        );
        assert!(
            land_actions.iter().any(|action| matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 1, ..
                } if *source_id == land_id
            )),
            "flash sacrifice ability must be activatable when {{1}} is payable"
        );

        let flash_effect = &state.objects[&land_id].abilities[1].effect;
        assert!(
            matches!(*flash_effect.clone(), Effect::GenericEffect { .. }),
            "flash ability must parse as GenericEffect, not CastFromZone — got {flash_effect:?}"
        );
        assert_eq!(state.objects[&land_id].abilities.len(), 2);

        let tap_action = land_actions
            .iter()
            .find(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == land_id)
            })
            .cloned()
            .expect("land must expose semantic mana action");
        apply_as_current(&mut state, tap_action)
            .expect("TapLandForMana must succeed when flash ability is also legal");
        assert!(
            state.objects[&land_id].tapped,
            "Emergence Zone should be tapped after TapLandForMana"
        );
        assert!(
            state.players[0].mana_pool.total() >= 1,
            "mana should be added to pool"
        );
    }

    /// Progress-wedge detection: a `NamedChoice` owed by a player with zero
    /// legal options is a wedged decision — `named_choice_actions` yields no
    /// candidates so the only authorized submitter (P0) has an empty
    /// legal-action set. The diagnostic must fire, naming the variant and the
    /// stuck player.
    #[test]
    fn stuck_diagnostic_fires_on_unsatisfiable_named_choice() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        // A "choose a player" prompt (CR 601.2b) with NO offered options — the
        // engine can produce no legal `ChooseOption`, so no submitter can act.
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: ChoiceType::Labeled { options: vec![] },
            options: vec![],
            source: None,
            persist_player: None,
        };

        // Precondition: this state really has no legal action for P0.
        assert!(
            legal_actions_for_viewer(&state, PlayerId(0)).0.is_empty(),
            "test premise: the unsatisfiable NamedChoice must offer no legal action"
        );

        let diag = stuck_decision_diagnostic(&state)
            .expect("an owed decision with no legal action must report a stuck diagnostic");
        assert_eq!(diag.waiting_for_kind, "NamedChoice");
        assert_eq!(diag.stuck_players, vec![PlayerId(0)]);
    }

    /// CR 117.1: A normal `Priority` window is never "stuck" — passing priority
    /// is always legal, and the diagnostic explicitly excludes `Priority`.
    #[test]
    fn stuck_diagnostic_none_on_priority() {
        let state = setup_priority();
        assert!(stuck_decision_diagnostic(&state).is_none());
    }

    /// After the game is over there is no acting player, so there is nothing to
    /// be stuck on — the diagnostic returns `None`.
    #[test]
    fn stuck_diagnostic_none_on_game_over() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        assert!(stuck_decision_diagnostic(&state).is_none());
    }

    /// False-positive sweep: a NORMAL non-`Priority` decision that legitimately
    /// offers actions must NOT trip the progress-wedge detector. `ManaPayment`
    /// always offers `PassPriority` to finalize payment, so it is never stuck.
    #[test]
    fn stuck_diagnostic_none_on_normal_mana_payment() {
        let mut state = setup_priority();
        let rock = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mana Rock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&rock)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);
        add_fixed_mana_ability(&mut state, rock, ManaColor::Green);
        set_dummy_pending_cast(&mut state);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        // Premise: a normal ManaPayment offers at least one legal action.
        assert!(
            !legal_actions_for_viewer(&state, PlayerId(0)).0.is_empty(),
            "ManaPayment must offer at least PassPriority"
        );
        assert!(
            stuck_decision_diagnostic(&state).is_none(),
            "a normal ManaPayment decision must not be flagged stuck"
        );
    }

    /// False-positive sweep (CR 103.5): a normal `MulliganDecision` always
    /// offers Keep/Mulligan to each pending player, so the detector must not
    /// fire.
    #[test]
    fn stuck_diagnostic_none_on_normal_mulligan_decision() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![MulliganDecisionEntry {
                free_reveals_taken: 0,
                player: PlayerId(0),
                mulligan_count: 0,
                phase: MulliganDecisionPhase::Declare,
            }],
            free_first_mulligan: false,
            declared: Vec::new(),
        };

        assert!(
            !legal_actions_for_viewer(&state, PlayerId(0)).0.is_empty(),
            "MulliganDecision must offer Keep/Mulligan"
        );
        assert!(
            stuck_decision_diagnostic(&state).is_none(),
            "a normal MulliganDecision must not be flagged stuck"
        );
    }

    /// False-positive sweep (CR 601.2c): a normal `TargetSelection` step that
    /// presents at least one legal target offers a `ChooseTarget` action, so the
    /// detector must not fire. Exercises the resolution-time decision class (as
    /// opposed to the priority / mulligan classes covered above).
    #[test]
    fn stuck_diagnostic_none_on_normal_target_selection() {
        let mut state = setup_priority();
        // A creature on the battlefield to serve as the single legal target.
        let creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let target = crate::types::ability::TargetRef::Object(creature);
        set_dummy_pending_cast(&mut state);
        let pending_cast = state.pending_cast.clone().unwrap();
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast,
            target_slots: vec![crate::types::game_state::TargetSelectionSlot {
                legal_targets: vec![target.clone()],
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: vec![target],
                repair: None,
            },
        };

        assert!(
            !legal_actions_for_viewer(&state, PlayerId(0)).0.is_empty(),
            "TargetSelection with a legal target must offer ChooseTarget"
        );
        assert!(
            stuck_decision_diagnostic(&state).is_none(),
            "a normal TargetSelection decision must not be flagged stuck"
        );
    }

    #[test]
    fn target_selection_legal_actions_use_current_targets_with_reducer_validation() {
        let mut state = setup_priority();
        let targets: Vec<TargetRef> = (0..25)
            .map(|i| {
                let creature = create_object(
                    &mut state,
                    CardId(100 + i),
                    PlayerId(0),
                    format!("Target {i}"),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&creature)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Creature);
                TargetRef::Object(creature)
            })
            .collect();

        set_dummy_pending_cast(&mut state);
        let pending_cast = state.pending_cast.clone().unwrap();
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast,
            target_slots: vec![
                crate::types::game_state::TargetSelectionSlot {
                    legal_targets: targets.clone(),
                    optional: true,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                },
                crate::types::game_state::TargetSelectionSlot {
                    legal_targets: vec![targets[0].clone()],
                    optional: true,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                },
            ],
            mode_labels: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: targets,
                repair: None,
            },
        };

        let (actions, spell_costs, grouped) = legal_actions_full(&state);

        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action, GameAction::ChooseTarget { target: Some(_) }))
                .count(),
            25
        );
        assert!(actions.contains(&GameAction::ChooseTarget { target: None }));
        assert_eq!(actions.len(), 27);
        assert!(actions.contains(&GameAction::CancelCast));
        assert!(spell_costs.is_empty());
        assert!(grouped.is_empty());
        assert!(actions
            .iter()
            .any(|action| matches!(action, GameAction::ChooseTarget { target: None })));
    }

    #[test]
    fn legal_actions_priority_cast_probe_reuses_one_flushed_state_and_one_auto_tap_cache() {
        use crate::types::mana::ManaCostShard;
        use crate::types::phase::Phase;

        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;

        for i in 0..3 {
            create_land(&mut state, &format!("Island {i}"), &["Island"]);
        }

        let mut spell_ids = Vec::new();
        for i in 0..3 {
            let spell = create_object(
                &mut state,
                CardId(4000 + i),
                PlayerId(0),
                format!("Blue Spell {i}"),
                Zone::Hand,
            );
            {
                let obj = state.objects.get_mut(&spell).unwrap();
                obj.card_types.core_types.push(CoreType::Sorcery);
                obj.mana_cost = ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 0,
                };
                Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                ));
            }
            spell_ids.push(spell);
        }

        crate::game::perf_counters::reset();
        let (actions, _spell_costs, _grouped) = legal_actions_full(&state);
        let counters = crate::game::perf_counters::snapshot();

        for spell in &spell_ids {
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if object_id == spell)),
                "priority legal actions must include each castable spell"
            );
        }
        assert_eq!(counters.priority_cast_probe_builds, 1);
        assert_eq!(counters.auto_tap_source_cache_builds, 1);
        assert!(
            counters.cached_auto_tap_source_reuses >= spell_ids.len() as u64,
            "expected at least one cached auto-tap source reuse per cast probe, got {:?}",
            counters
        );
    }

    #[test]
    fn offer_side_auto_payment_phase_accounting_has_exact_clone_ownership() {
        use crate::types::game_state::CastPaymentMode;
        use crate::types::mana::ManaCostShard;

        const N: u64 = 6;
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;

        let victim = create_object(
            &mut state,
            CardId(80_000),
            PlayerId(1),
            "Offer Probe Victim".to_string(),
            Zone::Battlefield,
        );
        {
            let object = state.objects.get_mut(&victim).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
        }

        let source = create_object(
            &mut state,
            CardId(80_001),
            PlayerId(0),
            "Choice-Bearing Offer Probe Source".to_string(),
            Zone::Battlefield,
        );
        let interactive_mana = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Black],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }]),
            )),
        });
        {
            let object = state.objects.get_mut(&source).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            Arc::make_mut(&mut object.abilities).push(interactive_mana.clone());
            Arc::make_mut(&mut object.base_abilities).push(interactive_mana);
            object.summoning_sick = false;
        }
        create_object(
            &mut state,
            CardId(80_002),
            PlayerId(0),
            "Offer Probe Fodder".to_string(),
            Zone::Graveyard,
        );

        let mut spell_ids = Vec::new();
        for index in 0..N {
            let spell = create_object(
                &mut state,
                CardId(80_100 + index),
                PlayerId(0),
                format!("Offer Probe Spell {index}"),
                Zone::Hand,
            );
            let definition = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Destroy {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    cant_regenerate: false,
                },
            );
            {
                let object = state.objects.get_mut(&spell).unwrap();
                object.card_types.core_types.push(CoreType::Instant);
                object.base_card_types = object.card_types.clone();
                object.mana_cost = ManaCost::Cost {
                    shards: vec![ManaCostShard::Black],
                    generic: 0,
                };
                Arc::make_mut(&mut object.abilities).push(definition.clone());
                Arc::make_mut(&mut object.base_abilities).push(definition);
            }
            spell_ids.push(spell);
        }

        let probe = crate::game::casting::PriorityCastProbe::new(&state, PlayerId(0));
        crate::game::perf_counters::reset();
        let generated = {
            let _phase = crate::game::perf_counters::LegalityClonePhaseGuard::enter(
                crate::game::perf_counters::LegalityClonePhase::Generation,
            );
            super::candidate_actions_with_probe(&state, Some(&probe))
        };
        let generation = crate::game::perf_counters::snapshot();
        let g = generation.generation_state_clones;
        let g_w = generation.generation_auto_payment_wrapper_calls;
        assert_eq!(
            generated
                .iter()
                .filter(|candidate| matches!(candidate.action, GameAction::CastSpell { .. }))
                .count(),
            N as usize
        );
        assert_eq!(
            generated
                .iter()
                .filter(|candidate| candidate.action == GameAction::PassPriority)
                .count(),
            1
        );
        assert!(!generated
            .iter()
            .any(|candidate| candidate.action.is_mana_ability()));

        let strict_candidate = generated
            .iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::CastSpell { object_id, .. } if object_id == spell_ids[0]
                )
            })
            .expect("generation baseline must contain the first cast")
            .clone();
        crate::game::perf_counters::reset();
        crate::game::perf_counters::reset_targeted_offer_witness_counters();
        assert!(
            super::FilterPipeline::default_pipeline().accepts_with_probe(
                &state,
                &strict_candidate,
                Some(&probe),
            ),
            "#9812: the isolated strict candidate fails at the post-origin Auto payer, \
             and the bounded reducer witness completes it through the choice-bearing source"
        );
        let strict_witness = crate::game::perf_counters::targeted_offer_witness_snapshot();
        assert_eq!(
            (strict_witness.calls, strict_witness.completed),
            (1, 1),
            "reach: the strict candidate is accepted by the witness, not by a deferral"
        );
        let strict_baseline = crate::game::perf_counters::snapshot();
        assert_eq!(
            strict_baseline.strict_fast_path_auto_payment_wrapper_calls,
            2
        );
        let strict_mana_readiness_clones =
            strict_baseline.strict_fast_path_mana_readiness_state_clones;
        assert_eq!(strict_mana_readiness_clones, 2);
        assert_eq!(strict_baseline.strict_fast_path_state_clones, 4);
        assert_eq!(
            strict_baseline.strict_fast_path_state_clones,
            strict_baseline.strict_fast_path_auto_payment_wrapper_calls
                + strict_baseline.strict_fast_path_mana_readiness_state_clones,
            "strict clones must have exactly one of the two named owners"
        );
        let strict_clones_per_cast = strict_baseline.strict_fast_path_state_clones;

        crate::game::perf_counters::reset();
        let grouped_baseline = {
            let _phase = crate::game::perf_counters::LegalityClonePhaseGuard::enter(
                crate::game::perf_counters::LegalityClonePhase::GroupedManaReadiness,
            );
            super::activatable_object_mana_actions(&state)
        };
        let grouped = crate::game::perf_counters::snapshot();
        let r = grouped.grouped_mana_readiness_state_clones;
        assert_eq!(r, 1);
        assert!(grouped_baseline.iter().any(|action| matches!(
            action,
            GameAction::ActivateAbility { source_id, .. } if *source_id == source
        )));

        let first_action = GameAction::CastSpell {
            object_id: spell_ids[0],
            card_id: state.objects[&spell_ids[0]].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        let mut scratch = state.clone();
        apply_as_current(&mut scratch, first_action)
            .expect("the broad cast must reach target selection in scratch");
        let pending = scratch
            .waiting_for
            .pending_cast_ref()
            .expect("target selection carries the pending cast")
            .clone();
        crate::game::perf_counters::reset();
        assert!(
            !crate::game::casting::can_pay_pending_cast_after_auto_tap_in_scratch(
                &mut scratch,
                &pending
            )
        );
        let core = crate::game::perf_counters::snapshot();
        assert_eq!(core.post_apply_auto_payment_core_calls, 1);
        assert_eq!(core.post_apply_uncached_source_collections, 1);
        assert_eq!(core.post_apply_auto_payment_core_state_clones, 0);

        let mut zero_residual_scratch = state.clone();
        let mut zero_residual_pending = pending.clone();
        zero_residual_pending.cost = ManaCost::zero();
        crate::game::perf_counters::reset();
        assert!(
            crate::game::casting::can_pay_pending_cast_after_auto_tap_in_scratch(
                &mut zero_residual_scratch,
                &zero_residual_pending,
            )
        );
        let zero_residual = crate::game::perf_counters::snapshot();
        assert_eq!(zero_residual.post_apply_auto_payment_core_calls, 1);
        assert_eq!(zero_residual.post_apply_uncached_source_collections, 0);
        assert_eq!(zero_residual.post_apply_auto_payment_core_state_clones, 0);

        let before = serde_json::to_value(&state).expect("fixture must serialize");
        crate::game::perf_counters::reset();
        crate::game::perf_counters::reset_targeted_offer_witness_counters();
        let (actions, _, grouped_actions) = legal_actions_full(&state);
        let counters = crate::game::perf_counters::snapshot();
        let witness = crate::game::perf_counters::targeted_offer_witness_snapshot();
        let s_w = counters.strict_fast_path_auto_payment_wrapper_calls;
        let s = N * strict_clones_per_cast;

        assert_eq!(counters.generation_state_clones, g);
        assert_eq!(counters.generation_auto_payment_wrapper_calls, g_w);
        assert_eq!(counters.strict_fast_path_state_clones, s);
        assert_eq!(s_w, 2 * N);
        assert_eq!(
            counters.strict_fast_path_mana_readiness_state_clones,
            N * strict_mana_readiness_clones
        );
        assert_eq!(
            counters.strict_fast_path_state_clones,
            counters.strict_fast_path_auto_payment_wrapper_calls
                + counters.strict_fast_path_mana_readiness_state_clones,
            "the full strict path must preserve the fixed owner composition"
        );
        assert_eq!(
            counters.raw_validation_state_clones, N,
            "each cast reaches the fallback simulation; the mana activation uses its \
             structural fast path"
        );
        assert_eq!(counters.grouped_mana_readiness_state_clones, r);
        assert!(grouped_actions.get(&source).is_some_and(|actions| {
            actions.iter().any(|action| {
                matches!(
                    action,
                    GameAction::ActivateAbility { source_id, .. } if *source_id == source
                )
            })
        }));
        assert_eq!(counters.priority_cast_probe_state_clones, 1);
        assert_eq!(counters.priority_cast_probe_builds, 1);
        assert_eq!(counters.auto_tap_source_cache_builds, 1);
        assert_eq!(
            counters.auto_payment_borrowed_wrapper_calls,
            counters.auto_payment_owned_state_clones
        );
        // #9812: each witness run drives the real reducer, which consults the
        // Auto-payment probe itself (measured: twice per run on this board).
        assert_eq!(witness.auto_payment_wrapper_calls, 2 * N);
        assert_eq!(
            counters.auto_payment_borrowed_wrapper_calls,
            g_w + s_w + witness.auto_payment_wrapper_calls
        );
        assert_eq!(counters.post_apply_auto_payment_core_calls, N);
        assert_eq!(counters.post_apply_auto_payment_core_state_clones, 0);
        assert_eq!(counters.post_apply_uncached_source_collections, N);
        // The mana activation is accepted by its structural fast path, so only
        // the N spell candidates reach fallback simulation.
        let expected_raw_validation_clones = N;
        let expected_priority_probe_state_clones = 1;
        let total = counters.generation_state_clones
            + counters.strict_fast_path_state_clones
            + counters.raw_validation_state_clones
            + counters.grouped_mana_readiness_state_clones
            + counters.priority_cast_probe_state_clones
            + counters.post_apply_auto_payment_core_state_clones;
        assert_eq!(
            total,
            g + s + expected_raw_validation_clones + r + expected_priority_probe_state_clones
        );
        assert_eq!(
            (witness.calls, witness.completed),
            (N, N),
            "#9812: each strict cast is certified by its own bounded witness run"
        );
        assert!(
            witness.reducer_attempts
                <= N * super::payment_continuation::TARGETED_CAST_OFFER_MAX_REDUCER_ATTEMPTS as u64
        );
        assert!(spell_ids.iter().all(|spell| actions.iter().any(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if object_id == spell)
        })));
        assert!(actions.contains(&GameAction::PassPriority));
        assert_eq!(
            serde_json::to_value(&state).expect("live fixture must serialize"),
            before
        );
    }

    #[test]
    fn target_selection_legal_actions_do_not_fall_back_to_stale_slot_targets() {
        let mut state = setup_priority();
        let target = TargetRef::Object(create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Stale Target".to_string(),
            Zone::Battlefield,
        ));

        set_dummy_pending_cast(&mut state);
        let pending_cast = state.pending_cast.clone().unwrap();
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast,
            target_slots: vec![
                crate::types::game_state::TargetSelectionSlot {
                    legal_targets: vec![target.clone()],
                    optional: true,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                },
                crate::types::game_state::TargetSelectionSlot {
                    legal_targets: vec![target.clone()],
                    optional: true,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                },
            ],
            mode_labels: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: Vec::new(),
                repair: None,
            },
        };

        let (actions, _spell_costs, _grouped) = legal_actions_full(&state);

        assert!(actions.contains(&GameAction::ChooseTarget { target: None }));
        assert!(actions.contains(&GameAction::CancelCast));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, GameAction::ChooseTarget { target: Some(_) })),
            "stale slot targets must not be reissued"
        );
    }

    /// False-positive sweep (CR 103.5 / TL:R 906.6a): the simultaneous
    /// bottom-cards flows (a `MulliganDecision` entry mid-`BottomCards`, and
    /// `OpeningHandBottomCards`) always offer each pending player a
    /// `SelectCards` action, so the detector must not fire. The pending player
    /// is given enough hand cards to satisfy the owed bottom `count`.
    #[test]
    fn stuck_diagnostic_none_on_normal_bottom_cards() {
        use crate::types::game_state::{MulliganBottomEntry, OpeningHandBottomReason};

        for waiting_for in [
            WaitingFor::MulliganDecision {
                pending: vec![MulliganDecisionEntry {
                    free_reveals_taken: 0,
                    player: PlayerId(0),
                    mulligan_count: 1,
                    phase: MulliganDecisionPhase::BottomCards {
                        count: 1,
                        then: PendingMulliganAction::Keep,
                    },
                }],
                free_first_mulligan: false,
                declared: Vec::new(),
            },
            WaitingFor::OpeningHandBottomCards {
                pending: vec![MulliganBottomEntry {
                    player: PlayerId(0),
                    count: 1,
                }],
                reason: OpeningHandBottomReason::TinyLeadersMultiCommander,
            },
        ] {
            let mut state = GameState::new_two_player(42);
            // Two cards in hand so the owed single-card bottom is satisfiable.
            for _ in 0..2 {
                create_object(
                    &mut state,
                    CardId(9),
                    PlayerId(0),
                    "Forest".to_string(),
                    Zone::Hand,
                );
            }
            state.waiting_for = waiting_for;

            assert!(
                !legal_actions_for_viewer(&state, PlayerId(0)).0.is_empty(),
                "{} must offer SelectCards",
                state.waiting_for.variant_name()
            );
            assert!(
                stuck_decision_diagnostic(&state).is_none(),
                "a normal {} decision must not be flagged stuck",
                state.waiting_for.variant_name()
            );
        }
    }

    /// Issue #3663 — Delve payment must not clone the full state once per
    /// graveyard card when validating legal actions.
    #[test]
    fn delve_payment_skips_state_clone_per_graveyard_candidate() {
        let mut state = setup_priority();
        for i in 0..25 {
            create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(0),
                format!("Graveyard Card {i}"),
                Zone::Graveyard,
            );
        }
        set_dummy_pending_cast(&mut state);
        let pending_spell = state
            .pending_cast
            .as_ref()
            .expect("dummy pending cast exists")
            .object_id;
        state
            .objects
            .get_mut(&pending_spell)
            .expect("dummy spell exists")
            .keywords
            .push(Keyword::Delve);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: Some(ConvokeMode::Delve),
        };

        crate::game::perf_counters::reset();
        let candidates = validated_candidate_actions(&state);
        let delve_taps = candidates
            .iter()
            .filter(|c| matches!(c.action, GameAction::TapForConvoke { .. }))
            .count();
        assert!(
            delve_taps >= 25,
            "expected delve tap candidates for each graveyard card, got {delve_taps}"
        );
        let clones = crate::game::perf_counters::snapshot().state_clone_for_legality;
        assert!(
            clones < 5,
            "delve validation should not clone state per graveyard card (got {clones} clones)"
        );
    }

    /// Issue #4878: `validated_candidate_actions` must return candidates in the
    /// canonical `GameAction::cmp_stable` order, independent of the upstream
    /// enumeration order (which walks `state.objects`, an `im::HashMap`, in
    /// hash order — not sorted for this id set). Reverting the
    /// `sort_by(cmp_stable)` guard returns the candidates in that hash order,
    /// which differs from the canonical order below, flipping this assertion.
    #[test]
    fn validated_candidates_are_cmp_stable_sorted() {
        let mut state = setup_priority();
        // CR 305.2 + CR 505: land drop available in the precombat main phase so
        // each land in hand survives the simulation filter as a `PlayLand`.
        state.phase = Phase::PreCombatMain;
        state.lands_played_this_turn = 0;
        for _ in 0..10 {
            let id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Forest".to_string(),
                Zone::Hand,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }

        let actions: Vec<GameAction> = validated_candidate_actions(&state)
            .iter()
            .map(|c| c.action.clone())
            .collect();

        // Reach guard: the scenario must actually offer several distinct actions
        // (multiple `PlayLand` + `PassPriority`), otherwise a single-element list
        // would be trivially "sorted" and the assertion vacuous.
        assert!(
            actions.len() >= 3,
            "expected several candidate actions to canonicalize, got {}",
            actions.len()
        );

        // Canonical order: identical to an independent `cmp_stable` sort.
        let mut expected = actions.clone();
        expected.sort_by(|a, b| a.cmp_stable(b));
        assert_eq!(
            actions, expected,
            "validated_candidate_actions must emit cmp_stable-canonical order"
        );

        // Determinism: a second call over the same state yields the same order.
        let again: Vec<GameAction> = validated_candidate_actions(&state)
            .iter()
            .map(|c| c.action.clone())
            .collect();
        assert_eq!(actions, again, "candidate order must be deterministic");
    }

    /// CR 117.3d: a matching priority yield for the top-of-stack trigger makes
    /// `auto_pass_recommended` return `true`, overriding the meaningful-action
    /// hold that would otherwise keep the window open. Reverting the yield short-
    /// circuit flips this back to `false`.
    #[test]
    fn auto_pass_recommended_true_for_yielded_top() {
        let mut state = setup_priority();
        // Opponent-controlled token trigger on top of the stack.
        let source = ObjectId(500);
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(1),
        );
        ability.set_test_trigger_source_recursive(2, CardId(77));
        state.stack.push_back(StackEntry {
            id: ObjectId(600),
            source_id: source,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Token".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        // A meaningful action keeps auto-pass OFF absent a yield (reach-guard:
        // proves the yield is what flips the result).
        let actions = vec![GameAction::PlayLand {
            object_id: ObjectId(700),
            card_id: CardId(1),
        }];
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "without a yield, a meaningful action must keep the window open"
        );

        state.add_priority_yield(
            PlayerId(0),
            crate::types::game_state::YieldTarget::AllCopies {
                card_id: CardId(77),
                trigger_description: None,
            },
        );
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "CR 117.3d: a matching yield overrides the meaningful-action hold"
        );
    }

    /// CR 117.1 + CR 117.3d: the recommendation's standing rungs are the shared
    /// authority's verdict. `Granted` recommends a pass and `Withheld` refuses
    /// one whatever the player could do; `Undecided` leaves the window to the
    /// meaningful-action ladder below.
    #[test]
    fn auto_pass_recommendation_takes_the_standing_rungs_from_the_shared_authority() {
        let trigger_top = |controller: PlayerId| {
            let mut state = setup_priority();
            let source = ObjectId(500);
            let mut ability = ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                source,
                controller,
            );
            ability.set_test_trigger_source_recursive(2, CardId(77));
            state.stack.push_back(StackEntry {
                id: ObjectId(600),
                source_id: source,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: None,
                    description: None,
                    source_name: "Token".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
            state
        };
        let own_top = trigger_top(PlayerId(0));
        let mut yielded_opponent_top = trigger_top(PlayerId(1));
        yielded_opponent_top.add_priority_yield(
            PlayerId(0),
            crate::types::game_state::YieldTarget::AllCopies {
                card_id: CardId(77),
                trigger_description: None,
            },
        );
        let opponent_top = trigger_top(PlayerId(1));
        let mut full_control_own_top = trigger_top(PlayerId(0));
        full_control_own_top
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::FullControl);

        let meaningful = vec![GameAction::PlayLand {
            object_id: ObjectId(700),
            card_id: CardId(1),
        }];
        let pass_only = vec![GameAction::PassPriority];
        for (label, state, verdict) in [
            ("own top", own_top, StandingPriorityPass::Granted),
            (
                "yielded opponent top",
                yielded_opponent_top,
                StandingPriorityPass::Granted,
            ),
            // Reach guard: the ladder below the standing rungs still runs.
            (
                "opponent top",
                opponent_top,
                StandingPriorityPass::Undecided,
            ),
            (
                "Full Control own top",
                full_control_own_top,
                StandingPriorityPass::Withheld,
            ),
        ] {
            assert_eq!(
                standing_priority_pass(&state, PlayerId(0), state.stack.back()),
                verdict,
                "{label}"
            );
            let expected = match verdict {
                StandingPriorityPass::Granted => (true, true),
                StandingPriorityPass::Withheld | StandingPriorityPass::Held => (false, false),
                StandingPriorityPass::Undecided => (false, true),
            };
            assert_eq!(
                (
                    super::auto_pass_recommended(&state, &meaningful),
                    super::auto_pass_recommended(&state, &pass_only),
                ),
                expected,
                "{label}"
            );
        }
    }

    /// State-shape tests for the engine-owned phase-stop gate migrated out of the
    /// frontend (Step 5). `auto_passes_initial_priority_by_default` returns true on
    /// an own-turn Upkeep with an empty stack, which is the downstream `true` these
    /// tests reach absent the phase-stop gate — so the gate's `false` is never
    /// vacuous.
    #[test]
    fn auto_pass_recommended_false_on_empty_stack_phase_stop() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        let actions = vec![GameAction::PassPriority];

        // Reach-guard: without any stop, the own-turn upkeep window auto-passes.
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "reach-guard: empty-stack own-turn upkeep recommends auto-pass absent a stop"
        );

        // With an AllTurns stop on the current phase, the new gate refuses.
        state.phase_stops.insert(
            PlayerId(0),
            vec![PhaseStop {
                phase: Phase::Upkeep,
                scope: PhaseStopScope::AllTurns,
            }],
        );
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "empty stack + phase stop on the current phase must never auto-pass"
        );
    }

    #[test]
    fn auto_pass_recommended_true_when_phase_not_stopped() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        // Stop configured on a DIFFERENT phase → this branch does not gate.
        state.phase_stops.insert(
            PlayerId(0),
            vec![PhaseStop {
                phase: Phase::End,
                scope: PhaseStopScope::AllTurns,
            }],
        );
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "a stop on an unrelated phase must not gate the current phase"
        );
    }

    #[test]
    fn auto_pass_recommended_true_when_stack_nonempty_despite_stop() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        // A phase stop on the current phase, but the stack is NON-empty: the new
        // gate is empty-stack-only (disjoint from the CR 117.3d yield short-circuit
        // below), so it must not fire here. Reverting the `is_empty()` guard flips
        // this to `false`.
        state.stack.push_back(StackEntry {
            id: ObjectId(600),
            source_id: ObjectId(600),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.phase_stops.insert(
            PlayerId(0),
            vec![PhaseStop {
                phase: Phase::Upkeep,
                scope: PhaseStopScope::AllTurns,
            }],
        );
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "the empty-stack-only phase-stop gate must not fire while the stack is non-empty"
        );
    }

    #[test]
    fn auto_pass_recommended_phase_stop_per_player_isolation() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        // Stop belongs to player 1; the priority seat is player 0 → the gate must
        // not fire for player 0.
        state.phase_stops.insert(
            PlayerId(1),
            vec![PhaseStop {
                phase: Phase::Upkeep,
                scope: PhaseStopScope::AllTurns,
            }],
        );
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "player 1's phase stop must not gate player 0's auto-pass"
        );
    }

    /// Creates a battlefield permanent controlled by P0 carrying a single
    /// non-mana activated ability, so `ActivateAbility { source_id, 0 }` is a
    /// meaningful flat priority action for the auto-pass classifier.
    fn create_nonmana_activated_source(state: &mut GameState) -> ObjectId {
        let src = create_object(
            state,
            CardId(2),
            PlayerId(0),
            "Pinger".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&src).unwrap();
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )
            .cost(AbilityCost::Tap),
        );
        src
    }

    /// G3 (hoist): on your own turn, with your own spell on top of the stack AND
    /// a feasibly castable instant in hand, auto-pass fires — the hoisted own-top
    /// rung now outranks the own-turn castability HOLD. Before the hoist the
    /// rung-9 castability check returned `false` (HOLD); reverting the hoist flips
    /// this assertion back to `false`.
    #[test]
    fn auto_pass_true_for_own_spell_on_top_despite_castable_instant() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::ManaCostShard;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Bolt", true, "Draw a card.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            });

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P0;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
            state.stack.push_back(StackEntry {
                id: ObjectId(900),
                source_id: ObjectId(901),
                controller: P0,
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        // Reach-guard: the {G} instant is genuinely castable, so absent the hoist
        // the own-turn castability rung would HOLD (return false). This is exactly
        // the false-HOLD the hoist fixes — the assertion below cannot pass
        // vacuously.
        assert!(
            super::has_feasibly_castable_spell(runner.state(), P0, None),
            "precondition: the {{G}} instant is feasibly castable — the castability rung would otherwise hold"
        );
        assert!(
            super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "G3 hoist: own spell on top outranks the castability hold → auto-pass fires"
        );
    }

    /// G3 (MTGA parity): on an OPPONENT's turn, your own instant just cast and on
    /// top of the stack auto-passes even though you still hold another castable
    /// instant — the hoisted own-top rung outranks the opponent-turn castability
    /// HOLD. Reverting the hoist flips this to `false` (rung-7 castability holds).
    #[test]
    fn auto_pass_true_for_own_instant_on_top_opponents_turn() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::ManaCostShard;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Bolt", true, "Draw a card.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            });

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
            // Your own instant already on the stack (controller P0).
            state.stack.push_back(StackEntry {
                id: ObjectId(900),
                source_id: ObjectId(901),
                controller: P0,
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        // Reach-guard: another castable instant remains in hand, so rung-7
        // opponent-turn castability WOULD hold absent the hoist.
        assert!(
            super::has_feasibly_castable_spell(runner.state(), P0, None),
            "precondition: a second {{G}} instant is feasibly castable"
        );
        assert!(
            super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "G3 hoist (MTGA parity): own instant on top auto-passes even on the opponent's turn"
        );
    }

    /// G3 negative (reach-guarded): an OPPONENT's spell on top of the stack must
    /// still HOLD when you have a castable instant — the hoisted own-top rung only
    /// fires for objects YOU control, never for an opponent's. The castable-spell
    /// precondition proves the hold routes through the castability rung.
    #[test]
    fn auto_pass_false_for_opponent_spell_on_top_with_castable_instant() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::ManaCostShard;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Bolt", true, "Draw a card.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            });

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
            // OPPONENT's spell on top (controller P1).
            state.stack.push_back(StackEntry {
                id: ObjectId(900),
                source_id: ObjectId(901),
                controller: P1,
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        // Reach-guard: the instant is feasibly castable, so the `false` below is
        // the castability HOLD firing — proving the hoisted own-top rung did NOT
        // fire for an opponent-controlled top-of-stack object.
        assert!(
            super::has_feasibly_castable_spell(runner.state(), P0, None),
            "precondition: the {{G}} instant is feasibly castable"
        );
        assert!(
            !super::auto_pass_recommended(
                runner.state(),
                &super::flat_priority_actions(runner.state())
            ),
            "opponent spell on top → still hold to respond (own-top rung must not fire for opponent objects)"
        );
    }

    /// G3 negative (reach-guarded): an opponent's spell on top plus a meaningful
    /// flat action HOLDS. The reach-guard proves that, absent the meaningful
    /// action, the same state auto-passes — so the hold is the meaningful action,
    /// and the hoisted own-top rung correctly did not fire for the opponent spell.
    #[test]
    fn auto_pass_false_for_opponent_spell_on_top_with_meaningful_action() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        state.stack.push_back(StackEntry {
            id: ObjectId(600),
            source_id: ObjectId(601),
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let src = create_nonmana_activated_source(&mut state);
        let actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: src,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];

        // Reach-guard: with only PassPriority the window auto-passes (the own-top
        // rung does not fire for the opponent's spell), so the hold below is
        // attributable to the meaningful action, not an upstream short-circuit.
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "reach-guard: opponent spell on top with no meaningful action → auto-pass"
        );
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "opponent spell on top + meaningful action → hold"
        );
    }

    /// G3 (hoist, meaningful-ability variant): on your own turn with your own
    /// spell on top of the stack AND a meaningful non-mana activated ability
    /// available, auto-pass fires — the own-top standing pass
    /// (`priority::standing_priority_pass`) outranks the meaningful-action hold
    /// below (accepted MTGA parity). The reach-guard
    /// (same state/actions, EMPTY stack) proves the ability genuinely HOLDS the
    /// window absent an own-top entry, so the flip is non-vacuous: it is the
    /// presence of the own object on top that turns the hold into a pass. This
    /// covers the own-top rung for the meaningful-activated-ability input class
    /// (the existing `..._despite_castable_instant` / `..._own_instant_on_top_*`
    /// tests cover the rung-order-vs-castability delta); deleting or making the
    /// own-top rung unreachable for this input flips the main assertion to false.
    #[test]
    fn auto_pass_true_for_own_spell_on_top_despite_meaningful_ability() {
        let mut state = setup_priority();
        state.phase = Phase::PreCombatMain;
        let src = create_nonmana_activated_source(&mut state);
        let actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: src,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];

        // Reach-guard: with an EMPTY stack the meaningful activated ability
        // genuinely HOLDS the window (the meaningful-action hold) — auto-pass does
        // NOT fire. This proves the flip below is caused by the own-top entry, not
        // an upstream short-circuit.
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "reach-guard: own turn + meaningful activated ability, empty stack → hold"
        );

        // Own spell on top of the stack: the own-top standing pass
        // (`priority::standing_priority_pass`) flips that hold to a PASS,
        // outranking the meaningful-action hold below.
        state.stack.push_back(StackEntry {
            id: ObjectId(900),
            source_id: ObjectId(901),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "G3 hoist: own spell on top outranks the meaningful-action hold → auto-pass fires"
        );
    }

    /// G2 (gate): a meaningful NON-cast flat action at your OWN upkeep now HOLDS
    /// instead of fast-passing, while a merely-castable instant keeps auto-passing
    /// (MTGA parity). Before the gate the bare
    /// `auto_passes_initial_priority_by_default` fast path returned `true`
    /// unconditionally; the `!flat_actions_have_meaningful_noncast_priority` gate
    /// flips the activated-ability case to `false`. The `CastSpell` control
    /// assertion proves the noncast predicate's `CastSpell => false` arm — it
    /// flips to `false` if the gate is (wrongly) switched to the broad
    /// `flat_actions_have_meaningful_priority` primitive.
    #[test]
    fn auto_pass_false_for_meaningful_noncast_action_on_own_upkeep() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        let src = create_nonmana_activated_source(&mut state);
        let hold_actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: src,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];
        let cast_actions = vec![
            GameAction::PassPriority,
            GameAction::CastSpell {
                object_id: ObjectId(10),
                card_id: CardId(10),
                targets: Vec::new(),
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];

        // Reach-guard: absent any meaningful action this own-upkeep window
        // fast-passes through the gated rung — proving the window really is the
        // gated fast path and the meaningful action is what now holds it.
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "reach-guard: empty own-upkeep window fast-passes via the gated rung"
        );
        // Control: a merely-castable instant does NOT hold the upkeep window
        // (MTGA parity) — the noncast predicate excludes `CastSpell`.
        assert!(
            super::auto_pass_recommended(&state, &cast_actions),
            "G2: a merely-castable instant at own upkeep keeps auto-passing (CastSpell excluded)"
        );
        // Gap fix: a meaningful non-mana activated ability HOLDS.
        assert!(
            !super::auto_pass_recommended(&state, &hold_actions),
            "G2: a meaningful non-cast action at own upkeep now HOLDS instead of fast-passing"
        );
    }

    /// G2 (gate, negative route-guard, REV3): a bare own upkeep whose only flat
    /// action is Pass — with a standalone (grouped-only) mana source on the
    /// battlefield — still fast-passes, and does so THROUGH the gated fast path.
    /// The route-guards prove both gate predicates hold and no meaningful non-cast
    /// action is present, so the `true` is the gate's.
    #[test]
    fn auto_pass_true_for_bare_own_upkeep_via_gated_fast_path() {
        let mut state = setup_priority();
        state.phase = Phase::Upkeep;
        // A standalone mana source: activatable mana, but grouped-only (NOT in the
        // flat priority list) — mirrors production.
        let land = create_land(&mut state, "Forest", &["Forest"]);
        add_fixed_mana_ability(&mut state, land, ManaColor::Green);
        let actions = vec![GameAction::PassPriority];

        // Route-guards: the gate window is live, the flat list carries no
        // meaningful non-cast action, and a standalone mana source IS activatable
        // (grouped-only). Together these prove the gated fast path is the rung
        // that returns true.
        assert!(
            super::auto_passes_initial_priority_by_default(&state),
            "route-guard: empty-stack own upkeep is the fast-path window"
        );
        assert!(
            !super::flat_actions_have_meaningful_noncast_priority(&state, &actions),
            "route-guard: the flat list carries no meaningful non-cast action"
        );
        assert!(
            !super::activatable_object_mana_actions(&state).is_empty(),
            "route-guard: a standalone mana source IS activatable (grouped-only)"
        );
        assert!(
            super::auto_pass_recommended(&state, &actions),
            "G2: bare own upkeep with only a standalone mana source fast-passes via the gate"
        );
    }

    /// G2 (`on_own_turn` gate, REV2): a meaningful non-cast flat action on the
    /// OPPONENT's upkeep now HOLDS. The pre-Stage-2 bare fast path fast-passed any
    /// upkeep/draw window regardless of whose turn it was; gating on
    /// `on_own_turn` flips this to `false`. The reach-guard proves the
    /// meaningful action is the discriminator.
    #[test]
    fn auto_pass_false_for_meaningful_action_on_opponents_upkeep() {
        let mut state = setup_priority();
        state.active_player = PlayerId(1);
        state.phase = Phase::Upkeep;
        let src = create_nonmana_activated_source(&mut state);
        let actions = vec![
            GameAction::PassPriority,
            GameAction::ActivateAbility {
                source_id: src,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        ];

        // Reach-guard: with only PassPriority the opponent's upkeep window still
        // auto-passes, proving the meaningful action is what holds below.
        assert!(
            super::auto_pass_recommended(&state, &[GameAction::PassPriority]),
            "reach-guard: opponent's upkeep with no meaningful action → auto-pass"
        );
        assert!(
            !super::auto_pass_recommended(&state, &actions),
            "G2 on_own_turn: a meaningful action on the OPPONENT's upkeep now HOLDS"
        );
    }

    /// VM-9: `cheap_reject_candidate` must reject a duplicate-name outside-game
    /// selection under `SharesQualities { [Name], DoesNotShare }` and admit a
    /// distinct-name selection.
    #[test]
    fn cheap_reject_candidate_enforces_outside_game_selection_constraint() {
        use crate::types::ability::{
            Chooser, SearchSelectionConstraint, SharedQuality, SharedQualityRelation,
        };
        use crate::types::actions::OutsideGameSelection;
        use crate::types::card::CardFace;
        use crate::types::game_state::{
            OutsideGameChoiceEntry, OutsideGameChoiceSource, OutsideGameChoiceStage,
            OutsideGameSelectionMode,
        };

        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(1),
            choices: vec![
                OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::Sideboard {
                        sideboard_index: 0,
                        card: CardFace {
                            name: "Doom Blade".to_string(),
                            ..Default::default()
                        },
                    },
                    count: 4,
                    name: "Doom Blade".to_string(),
                    max_selectable: None,
                    conflict_keys: Vec::new(),
                },
                OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::Sideboard {
                        sideboard_index: 1,
                        card: CardFace {
                            name: "Dark Ritual".to_string(),
                            ..Default::default()
                        },
                    },
                    count: 1,
                    name: "Dark Ritual".to_string(),
                    max_selectable: None,
                    conflict_keys: Vec::new(),
                },
            ],
            count: 2,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::SharesQualities {
                qualities: vec![SharedQuality::Name],
                relation: SharedQualityRelation::DoesNotShare,
            },
            stage: OutsideGameChoiceStage::RevealForSubsetChoice {
                chooser: Chooser::Opponent,
                choose_count: 1,
            },
            selection_mode: OutsideGameSelectionMode::DifferentNames,
        };
        let dup = GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
            ],
        };
        let distinct = GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        };
        assert!(
            super::cheap_reject_candidate(&state, &dup),
            "duplicate-name selection must be rejected by cheap_reject_candidate"
        );
        assert!(
            !super::cheap_reject_candidate(&state, &distinct),
            "distinct-name selection must be admitted by cheap_reject_candidate"
        );
    }
}
