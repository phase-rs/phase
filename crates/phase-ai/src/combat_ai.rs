use engine::game::object_reads::Reader;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use engine::ai_support::{adversarial_swarm_witness, legal_actions, SwarmWitnessResult};
use engine::game::combat::{
    band_members, build_declare_attackers_waiting_for, can_block_pair,
    can_block_pair_with_precomputed, collect_block_restriction_statics,
    collect_blocker_allowed_statics, collect_blocker_restriction_statics,
    creatures_not_held_by_defender, declare_blockers_for_player, has_banding,
    has_bands_with_other_damage_assignment_group, min_blockers_required_from_precomputed,
    pending_combat_tax_is_affordable, tapped_status_bars_block,
    validate_block_declaration_for_apply, AttackTarget, BlockRestrictions, CombatTaxPosture,
};
use engine::game::combat_damage::combat_damage_amount;
use engine::game::commander::commander_lethal_headroom;
use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::functioning_abilities::active_trigger_definitions;
use engine::game::game_object::GameObject;
use engine::game::haunt::haunted_creature;
use engine::game::lethal_damage::{combat_lethal_damage_remaining, AssignedThisStep};
use engine::game::players;
use engine::game::replacement::{
    find_applicable_replacements, replace_event, replacement_registry, ReplacementResult,
};
use engine::game::triggers::{
    phase_trigger_scoped_to_turn_of, trigger_definition_functions_in_zone,
};
use engine::types::ability::{
    is_loyalty_ability_cost, AbilityCost, DamageKindFilter, OriginConstraint, PlayerFilter,
    StaticDefinition, TargetFilter, TargetRef, TriggerCondition, TriggerDefinition,
    ZoneChangeClause,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatTopology;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::statics::StaticMode;
use engine::types::token_spec::is_aura_subtype;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use engine::util::Deadline;

use crate::combat_group::{
    held_to_guard_crown, plan_group_attack, price_attack, AttackPrice, GroupAttackInput,
    MONARCH_CARD_VALUE,
};
use crate::config::{AiConfig, AiProfile, CombatEvModel, ExecutionMode};
use crate::damage_reflection::has_damage_reflection_to_controller;
use crate::eval::{creature_combat_value, evaluate_creature, threat_level, KeywordBonuses};
use crate::features::DeckFeatures;
use crate::manland;
use crate::projection::{project_to, projection_deadline, Projection, ProjectionHorizon};
use crate::session::AiSession;
use crate::zone_eval::available_mana;

/// Block-legality static slices collected once per combat decision and threaded
/// through the per-pair `can_block_pair` checks. Hoisting these out of the
/// O(battlefield²) attacker/blocker loops avoids re-walking the battlefield's
/// functioning statics for every candidate pair.
pub(crate) struct BlockLegalitySlices<'a> {
    blocker_restriction: Vec<(ObjectId, StaticDefinition)>,
    block_restriction: BlockRestrictions<'a>,
    blocker_allowed: Vec<(ObjectId, StaticDefinition)>,
    // CR 604.1: shadow block-lift existence gate (CR 509.1b/609.4/702.28b),
    // hoisted once so per-pair legality skips the O(N) CanBlockShadow sweep.
    can_block_shadow_exists: bool,
}

/// Engine-issued attack domain, the bounded root-comparison allowance, and the
/// search deadline.
/// Keeping these inputs together prevents callers from accidentally threading
/// aggregate targets without the per-attacker support that constrains them.
pub(crate) struct AttackTargetingContext<'a> {
    pub(crate) valid_attacker_ids: Option<&'a [ObjectId]>,
    pub(crate) valid_attack_targets: Option<&'a [AttackTarget]>,
    pub(crate) valid_attack_targets_by_attacker: Option<&'a HashMap<ObjectId, Vec<AttackTarget>>>,
    pub(crate) comparison_deadline: Option<Deadline>,
    /// The search's shared wall-clock deadline. It bounds the engine swarm
    /// witness's reducer replay, which no caller can interrupt;
    /// `Deadline::none()` when the caller has no budget.
    pub(crate) search_deadline: Deadline,
}

impl<'a> AttackTargetingContext<'a> {
    #[cfg(test)]
    fn unrestricted() -> Self {
        Self {
            valid_attacker_ids: None,
            valid_attack_targets: None,
            valid_attack_targets_by_attacker: None,
            comparison_deadline: Some(Deadline::none()),
            search_deadline: Deadline::none(),
        }
    }
}

impl<'a> BlockLegalitySlices<'a> {
    pub(crate) fn collect(state: &'a GameState) -> Self {
        Self {
            blocker_restriction: collect_blocker_restriction_statics(state),
            block_restriction: collect_block_restriction_statics(state),
            blocker_allowed: collect_blocker_allowed_statics(state),
            can_block_shadow_exists:
                engine::game::functioning_abilities::any_functioning_static_mode(state, |m| {
                    matches!(m, StaticMode::CanBlockShadow)
                }),
        }
    }

    /// CR 509.1a–b: per-pair block legality against the precomputed slices.
    pub(crate) fn can_block_pair(
        &self,
        state: &GameState,
        blocker_id: ObjectId,
        attacker_id: ObjectId,
    ) -> bool {
        can_block_pair_with_precomputed(
            state,
            blocker_id,
            attacker_id,
            &self.blocker_restriction,
            &self.block_restriction,
            &self.blocker_allowed,
            self.can_block_shadow_exists,
        )
    }

    /// CR 509.1b + CR 702.111b: which of `pool` could block `attacker_id`; empty when they are
    /// fewer than its minimum number of blockers.
    pub(crate) fn legal_blockers(
        &self,
        state: &GameState,
        pool: &[ObjectId],
        attacker_id: ObjectId,
    ) -> Vec<ObjectId> {
        let mut legal: Vec<ObjectId> = pool
            .iter()
            .copied()
            .filter(|&id| self.can_block_pair(state, id, attacker_id))
            .collect();
        let required = engine::game::combat::min_blockers_required_from_precomputed(
            state,
            attacker_id,
            &self.block_restriction,
        );
        if legal.len() < required as usize {
            legal.clear();
        }
        legal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CombatObjective {
    PushLethal,
    Stabilize,
    PreserveAdvantage,
    Race,
}

/// Whether the attacker heuristic may spend an opponent-turn projection on
/// crackback analysis, and the execution regime that projection runs under.
///
/// The regime travels with the permission so the two cannot drift: a caller
/// cannot enable lookahead without stating a regime, and a caller that disables
/// it never has to invent one (`search::deterministic_combat_choice` has no
/// `AiConfig` at all). Replaces a `combat_lookahead: bool` that could express
/// only half the decision.
///
/// Carries `ExecutionMode`, NOT a `Deadline`, deliberately: a `Deadline`
/// snapshots an absolute instant at construction, and this value is built as an
/// argument at `search::deterministic_choice` — before this function's opponent
/// enumeration, must-attack sweep, `adversarial_swarm_witness` reducer replay,
/// block-legality collection and per-candidate `defender_best_block` loop have
/// run. Anchoring the 15 ms budget there would let that prologue consume it and
/// silently disable CEDH crackback lookahead on a large board. The `Deadline` is
/// therefore constructed at the point of use, below.
#[derive(Debug, Clone, Copy)]
pub enum CombatLookahead {
    Disabled,
    Enabled { execution_mode: ExecutionMode },
}

impl CombatLookahead {
    /// `AiConfig::combat_lookahead` decides permission; `execution_mode` travels
    /// with it so the measurement carve-out reaches the projection. Only CEDH
    /// enables this today, but `cargo ai-gate --difficulty cedh` is a supported
    /// invocation, so the carve-out must hold here too.
    pub fn from_config(config: &AiConfig) -> Self {
        if config.combat_lookahead {
            Self::Enabled {
                execution_mode: config.execution_mode,
            }
        } else {
            Self::Disabled
        }
    }
}

fn emit_attack_trace(
    player: PlayerId,
    candidate_attackers: &[ObjectId],
    assignments: &[(ObjectId, AttackTarget)],
) {
    if !tracing::event_enabled!(target: "phase_ai::decision_trace", tracing::Level::DEBUG) {
        return;
    }
    let chosen: Vec<String> = assignments
        .iter()
        .map(|(attacker, target)| format!("{attacker:?}->{target:?}"))
        .collect();
    let rejected: Vec<ObjectId> = candidate_attackers
        .iter()
        .copied()
        .filter(|id| !assignments.iter().any(|(attacker, _)| attacker == id))
        .collect();
    tracing::debug!(
        target: "phase_ai::decision_trace",
        ai_player = player.0,
        combat_kind = "attack",
        chosen = ?chosen,
        rejected = ?rejected,
        "combat decision"
    );
}

fn emit_block_trace(
    player: PlayerId,
    candidate_blockers: &[ObjectId],
    assignments: &[(ObjectId, ObjectId)],
) {
    if !tracing::event_enabled!(target: "phase_ai::decision_trace", tracing::Level::DEBUG) {
        return;
    }
    let chosen: Vec<String> = assignments
        .iter()
        .map(|(blocker, attacker)| format!("{blocker:?}->{attacker:?}"))
        .collect();
    let rejected: Vec<ObjectId> = candidate_blockers
        .iter()
        .copied()
        .filter(|id| !assignments.iter().any(|(blocker, _)| blocker == id))
        .collect();
    tracing::debug!(
        target: "phase_ai::decision_trace",
        ai_player = player.0,
        combat_kind = "block",
        chosen = ?chosen,
        rejected = ?rejected,
        "combat decision"
    );
}

/// Choose which creatures to attack with and assign each to an opponent.
/// Returns `(ObjectId, AttackTarget)` pairs for per-creature targeting.
/// Strategy: evaluate threat per opponent, check for lethal on weakest,
/// then distribute remaining attackers toward highest-threat opponent.
pub fn choose_attackers_with_targets(
    state: &GameState,
    player: PlayerId,
) -> Vec<(ObjectId, AttackTarget)> {
    choose_attackers_with_targets_with_profile(
        state,
        player,
        &AiProfile::default(),
        CombatLookahead::Disabled,
        None,
        None,
        None,
    )
}

/// `None`-threat shim over [`choose_attackers_with_targets_with_profile_and_deadline_and_threat`]
/// for callers with no difficulty-gated threat profile (tests, the public
/// wrapper). Production combat goes through the `_and_threat` form so the
/// defender's trick risk is bounded by the difficulty's information boundary
/// (`search::build_ai_context_with_session`), never a parallel full-info source.
pub fn choose_attackers_with_targets_with_profile(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    lookahead: CombatLookahead,
    valid_attacker_ids: Option<&[ObjectId]>,
    valid_attack_targets: Option<&[AttackTarget]>,
    session: Option<&AiSession>,
) -> Vec<(ObjectId, AttackTarget)> {
    choose_attackers_with_targets_with_profile_and_deadline_and_threat(
        state,
        player,
        profile,
        lookahead,
        session,
        AttackTargetingContext {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker: None,
            comparison_deadline: Some(Deadline::none()),
            search_deadline: Deadline::none(),
        },
        None,
    )
}

/// The root combat path supplies its normalized shared deadline. Tests and
/// callers without a difficulty-bounded threat profile retain the prior path.
#[cfg(test)]
pub(crate) fn choose_attackers_with_targets_with_profile_and_deadline(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    lookahead: CombatLookahead,
    session: Option<&AiSession>,
    targeting: AttackTargetingContext<'_>,
) -> Vec<(ObjectId, AttackTarget)> {
    choose_attackers_with_targets_with_profile_and_deadline_and_threat(
        state, player, profile, lookahead, session, targeting, None,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)] // compatibility for focused EV tests
pub(crate) fn choose_attackers_with_targets_with_profile_and_threat(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    lookahead: CombatLookahead,
    valid_attacker_ids: Option<&[ObjectId]>,
    valid_attack_targets: Option<&[AttackTarget]>,
    session: Option<&AiSession>,
    opponent_threat: Option<&crate::threat_profile::ThreatProfile>,
) -> Vec<(ObjectId, AttackTarget)> {
    choose_attackers_with_targets_with_profile_and_deadline_and_threat(
        state,
        player,
        profile,
        lookahead,
        session,
        AttackTargetingContext {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker: None,
            comparison_deadline: Some(Deadline::none()),
            search_deadline: Deadline::none(),
        },
        opponent_threat,
    )
}

#[cfg(test)]
thread_local! {
    /// The deadline each engine swarm witness call runs under (the attack
    /// policy's `AttackTargetingContext::search_deadline`), in call order.
    /// `pub(crate)` so the quiescence test in `planner::tests` reads it.
    pub(crate) static SWARM_WITNESS_DEADLINES: std::cell::RefCell<Vec<Deadline>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The root combat path supplies its normalized shared deadline and its
/// difficulty-bounded threat profile. Lookahead callers pass no threat, which
/// retains their existing inexpensive heuristic.
#[allow(clippy::too_many_arguments)] // heuristic entry point; inputs are genuinely independent
pub(crate) fn choose_attackers_with_targets_with_profile_and_deadline_and_threat(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    lookahead: CombatLookahead,
    session: Option<&AiSession>,
    targeting: AttackTargetingContext<'_>,
    opponent_threat: Option<&crate::threat_profile::ThreatProfile>,
) -> Vec<(ObjectId, AttackTarget)> {
    let opponents = players::opponents(state, player);
    if opponents.is_empty() {
        return Vec::new();
    }

    // Use engine-provided valid attacker list when available; fall back to
    // local can_attack() for tests and hypothetical scenarios.
    let mut candidates: Vec<ObjectId> = if let Some(ids) = targeting.valid_attacker_ids {
        ids.to_vec()
    } else {
        state
            .battlefield
            .iter()
            .filter_map(|&id| {
                let obj = state.objects.get(&id)?;
                if obj.controller == player && can_attack(state, id) {
                    Some(id)
                } else {
                    None
                }
            })
            .collect()
    };
    // The engine accepts an empty declaration when no attacker is eligible.
    // Return before the free-for-all comparison's static/blocker/value setup:
    // a wide opposing board must not turn an empty legal choice into unbounded
    // comparison work.
    if candidates.is_empty() {
        return Vec::new();
    }
    // CR 508.1d / CR 701.15b: creatures with a live must-attack requirement
    // (goad, "attacks each combat if able", lure statics) MUST be declared as
    // attackers or the engine rejects the whole declaration. Partition them out
    // and union them back unconditionally — value heuristics only apply to the
    // free choices. `creature_must_attack` is the engine's single authority.
    // Loop-invariant hoist: the attackable-defender set depends only on `state`
    // (immutable during this filter), so compute it once instead of per creature
    // inside `creature_must_attack`. `attackable_defender_targets` is the COUNTED
    // form; `attacker_choice_sweeps_attackable_players_independent_of_goaded_count`
    // is revert-failing on this hoist.
    //
    // CR 506.3: the whole defender universe — players, planeswalkers, and
    // battles — so a requirement pointed at a planeswalker (Gideon Jura's "+2")
    // is recognized as mandatory here exactly like a player-directed lure.
    // Passing only the player subset would have made the AI omit a creature the
    // engine then rejects the declaration for.
    let attackable = engine::game::combat::attackable_defender_targets(state);
    let mandatory: Vec<ObjectId> = candidates
        .iter()
        .copied()
        .filter(|&id| {
            engine::game::combat::creature_must_attack_with_attackable_targets(
                state,
                id,
                &attackable,
            )
        })
        .collect();

    // CR 702.16e + CR 702.16j: a voluntary attacker whose every legal target is a
    // player preventing all of its damage (The One Ring, Teferi's Protection)
    // gains nothing by attacking, so it is not a candidate.
    candidates.retain(|&id| {
        mandatory.contains(&id) || attack_can_matter(state, &targeting, &attackable, id)
    });
    if candidates.is_empty() {
        return Vec::new();
    }
    // CR 702.16e + CR 702.16j: the per-attacker path chooses its one defender,
    // and reads lethal, only among opponents some candidate can damage; the
    // free-for-all comparison, which scores each defender separately, also
    // weighs opponents only an attack trigger pays off against. Blocker
    // grouping, crackback, and the stabilize read keep every opponent: a
    // protected player still blocks and still attacks back. With no such
    // opponent the candidates remain for non-player targets or attack
    // triggers, so the full list stands in.
    //
    // Star brief rule 2: both pools narrow to the living enemies first —
    // allies are attackable but never the win condition — then recompute over
    // the full opponent list when no enemy is damageable/worthwhile, and only
    // then fall back to today's `&opponents` stand-in. Outside Star the
    // tactical pool IS the opponent list, so the first computation is today's
    // and behavior is identical (one redundant recompute, empty-case only).
    let tactical = players::tactical_targets(state, player);
    let damageable = {
        let first = damageable_opponents(state, &tactical, &candidates);
        if first.is_empty() {
            damageable_opponents(state, &opponents, &candidates)
        } else {
            first
        }
    };
    let defender_pool: &[PlayerId] = if damageable.is_empty() {
        &opponents
    } else {
        &damageable
    };
    let worthwhile = {
        let first = attack_worthy_opponents(state, &tactical, &candidates);
        if first.is_empty() {
            attack_worthy_opponents(state, &opponents, &candidates)
        } else {
            first
        }
    };
    let comparison_pool: &[PlayerId] = if worthwhile.is_empty() {
        &opponents
    } else {
        &worthwhile
    };

    let comparison_enabled = targeting.comparison_deadline.is_some()
        && matches!(
            state.format_config.topology(),
            FormatTopology::IndividualSeats
        )
        && opponents.len() > 1;

    // This local budget covers comparison-specific setup as well as the charged
    // proposal loops. Start it before collecting static/blocker data, then pass
    // it through to the comparison for checks before value hoisting and work.
    let comparison_local_deadline = comparison_enabled
        .then(|| {
            targeting
                .comparison_deadline
                .and_then(|deadline| deadline.remaining().map(|_| Deadline::after(10)))
        })
        .flatten();

    // CR 508.1 / CR 509.1 / CR 510.1: promote only an exact lethal
    // declaration the engine has reducer-replayed against every bounded legal
    // defense. This precedes all value, objective, crackback, and redirection
    // policy gates: each would otherwise mutate the certified action.
    // Preserve the non-mandatory commander heuristic, but include every
    // must-attack creature before certification so the result cannot authorize
    // a later union.
    let alpha_candidates: Vec<ObjectId> = candidates
        .iter()
        .copied()
        .filter(|&id| {
            !state
                .objects
                .get(&id)
                .map(|object| object.is_commander)
                .unwrap_or(false)
        })
        .collect();
    let mut certified_candidates = alpha_candidates;
    for &id in &mandatory {
        if !certified_candidates.contains(&id) {
            certified_candidates.push(id);
        }
    }
    if state.players.len() == 2 && opponents.len() == 1 {
        let certified_attacks: Vec<_> = certified_candidates
            .iter()
            .map(|&id| (id, AttackTarget::Player(opponents[0])))
            .collect();
        let witness_deadline = targeting.search_deadline;
        #[cfg(test)]
        SWARM_WITNESS_DEADLINES.with_borrow_mut(|deadlines| deadlines.push(witness_deadline));
        if matches!(
            adversarial_swarm_witness(state, player, &certified_attacks, witness_deadline),
            SwarmWitnessResult::Certified(witness)
                if witness.is_lethal && witness.binds_declaration(state, &certified_attacks)
        ) {
            emit_attack_trace(player, &candidates, &certified_attacks);
            return certified_attacks;
        }
    }

    // Hoist the block-legality static slices once for the whole candidate sweep —
    // `defender_best_block` runs an O(blockers) `can_block_pair` filter per
    // candidate, so collecting these per call would re-walk the battlefield's
    // statics O(candidates × blockers) times.
    let slices = BlockLegalitySlices::collect(state);

    // Free-for-all comparison owns this single blocker grouping. It is reused for
    // admission, every proposal, and its one ordinary fallback selection.
    let blocker_groups =
        comparison_enabled.then(|| group_untapped_creature_blockers(state, player, &opponents));
    let mut damage = CombatDamageForecast::new(state);
    let expanded_choice = targeting.comparison_deadline.and_then(|deadline| {
        blocker_groups.as_ref().and_then(|blockers_by_controller| {
            expanded_multiplayer_choice(
                state,
                &mut damage,
                player,
                ExpandedComparisonInput {
                    profile,
                    opponents: comparison_pool,
                    all_opponents: &opponents,
                    candidates: &candidates,
                    mandatory: &mandatory,
                    slices: &slices,
                    blockers_by_controller,
                    valid_attack_targets: targeting.valid_attack_targets,
                    valid_attack_targets_by_attacker: targeting.valid_attack_targets_by_attacker,
                    shared_deadline: deadline,
                    local_deadline: comparison_local_deadline,
                },
            )
        })
    });
    let selected_defender = expanded_choice.as_ref().map(|choice| choice.defender);
    let opponent_blockers = if let Some(defender) = selected_defender {
        // The expanded choice's defender provenance includes an open board: a
        // missing group is that defender's empty blocker slice, not a reason to
        // reselect a legacy defender and borrow its blockers.
        blocker_groups
            .as_ref()
            .and_then(|groups| groups.get(&defender).cloned())
            .unwrap_or_default()
    } else {
        preferred_attack_opponent(state, player, defender_pool, &candidates)
            .map(|opponent| untapped_creature_blockers(state, opponent))
            .unwrap_or_default()
    };

    // A completed comparison is already a Race-scored, defender-specific
    // declaration. Keep that marker for crackback pruning; only fallback
    // selection needs the ordinary objective calculation.
    let (completed_attackers, mut joining) = expanded_choice
        .map(|choice| (choice.attackers, choice.joining))
        .unwrap_or_default();
    let objective = if completed_attackers.is_some() {
        CombatObjective::Race
    } else {
        let objective = determine_attack_objective(
            state,
            player,
            &opponents,
            &candidates,
            &opponent_blockers,
            profile,
        );
        // A raw lowest-life check is not a lethal certificate in a free-for-all.
        // The bounded comparison below accounts for the selected defender's blocks.
        if selected_defender.is_some() && matches!(objective, CombatObjective::PushLethal) {
            CombatObjective::Race
        } else {
            objective
        }
    };

    let evaluated_defender = selected_defender
        .or_else(|| preferred_attack_opponent(state, player, defender_pool, &candidates));
    let downside_weighted = matches!(profile.combat_ev_model, CombatEvModel::DownsideWeighted);
    let latent_blocker_bodies: Vec<GameObject> = if downside_weighted {
        evaluated_defender
            .map(|opponent| latent_blockers(state, opponent))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let my_open_mana = if downside_weighted {
        available_mana(state, player)
    } else {
        0
    };
    let defender_trick_risk_value = if downside_weighted {
        evaluated_defender
            .map(|opponent| defender_trick_risk(state, opponent, profile, opponent_threat))
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let off_clock = downside_weighted
        && matches!(objective, CombatObjective::PreserveAdvantage)
        && opponents
            .iter()
            .all(|&opponent| race_clock(state, opponent, player) >= OFF_CLOCK_TURNS);
    let pw_target_available = targeting.valid_attack_targets.is_some_and(|targets| {
        targets
            .iter()
            .any(|target| !matches!(target, AttackTarget::Player(_)))
    });

    // A completed proposal owns its exact voluntary declaration. `Some(empty)`
    // is an evaluated decline; only an inner `None` invokes the legacy fallback.
    #[cfg(test)]
    let comparison_completed = completed_attackers.is_some();
    let mut attacking_ids = completed_attackers.unwrap_or_else(|| {
        let mut selected = Vec::new();
        for &id in &candidates {
            if selected_defender.is_some()
                && targeting
                    .valid_attack_targets_by_attacker
                    .is_some_and(|targets_by_attacker| {
                        !targets_by_attacker.get(&id).is_some_and(|targets| {
                            targets.contains(&AttackTarget::Player(selected_defender.unwrap()))
                        })
                    })
            {
                continue;
            }
            let Some(obj) = state.objects.get(&id) else {
                continue;
            };
            let my_value = evaluate_creature(state, id);
            let my_power = assigned_damage(obj);
            let is_unblockable = has_cant_be_blocked(state, obj);
            let has_lifelink = obj.has_keyword(&Keyword::Lifelink);
            let is_commander = obj.is_commander;
            if is_unblockable {
                selected.push(id);
                continue;
            }
            let Ok(real_block) = defender_best_block(
                state,
                &mut damage,
                id,
                my_value,
                &opponent_blockers,
                &slices,
            ) else {
                continue;
            };
            let Ok(latent_block) = latent_defender_best_block(
                state,
                &mut damage,
                id,
                my_value,
                &latent_blocker_bodies,
            ) else {
                continue;
            };

            // `DownsideWeighted` deliberately runs its EV gate even with no
            // battlefield blocker: held-up mana can still represent flash bodies,
            // removal, or Fog. Basic retains its inexpensive open-board shortcut.
            if !downside_weighted && real_block.is_none() && latent_block.is_none() {
                selected.push(id);
                continue;
            }

            let should_attack = match profile.combat_ev_model {
                CombatEvModel::Basic => match real_block.as_ref() {
                    None => true,
                    Some(block) => should_attack_given_objective(
                        objective,
                        block.kills_blocker && block.attacker_survives,
                        block.kills_blocker && my_value <= block.blocker_value,
                        has_lifelink,
                        my_power,
                        block.attacker_survives,
                        is_commander,
                    ),
                },
                CombatEvModel::DownsideWeighted => should_attack_ev(&AttackEvInputs {
                    objective,
                    attacker: obj,
                    attacker_value: my_value,
                    real_block: real_block.as_ref(),
                    latent_block: latent_block.as_ref(),
                    latent_credence: profile.latent_blocker_credence,
                    trick_risk: defender_trick_risk_value,
                    my_open_mana,
                    no_follow_up_mult: profile.no_follow_up_downside_mult,
                    offclock: off_clock,
                    offclock_ev_floor: profile.offclock_attack_ev_floor,
                    pw_target_available,
                }),
            };
            if should_attack {
                selected.push(id);
            }
        }
        selected
    });

    #[cfg(test)]
    if comparison_completed {
        EXPANDED_PRE_MANDATORY_SELECTION.with(|selection| {
            *selection.borrow_mut() = selected_defender.map(|defender| ExpandedSelectionReceipt {
                defender,
                attackers: attacking_ids.clone(),
            });
        });
    }

    // CR 508.1d / CR 701.15b: union the mandatory must-attack set. These
    // creatures are declared regardless of the value heuristic's verdict.
    for &id in &mandatory {
        if !attacking_ids.contains(&id) {
            attacking_ids.push(id);
        }
    }

    // The judgements of the whole set around the crackback block cover an attack at one
    // player: the only opponent, or the one the free-for-all comparison chose.
    let set_defender = selected_defender.unwrap_or(opponents[0]);
    let judges_the_set = downside_weighted
        && (opponents.len() == 1 || selected_defender.is_some())
        && !matches!(objective, CombatObjective::PushLethal);
    // CR 509.1a: a blocker stops only as many attackers as it may block, so the
    // refused attackers may be worth sending together. Before the crackback block,
    // which may still hold some of them.
    let plan_group = |attacking: &[ObjectId], refused: Vec<ObjectId>| {
        plan_group_attack(
            state,
            player,
            GroupAttackInput {
                opponents: &opponents,
                defender: set_defender,
                profile,
                slices: &slices,
                blockers: &opponent_blockers,
                attacking,
                refused,
                floor: if off_clock {
                    profile.offclock_attack_ev_floor
                } else {
                    0.0
                },
                deadline: targeting.search_deadline,
            },
        )
        .map_or_else(Vec::new, |group| group.joining)
    };
    // The free-for-all comparison has already looked for a group.
    if judges_the_set && opponents.len() == 1 {
        let refused = candidates
            .iter()
            .copied()
            .filter(|id| !attacking_ids.contains(id))
            .collect();
        joining = plan_group(&attacking_ids, refused);
        attacking_ids.extend(&joining);
    }
    let accepted = attacking_ids.len();

    // Crackback analysis: if tapping our attackers leaves us dead on the swing-back,
    // hold back non-vigilance creatures (the added ones first, then by value) until we survive.
    if !attacking_ids.is_empty() && !matches!(objective, CombatObjective::PushLethal) {
        let my_life = state.players[player.0 as usize].life;
        // Project opponent's upcoming begin-combat + attacker declaration so
        // crackback_damage sees scaled creatures (Ouroboroid class) and
        // attack-trigger pumps (Battle Cry, Mentor). Failure to project
        // falls through to current state — matches pre-projection behavior.
        let projection: Option<Arc<Projection>> = match lookahead {
            CombatLookahead::Disabled => None,
            CombatLookahead::Enabled { execution_mode } => {
                // Constructed HERE, not at the caller: `Deadline::after` snapshots
                // an absolute instant, and everything above in this function
                // (must-attack sweep, adversarial_swarm_witness reducer replay,
                // block-legality slices, per-candidate defender_best_block) would
                // otherwise run inside the 15 ms projection budget.
                let deadline = projection_deadline(execution_mode);
                match session {
                    // Session present: route through the per-game projection cache
                    // (turn-scoped key; identical result to project_to on a miss,
                    // cached on subsequent identical combat decisions this turn).
                    Some(session) => session
                        .get_or_project(
                            state,
                            player,
                            opponents[0],
                            ProjectionHorizon::OpponentAttackersDeclared,
                            deadline,
                        )
                        .ok(),
                    // No session: the planner's production quiescence loop, the
                    // public `choose_attackers_with_targets` wrapper, and tests.
                    // Fall back to the free projection, wrapped in Arc to unify
                    // the branch type.
                    None => project_to(
                        state,
                        player,
                        opponents[0],
                        ProjectionHorizon::OpponentAttackersDeclared,
                        deadline,
                    )
                    .ok()
                    .map(Arc::new),
                }
            }
        };
        let cb_damage = crackback_damage(
            state,
            player,
            &opponents,
            &attacking_ids,
            projection.as_deref(),
        );
        if cb_damage >= my_life {
            // Hold back the attackers the group step added before the others, most valuable
            // first within each part
            let mut non_vigilance: Vec<(usize, f64)> = attacking_ids
                .iter()
                .enumerate()
                .filter(|&(_, &id)| {
                    // CR 508.1d / CR 701.15b: a must-attack creature cannot be
                    // pruned for crackback — declaring it is mandatory.
                    !mandatory.contains(&id)
                        && state
                            .objects
                            .get(&id)
                            .map(|o| !o.has_keyword(&Keyword::Vigilance))
                            .unwrap_or(false)
                })
                .map(|(i, &id)| (i, evaluate_creature(state, id)))
                .collect();
            non_vigilance.sort_by(|a, b| {
                let added = |&(index, _): &(usize, f64)| joining.contains(&attacking_ids[index]);
                added(b)
                    .cmp(&added(a))
                    .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
            });

            // Remove attackers one at a time until crackback is survivable
            let mut to_remove = Vec::new();
            for &(idx, _) in &non_vigilance {
                let remaining: Vec<ObjectId> = attacking_ids
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !to_remove.contains(i))
                    .map(|(_, &id)| id)
                    .collect();
                let cb =
                    crackback_damage(state, player, &opponents, &remaining, projection.as_deref());
                if cb < my_life {
                    break;
                }
                to_remove.push(idx);
            }

            // Apply removals (iterate in reverse to preserve indices)
            to_remove.sort_unstable();
            for &idx in to_remove.iter().rev() {
                attacking_ids.remove(idx);
            }
        }
    }

    // CR 726.2: the monarch keeps home what stops an opponent from connecting.
    if judges_the_set && state.monarch == Some(player) {
        let held = held_to_guard_crown(
            state,
            player,
            &opponents,
            set_defender,
            &slices,
            &attacking_ids,
            &mandatory,
            &joining,
            targeting.search_deadline,
        );
        attacking_ids.retain(|id| !held.contains(id));
    }

    // The group was priced whole. Once either step above holds part of it, the
    // attackers it added must be worth sending without that part.
    if !joining.is_empty() && attacking_ids.len() < accepted {
        joining.retain(|id| attacking_ids.contains(id));
        attacking_ids.retain(|id| !joining.contains(id));
        let rejoining = plan_group(&attacking_ids, joining);
        attacking_ids.extend(rejoining);
    }

    // Single opponent: attackers go to the player, except a "kill it or ignore
    // it" planeswalker redirect (see redirect_attackers_to_planeswalker).
    if opponents.len() == 1 {
        let opp = opponents[0];
        let opponent_life = state.players[opp.0 as usize].life;
        // Gate the blocker sweep on an actual planeswalker attack target being
        // available. When no planeswalker can be attacked, the redirect path
        // is unreachable and scanning blockers for connecting damage is wasted.
        let has_planeswalker_target = targeting.valid_attack_targets.is_some_and(|targets| {
            targets
                .iter()
                .any(|t| matches!(t, AttackTarget::Planeswalker(_)))
        });
        let connecting_damage: HashMap<ObjectId, Option<i32>> = if has_planeswalker_target {
            attacking_ids
                .iter()
                .copied()
                .map(|id| {
                    let eligible: Vec<ObjectId> = opponent_blockers
                        .iter()
                        .copied()
                        .filter(|&bid| slices.can_block_pair(state, bid, id))
                        .collect();
                    // CR 509.1b + CR 702.111b: minimum-block floor. An attacker with
                    // menace or a MinBlockers restriction cannot be blocked unless
                    // enough eligible blockers exist.
                    let required = engine::game::combat::min_blockers_required_from_precomputed(
                        state,
                        id,
                        &slices.block_restriction,
                    ) as usize;
                    // CR 702.19b: combat_damage_to_defender is the engine's authority
                    // for connecting combat damage through blockers, correctly accounting
                    // for unblocked attackers, menace restrictions, trample excess,
                    // double strike, and lethal damage assignment.
                    // CR 509.1b: a "can't be blocked by more than N" cap bounds the
                    // legal blocker group from above. A floor above the cap means no
                    // legal block exists, so the attacker is unblocked.
                    let max = engine::game::combat::max_blockers_allowed_from_precomputed(
                        state,
                        id,
                        &slices.block_restriction,
                    )
                    .map_or(usize::MAX, |m| m as usize);
                    let damage = if eligible.len() >= required && required <= max {
                        // The defender picks the blocker group, so assume the one
                        // that lets the least damage through: for each legal group
                        // size, rank blockers by the engine's combat assignment
                        // minimum to estimate how much trample damage gets through
                        // (CR 702.19b), and declining to block is never better for
                        // the defender than blocking.
                        // CR 702.19b + CR 702.2c: rank by the engine's assignment
                        // minimum, the amount `combat_damage_to_defender` makes the
                        // attacker assign before trampling over. Damage already marked
                        // lowers it, and deathtouch caps it at 1 without raising it.
                        let attacker_has_deathtouch = state
                            .objects
                            .get(&id)
                            .is_some_and(|o| o.has_keyword(&Keyword::Deathtouch));
                        let mut by_toughness = eligible.clone();
                        by_toughness.sort_by_key(|&bid| {
                            std::cmp::Reverse(
                                engine::game::lethal_damage::combat_lethal_damage_remaining(
                                    state,
                                    bid,
                                    attacker_has_deathtouch,
                                    engine::game::lethal_damage::AssignedThisStep::default(),
                                ),
                            )
                        });
                        let sizes = required.max(1)..=by_toughness.len().min(max);
                        // A token-heavy defender makes the sweep quadratic; past the
                        // cap, credit no connecting damage so the attacker is never
                        // counted toward a planeswalker kill (conservative no-redirect).
                        if sizes.clone().count() > PLANESWALKER_BLOCK_GROUP_SWEEP_CAP {
                            return (id, None);
                        }
                        sizes
                            .map(|n| damage.damage_to_defender(id, &by_toughness[..n]))
                            .reduce(|best, next| Some(best?.min(next?)))
                            .unwrap_or_else(|| damage.damage_to_defender(id, &[]))
                    } else {
                        damage.damage_to_defender(id, &[])
                    };
                    (id, damage)
                })
                .collect()
        } else {
            HashMap::new()
        };
        let assignments = redirect_attackers_to_planeswalker(
            state,
            &attacking_ids,
            targeting.valid_attack_targets,
            objective,
            opp,
            opponent_life,
            &connecting_damage,
        );
        let assignments = retarget_prevented_player_attacks(
            state,
            &targeting,
            &attackable,
            &mandatory,
            assignments,
        );
        emit_attack_trace(player, &candidates, &assignments);
        return assignments;
    }

    // The expanded free-for-all path keeps its chosen defender attached through
    // crackback pruning; legacy topologies retain their existing assignment path.
    let assignments = if let Some(defender) = selected_defender {
        attacking_ids
            .into_iter()
            .filter(|id| {
                // CR 508.1d: mandatory IDs survive this single-defender proposal;
                // the issued per-attacker slice repairs their target below.
                mandatory.contains(id)
                    || targeting.valid_attack_targets_by_attacker.is_none_or(
                        |targets_by_attacker| {
                            targets_by_attacker.get(id).is_some_and(|targets| {
                                targets.contains(&AttackTarget::Player(defender))
                            })
                        },
                    )
            })
            .map(|id| (id, AttackTarget::Player(defender)))
            .collect()
    } else {
        assign_attack_targets(state, player, defender_pool, attacking_ids)
    };
    let assignments =
        retarget_prevented_player_attacks(state, &targeting, &attackable, &mandatory, assignments);
    emit_attack_trace(player, &candidates, &assignments);
    assignments
}

/// Maximum blocker-group sizes evaluated per attacker when estimating connecting
/// damage for planeswalker redirection. Bounds the per-attacker sweep so a wide
/// defender board cannot stall the attack decision; beyond it the attacker is
/// treated as dealing no damage (no redirect).
const PLANESWALKER_BLOCK_GROUP_SWEEP_CAP: usize = 8;

/// Weight of a loyalty ability for threat evaluation.
///
/// CR 606.1 + CR 606.2: Loyalty abilities are activated abilities with a loyalty
/// symbol in their cost, including fixed costs (`[+N]`, `[0]`, `[−N]`) and variable
/// `[−X]` costs (`RemoveCounter` of loyalty counters). Both shapes are recognized
/// by `is_loyalty_ability_cost`.
///
/// CR 606.6: A loyalty ability cannot be activated unless the permanent has at
/// least that many loyalty counters on it. A non-minus ability counts twice because
/// it builds or preserves loyalty and repeats every turn (CR 606.3); an affordable
/// minus ability (including −X) counts once.
fn loyalty_ability_weight(cost: &AbilityCost, loyalty: i32) -> Option<f64> {
    if !is_loyalty_ability_cost(cost) {
        return None;
    }
    match cost {
        AbilityCost::Loyalty { amount } => {
            if loyalty + amount >= 0 {
                Some(if *amount >= 0 { 2.0 } else { 1.0 })
            } else {
                None
            }
        }
        AbilityCost::RemoveCounter { .. } => {
            // Variable −X loyalty ability (CR 606.2, CR 606.6).
            // Affordable as long as loyalty >= 0; counts as a minus ability.
            if loyalty >= 0 {
                Some(1.0)
            } else {
                None
            }
        }
        AbilityCost::Composite { costs } => costs
            .iter()
            .find_map(|c| loyalty_ability_weight(c, loyalty)),
        _ => None,
    }
}

/// Threat score for an attackable planeswalker: how much it will do for its
/// controller if left alive. Each loyalty ability (CR 606.1, CR 606.2) the planeswalker can
/// still pay for at its current loyalty (CR 606.6) counts once, and a non-minus
/// ability counts again because it builds loyalty and repeats every turn
/// (CR 606.3). A planeswalker with nothing it can activate scores `0.0`.
fn planeswalker_threat(state: &GameState, pw_id: ObjectId) -> f64 {
    let Some(obj) = state.objects.get(&pw_id) else {
        return 0.0;
    };
    let loyalty = obj.loyalty(Reader::Outside).unwrap_or(0) as i32;
    obj.abilities
        .iter()
        .filter_map(|ability| {
            let cost = ability.cost.as_ref()?;
            loyalty_ability_weight(cost, loyalty)
        })
        .sum()
}

/// Single-opponent planeswalker redirect (CR 508.1: legality of attacking a
/// planeswalker is decided by the engine, which surfaces every legal target in
/// `valid_attack_targets` — this only *chooses* among them).
///
/// Policy: when not pushing lethal and the full swing isn't near-lethal at the
/// face, kill an opponent planeswalker with the *fewest large* attackers
/// (largest connecting damage first). Of the planeswalkers the swing can kill,
/// the most threatening ([`planeswalker_threat`]) is chosen, ties going to the
/// lowest loyalty. Connecting damage is computed through the engine's
/// minimum-blocker ([`engine::game::combat::min_blockers_required_from_precomputed`])
/// and combat-damage ([`engine::game::combat_damage::combat_damage_to_defender`])
/// authorities. The kill may take every attacker unless the objective is `Race`:
/// only then is the face being raced, and a swing that empties it is kept there.
/// "Kill it or ignore it" — never dribble partial loyalty damage at a planeswalker
/// that cannot die, and never dilute a lethal race.
///
/// A planeswalker currently exempt from CR 704.5i's zero-loyalty state-based
/// action (queried live via [`engine::game::sba::zero_loyalty_exempt`],
/// controller scope per CR 109.5) survives at 0 loyalty and is therefore not a
/// kill: it is excluded from the "planeswalkers the swing can kill"
/// candidates. Engine legality still offers it as a legal attack target
/// (CR 508.1b); this only declines to choose it.
fn redirect_attackers_to_planeswalker(
    state: &GameState,
    attacking_ids: &[ObjectId],
    valid_attack_targets: Option<&[AttackTarget]>,
    objective: CombatObjective,
    opponent: PlayerId,
    opponent_life: i32,
    connecting_damage: &HashMap<ObjectId, Option<i32>>,
) -> Vec<(ObjectId, AttackTarget)> {
    let player_target = AttackTarget::Player(opponent);
    let all_at_player = || -> Vec<(ObjectId, AttackTarget)> {
        attacking_ids
            .iter()
            .map(|&id| (id, player_target))
            .collect()
    };

    // Don't dilute a lethal / near-lethal swing at the face.
    if objective == CombatObjective::PushLethal {
        return all_at_player();
    }
    let total_power: i32 = attacking_ids
        .iter()
        .filter_map(|&id| state.objects.get(&id))
        .map(assigned_damage)
        .sum();
    if total_power >= opponent_life {
        return all_at_player();
    }

    let Some(targets) = valid_attack_targets else {
        return all_at_player();
    };

    // Largest connecting damage first, counting only attackers that deal > 0 damage.
    let mut by_damage: Vec<(ObjectId, i32)> = attacking_ids
        .iter()
        .filter_map(|&id| {
            let dmg = connecting_damage.get(&id).copied().unwrap_or_else(|| {
                engine::game::combat_damage::combat_damage_to_defender(state, id, &[])
            })?;
            Some((id, dmg))
        })
        .filter(|&(_, dmg)| dmg > 0)
        .collect();
    by_damage.sort_by_key(|b| std::cmp::Reverse(b.1));

    // The fewest big attackers whose connecting damage sums to >= `loyalty`, if any.
    let killing_subset = |loyalty: i32| -> Option<Vec<ObjectId>> {
        let mut redirected = Vec::new();
        let mut acc = 0;
        for (id, dmg) in &by_damage {
            if acc >= loyalty {
                break;
            }
            redirected.push(*id);
            acc += dmg;
        }
        (acc >= loyalty).then_some(redirected)
    };

    // Most threatening planeswalker among those this swing can actually kill.
    let best_kill = targets
        .iter()
        .filter_map(|t| match t {
            AttackTarget::Planeswalker(id) => {
                let loyalty = state.objects.get(id)?.loyalty(Reader::Outside).unwrap_or(0) as i32;
                if loyalty <= 0 {
                    return None;
                }
                // CR 704.5i + CR 109.5: a planeswalker exempt from the zero-loyalty
                // state-based action (e.g. Sanctum Lurker's controller-scoped static)
                // survives at 0 loyalty, so bringing it to 0 is not a kill.
                if engine::game::sba::zero_loyalty_exempt(state, *id) {
                    return None;
                }
                let redirected = killing_subset(loyalty)?;
                // While racing, the face is what matters: a kill that empties it
                // is ineligible, leaving cheaper kills of other planeswalkers.
                if objective == CombatObjective::Race && redirected.len() == by_damage.len() {
                    return None;
                }
                Some((*id, loyalty, planeswalker_threat(state, *id), redirected))
            }
            _ => None,
        })
        .max_by(|a, b| {
            a.2.partial_cmp(&b.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.cmp(&a.1))
        });
    let Some((pw_id, _, _, redirected)) = best_kill else {
        return all_at_player();
    };

    let pw_target = AttackTarget::Planeswalker(pw_id);
    attacking_ids
        .iter()
        .map(|&id| {
            if redirected.contains(&id) {
                (id, pw_target)
            } else {
                (id, player_target)
            }
        })
        .collect()
}

const MULTIPLAYER_COMPARISON_WORK_LIMIT: usize = 4096;
const MULTIPLAYER_COMPARISON_TIE_BAND: f64 = 0.25;
/// Utility of a proposal whose only gain is an attack trigger's payoff (CR
/// 508.3a + CR 508.3f) on a defender who prevents every attacker's damage. The
/// comparison has no trigger value model, so this only places it above a
/// decline (utility at most 0) and below any damage proposal whose net utility
/// exceeds it. A proposal's damage pressure is at least `0.25 * 1 * 0.5`, but
/// its trade losses can bring its net utility lower.
const PAYOFF_ONLY_PROPOSAL_UTILITY: f64 = 0.01;

#[cfg(test)]
thread_local! {
    static EXPANDED_COMPARISON_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_COMPLETED_PROPOSALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_GROUPING_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_VALUE_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPANDED_COMPARISON_GROUPED_BLOCKERS: std::cell::RefCell<HashMap<PlayerId, Vec<ObjectId>>> = std::cell::RefCell::new(HashMap::new());
    static EXPANDED_PROPOSAL_ACCOUNTING: std::cell::RefCell<Vec<ProposalAccounting>> = const { std::cell::RefCell::new(Vec::new()) };
    static EXPANDED_PRE_MANDATORY_SELECTION: std::cell::RefCell<Option<ExpandedSelectionReceipt>> = const { std::cell::RefCell::new(None) };
    static EXPANDED_COMPARISON_FORCE_EXPIRE_AT_WORK: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[derive(Clone, Debug)]
struct ProposalAccounting {
    defender: PlayerId,
    attackers: Vec<ObjectId>,
    blocked_damage: i32,
    opposing_losses: f64,
    own_losses: f64,
    pre_finish_utility: f64,
    open_pressure: f64,
    utility: f64,
    finishes: bool,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ExpandedSelectionReceipt {
    defender: PlayerId,
    attackers: Vec<ObjectId>,
}

#[cfg(test)]
pub(crate) fn reset_expanded_comparison_counters() {
    EXPANDED_COMPARISON_ENTRIES.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_EVALUATIONS.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_PAIRS.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_COMPLETED_PROPOSALS.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_GROUPING_PASSES.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_VALUE_EVALUATIONS.with(|counter| counter.set(0));
    EXPANDED_COMPARISON_GROUPED_BLOCKERS.with(|groups| groups.borrow_mut().clear());
    EXPANDED_PROPOSAL_ACCOUNTING.with(|accounting| accounting.borrow_mut().clear());
    EXPANDED_PRE_MANDATORY_SELECTION.with(|selection| *selection.borrow_mut() = None);
    EXPANDED_COMPARISON_FORCE_EXPIRE_AT_WORK.with(|limit| limit.set(None));
}

#[cfg(test)]
fn expanded_comparison_forced_expired(work: usize) -> bool {
    EXPANDED_COMPARISON_FORCE_EXPIRE_AT_WORK
        .with(|limit| limit.get().is_some_and(|limit| work >= limit))
}

#[cfg(test)]
fn force_expanded_comparison_expiry_after_work(work: usize) {
    EXPANDED_COMPARISON_FORCE_EXPIRE_AT_WORK.with(|limit| limit.set(Some(work)));
}

#[cfg(test)]
fn expanded_proposal_accounting() -> Vec<ProposalAccounting> {
    EXPANDED_PROPOSAL_ACCOUNTING.with(|accounting| accounting.borrow().clone())
}

#[cfg(test)]
fn expanded_pre_mandatory_selection() -> Option<ExpandedSelectionReceipt> {
    EXPANDED_PRE_MANDATORY_SELECTION.with(|selection| selection.borrow().clone())
}

#[cfg(test)]
pub(crate) fn expanded_comparison_counters() -> (usize, usize, usize) {
    (
        EXPANDED_COMPARISON_ENTRIES.with(std::cell::Cell::get),
        EXPANDED_COMPARISON_PAIRS.with(std::cell::Cell::get),
        EXPANDED_COMPARISON_COMPLETED_PROPOSALS.with(std::cell::Cell::get),
    )
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExpandedComparisonReceipt {
    pub entries: usize,
    pub attacker_evaluations: usize,
    pub pairs: usize,
    pub completed_proposals: usize,
    pub grouping_passes: usize,
    pub cached_value_evaluations: usize,
}

#[cfg(test)]
pub(crate) fn expanded_comparison_receipt() -> ExpandedComparisonReceipt {
    ExpandedComparisonReceipt {
        entries: EXPANDED_COMPARISON_ENTRIES.with(std::cell::Cell::get),
        attacker_evaluations: EXPANDED_COMPARISON_EVALUATIONS.with(std::cell::Cell::get),
        pairs: EXPANDED_COMPARISON_PAIRS.with(std::cell::Cell::get),
        completed_proposals: EXPANDED_COMPARISON_COMPLETED_PROPOSALS.with(std::cell::Cell::get),
        grouping_passes: EXPANDED_COMPARISON_GROUPING_PASSES.with(std::cell::Cell::get),
        cached_value_evaluations: EXPANDED_COMPARISON_VALUE_EVALUATIONS.with(std::cell::Cell::get),
    }
}

#[cfg(test)]
fn expanded_grouped_blockers() -> HashMap<PlayerId, Vec<ObjectId>> {
    EXPANDED_COMPARISON_GROUPED_BLOCKERS.with(|groups| groups.borrow().clone())
}

struct ExpandedMultiplayerChoice {
    defender: PlayerId,
    attackers: Option<Vec<ObjectId>>,
    /// Those of `attackers` that only `plan_group_attack` sends.
    joining: Vec<ObjectId>,
}

struct CombatProposal {
    defender: PlayerId,
    attackers: Vec<ObjectId>,
    /// Voluntary attackers a block at this defender would beat.
    refused: Vec<ObjectId>,
    utility: f64,
    finishes: bool,
    /// Scored by `PAYOFF_ONLY_PROPOSAL_UTILITY` rather than by damage.
    payoff_only: bool,
}

struct ExpandedComparisonInput<'a> {
    profile: &'a AiProfile,
    /// The opponents worth attacking.
    opponents: &'a [PlayerId],
    all_opponents: &'a [PlayerId],
    candidates: &'a [ObjectId],
    mandatory: &'a [ObjectId],
    slices: &'a BlockLegalitySlices<'a>,
    blockers_by_controller: &'a HashMap<PlayerId, Vec<ObjectId>>,
    valid_attack_targets: Option<&'a [AttackTarget]>,
    valid_attack_targets_by_attacker: Option<&'a HashMap<ObjectId, Vec<AttackTarget>>>,
    shared_deadline: Deadline,
    local_deadline: Option<Deadline>,
}

#[derive(Clone, Copy)]
struct CombatValue {
    raw: f64,
    normalized: f64,
}

/// Opponents' creatures whose tapped status doesn't bar blocking, by controller.
fn group_untapped_creature_blockers(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
) -> HashMap<PlayerId, Vec<ObjectId>> {
    #[cfg(test)]
    EXPANDED_COMPARISON_GROUPING_PASSES.with(|counter| counter.set(counter.get() + 1));
    let mut groups = HashMap::new();
    for &id in &state.battlefield {
        let Some(object) = state.objects.get(&id) else {
            continue;
        };
        if object.controller != player
            && opponents.contains(&object.controller)
            && object.card_types.core_types.contains(&CoreType::Creature)
            && !tapped_status_bars_block(state, object)
        {
            groups
                .entry(object.controller)
                .or_insert_with(Vec::new)
                .push(id);
        }
    }
    #[cfg(test)]
    EXPANDED_COMPARISON_GROUPED_BLOCKERS.with(|recorded| *recorded.borrow_mut() = groups.clone());
    groups
}

/// `defender`'s creatures whose tapped status doesn't bar blocking.
pub(crate) fn untapped_creature_blockers(state: &GameState, defender: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .filter_map(|&id| {
            let object = state.objects.get(&id)?;
            (object.controller == defender
                && object.card_types.core_types.contains(&CoreType::Creature)
                && !tapped_status_bars_block(state, object))
            .then_some(id)
        })
        .collect()
}

/// Compares coherent, single-defender free-for-all attacks. This is deliberately
/// a bounded estimate: block legality and combat damage remain engine-owned.
fn expanded_multiplayer_choice(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    player: PlayerId,
    input: ExpandedComparisonInput<'_>,
) -> Option<ExpandedMultiplayerChoice> {
    if !matches!(
        state.format_config.topology(),
        FormatTopology::IndividualSeats
    ) || input.opponents.len() < 2
    {
        return None;
    }
    #[cfg(test)]
    EXPANDED_COMPARISON_ENTRIES.with(|counter| counter.set(counter.get() + 1));

    let reachable_opponents = reachable_player_defenders(&input);
    if reachable_opponents.is_empty() {
        return None;
    }
    // CR 702.16e + CR 702.16j: a fallback defender is chosen without a scored
    // proposal, so it comes only from opponents some candidate can damage —
    // never one only an attack trigger pays off against.
    let damage_reachable = damageable_opponents(state, &reachable_opponents, input.candidates);
    let fallback_defenders: &[PlayerId] = if damage_reachable.is_empty() {
        &reachable_opponents
    } else {
        &damage_reachable
    };

    if input.shared_deadline.expired()
        || input
            .local_deadline
            .is_some_and(|deadline| deadline.expired())
    {
        return fallback_multiplayer_defender(state, player, fallback_defenders).map(|defender| {
            ExpandedMultiplayerChoice {
                defender,
                attackers: None,
                joining: Vec::new(),
            }
        });
    }

    let work_upper_bound = input
        .candidates
        .len()
        .saturating_mul(reachable_opponents.iter().fold(0usize, |sum, defender| {
            sum.saturating_add(
                1usize.saturating_add(
                    input
                        .blockers_by_controller
                        .get(defender)
                        .map_or(0, Vec::len),
                ),
            )
        }));
    if input.shared_deadline.expired() || work_upper_bound > MULTIPLAYER_COMPARISON_WORK_LIMIT {
        return fallback_multiplayer_defender(state, player, fallback_defenders).map(|defender| {
            ExpandedMultiplayerChoice {
                defender,
                attackers: None,
                joining: Vec::new(),
            }
        });
    }

    if input
        .local_deadline
        .is_some_and(|deadline| deadline.expired())
    {
        return fallback_multiplayer_defender(state, player, fallback_defenders).map(|defender| {
            ExpandedMultiplayerChoice {
                defender,
                attackers: None,
                joining: Vec::new(),
            }
        });
    }
    let mut values = HashMap::new();
    for &id in input
        .candidates
        .iter()
        .chain(reachable_opponents.iter().flat_map(|defender| {
            input
                .blockers_by_controller
                .get(defender)
                .into_iter()
                .flatten()
        }))
    {
        values.entry(id).or_insert_with(|| {
            #[cfg(test)]
            EXPANDED_COMPARISON_VALUE_EVALUATIONS.with(|counter| counter.set(counter.get() + 1));
            let raw = evaluate_creature(state, id);
            CombatValue {
                raw,
                normalized: raw.max(0.0) / 5.0,
            }
        });
    }

    let mut attacker_evaluations = 0usize;
    let mut inspected_pairs = 0usize;
    let mut proposals = Vec::new();
    for &defender in &reachable_opponents {
        #[cfg(test)]
        if expanded_comparison_forced_expired(attacker_evaluations + inspected_pairs) {
            break;
        }
        if input.shared_deadline.expired()
            || input
                .local_deadline
                .is_some_and(|deadline| deadline.expired())
        {
            break;
        }
        let blockers = input
            .blockers_by_controller
            .get(&defender)
            .map_or(&[][..], Vec::as_slice);
        let mut attackers = Vec::new();
        let mut refused = Vec::new();
        let mut own_losses = 0.0;
        let mut opposing_losses = 0.0;
        let mut credited_blockers = HashSet::new();
        let mut blocked_damage = 0;
        let mut open_damage = 0;
        // CR 508.3a + CR 508.3f: a prevented attacker's own trigger is its whole
        // payoff, and no damage it would have dealt is credited.
        let mut prevented_payoff = false;
        let mut commander_finish = false;
        let mut complete = true;

        for &attacker_id in input.candidates {
            #[cfg(test)]
            if expanded_comparison_forced_expired(attacker_evaluations + inspected_pairs) {
                complete = false;
                break;
            }
            if input.shared_deadline.expired()
                || input
                    .local_deadline
                    .is_some_and(|deadline| deadline.expired())
                || attacker_evaluations + inspected_pairs >= MULTIPLAYER_COMPARISON_WORK_LIMIT
            {
                complete = false;
                break;
            }
            attacker_evaluations += 1;
            #[cfg(test)]
            EXPANDED_COMPARISON_EVALUATIONS.with(|counter| counter.set(counter.get() + 1));
            if input
                .valid_attack_targets_by_attacker
                .is_some_and(|targets_by_attacker| {
                    !targets_by_attacker
                        .get(&attacker_id)
                        .is_some_and(|targets| targets.contains(&AttackTarget::Player(defender)))
                })
            {
                continue;
            }
            // CR 702.16e + CR 702.16j: this defender prevents the attacker's
            // damage, so it joins the proposal only when it must attack or its
            // own trigger pays off, and it credits no damage or finish.
            let damage_prevented = player_damage_prevented(state, defender, attacker_id);
            if damage_prevented
                && !input.mandatory.contains(&attacker_id)
                && !attack_trigger_payoff(state, attacker_id, AttackTarget::Player(defender))
            {
                continue;
            }
            let Some(attacker) = state.objects.get(&attacker_id) else {
                continue;
            };
            let attacker_value = values
                .get(&attacker_id)
                .map_or(0.0, |value| value.normalized);
            let mut eligible = Vec::new();
            for &blocker_id in blockers {
                #[cfg(test)]
                if expanded_comparison_forced_expired(attacker_evaluations + inspected_pairs) {
                    complete = false;
                    break;
                }
                if input.shared_deadline.expired()
                    || input
                        .local_deadline
                        .is_some_and(|deadline| deadline.expired())
                    || attacker_evaluations + inspected_pairs >= MULTIPLAYER_COMPARISON_WORK_LIMIT
                {
                    complete = false;
                    break;
                }
                inspected_pairs += 1;
                #[cfg(test)]
                EXPANDED_COMPARISON_PAIRS.with(|counter| counter.set(counter.get() + 1));
                if input.slices.can_block_pair(state, blocker_id, attacker_id) {
                    eligible.push(blocker_id);
                }
            }
            if !complete {
                break;
            }
            // CR 509.1b + CR 702.111b: use the engine's minimum-block floor
            // before a voluntary Race decision. A lone menace block is illegal,
            // so it cannot veto the attack or create exchange accounting.
            let required = engine::game::combat::min_blockers_required_from_precomputed(
                state,
                attacker_id,
                &input.slices.block_restriction,
            ) as usize;
            let damage_blockers = if eligible.len() >= required {
                eligible.as_slice()
            } else {
                &[]
            };
            let Ok(best_block) = defender_best_block_from_eligible(
                state,
                damage,
                attacker_id,
                values.get(&attacker_id).map_or(0.0, |value| value.raw),
                damage_blockers,
                |id| values.get(&id).map_or(0.0, |value| value.raw),
            ) else {
                complete = false;
                break;
            };
            let is_unblockable = has_cant_be_blocked(state, attacker);
            let should_attack = if is_unblockable || damage_blockers.is_empty() {
                true
            } else if let Some(ref block) = best_block {
                should_attack_given_objective(
                    CombatObjective::Race,
                    block.kills_blocker && block.attacker_survives,
                    block.kills_blocker && attacker_value <= block.blocker_value / 5.0,
                    attacker.has_keyword(&Keyword::Lifelink),
                    assigned_damage(attacker),
                    block.attacker_survives,
                    attacker.is_commander,
                )
            } else {
                true
            };
            if !should_attack && !input.mandatory.contains(&attacker_id) {
                refused.push(attacker_id);
                continue;
            }
            let attacker_blocked_damage = if damage_prevented {
                Some(0)
            } else {
                damage.damage_to_defender(attacker_id, damage_blockers)
            };
            let Some(attacker_blocked_damage) = attacker_blocked_damage else {
                complete = false;
                break;
            };
            if !damage_prevented {
                let Some(attacker_open_damage) = damage.damage_to_defender(attacker_id, &[]) else {
                    complete = false;
                    break;
                };
                open_damage += attacker_open_damage;
            } else if attack_trigger_payoff(state, attacker_id, AttackTarget::Player(defender)) {
                prevented_payoff = true;
            }
            attackers.push(attacker_id);
            blocked_damage += attacker_blocked_damage;
            // A one-block exchange does not model menace or any other minimum
            // multi-block requirement. Keep its positive trade credit at zero
            // unless the single-block model is itself a legal block.
            if required <= 1 && !damage_blockers.is_empty() {
                if let Some(block) = best_block {
                    if !block.attacker_survives {
                        own_losses += attacker_value;
                    }
                    if block.kills_blocker
                        && block
                            .blocker_id
                            .is_some_and(|bid| credited_blockers.insert(bid))
                    {
                        opposing_losses += block.blocker_value / 5.0;
                    }
                }
            }
            if !damage_prevented
                && commander_attack_finishes(state, defender, attacker_id, attacker_blocked_damage)
            {
                commander_finish = true;
            }
        }
        if !complete {
            continue;
        }
        #[cfg(test)]
        EXPANDED_COMPARISON_COMPLETED_PROPOSALS.with(|counter| counter.set(counter.get() + 1));
        let defender_life = state.players[defender.0 as usize].life.max(0);
        let pressure = |damage| attack_pressure(state, player, defender, damage);
        let finishes = blocked_damage >= defender_life && defender_life > 0 || commander_finish;
        let open_pressure = pressure(open_damage);
        let pre_finish_utility =
            (opposing_losses - own_losses + pressure(blocked_damage)).min(open_pressure);
        // A proposal that deals no damage but carries an attack-trigger payoff,
        // at no net loss, beats a decline and nothing else.
        let payoff_only = prevented_payoff && open_damage == 0 && pre_finish_utility >= 0.0;
        let utility = if payoff_only {
            PAYOFF_ONLY_PROPOSAL_UTILITY
        } else {
            pre_finish_utility + if finishes { 2.0 } else { 0.0 }
        };
        #[cfg(test)]
        EXPANDED_PROPOSAL_ACCOUNTING.with(|accounting| {
            accounting.borrow_mut().push(ProposalAccounting {
                defender,
                attackers: attackers.clone(),
                blocked_damage,
                opposing_losses,
                own_losses,
                pre_finish_utility,
                open_pressure,
                utility,
                finishes,
            });
        });
        proposals.push(CombatProposal {
            defender,
            attackers,
            refused,
            utility,
            finishes,
            payoff_only,
        });
    }

    if let Some(choice) =
        choose_with_groups(state, player, &input, &proposals, reachable_opponents.len())
    {
        return Some(choice);
    }

    let Some(best) = proposals
        .iter()
        .max_by(|left, right| left.utility.total_cmp(&right.utility))
    else {
        return fallback_multiplayer_defender(state, player, fallback_defenders).map(|defender| {
            ExpandedMultiplayerChoice {
                defender,
                attackers: None,
                joining: Vec::new(),
            }
        });
    };
    if best.utility <= 0.0 {
        return Some(ExpandedMultiplayerChoice {
            defender: fallback_defenders[0],
            attackers: Some(Vec::new()),
            joining: Vec::new(),
        });
    }
    let mut tied: Vec<_> = proposals
        .iter()
        .enumerate()
        .filter(|(_, proposal)| {
            !best.finishes
                && !proposal.finishes
                && proposal.utility > 0.0
                && proposal.payoff_only == best.payoff_only
                && best.utility - proposal.utility <= MULTIPLAYER_COMPARISON_TIE_BAND
        })
        .collect();
    if tied.is_empty() {
        let best_index = proposals
            .iter()
            .position(|proposal| std::ptr::eq(proposal, best))
            .expect("best proposal belongs to proposals");
        tied.push((best_index, best));
    }
    tied.sort_by_key(|(_, proposal)| proposal.defender);
    let offset = (state.turn_number as usize + player.0 as usize) % tied.len();
    let selected = proposals.swap_remove(tied[offset].0);
    Some(ExpandedMultiplayerChoice {
        defender: selected.defender,
        attackers: Some(selected.attackers),
        joining: Vec::new(),
    })
}

/// One defender's attack in `choose_with_groups`.
struct PricedProposal {
    defender: PlayerId,
    attackers: Vec<ObjectId>,
    joining: Vec<ObjectId>,
    kills: bool,
    utility: f64,
    own_losses: f64,
    payoff_only: bool,
}

/// Compares every defender's attack at one price, `price_attack`'s, in which a blocker
/// stops only as many attackers as it may block (CR 509.1a). `None` keeps the first
/// pass's choice: when no defender gets a wider attack and none loses the crown, or when
/// any defender can't be priced in time, so that the two prices never meet.
fn choose_with_groups(
    state: &GameState,
    player: PlayerId,
    input: &ExpandedComparisonInput<'_>,
    proposals: &[CombatProposal],
    reachable: usize,
) -> Option<ExpandedMultiplayerChoice> {
    if !matches!(
        input.profile.combat_ev_model,
        CombatEvModel::DownsideWeighted
    ) || proposals.len() < reachable
    {
        return None;
    }
    let voluntary = |id: &ObjectId| !input.mandatory.contains(id);
    if !proposals.iter().any(|proposal| {
        state.monarch == Some(proposal.defender)
            || !proposal.refused.is_empty()
            || proposal.utility <= 0.0 && proposal.attackers.iter().any(voluntary)
    }) {
        return None;
    }

    let deadline = input.local_deadline.unwrap_or(input.shared_deadline);
    let expired = || deadline.expired() || input.shared_deadline.expired();
    let mut changed = false;
    let mut priced = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        if expired() {
            return None;
        }
        let defender = proposal.defender;
        let life = state.players[defender.0 as usize].life;
        let blockers = input
            .blockers_by_controller
            .get(&defender)
            .map_or(&[][..], Vec::as_slice);
        // What the first pass would really send: a declined proposal sends only the
        // attackers that must attack.
        let accepted = proposal.utility > 0.0;
        let (mut attackers, declined): (Vec<_>, Vec<_>) = proposal
            .attackers
            .iter()
            .copied()
            .partition(|id| accepted || !voluntary(id));

        let utility = |price: &AttackPrice, kills: bool| {
            let pressure = |damage| attack_pressure(state, player, defender, damage);
            let exchange = (price.opposing_losses - price.own_losses) / 5.0;
            (exchange + pressure(price.damage)).min(pressure(price.open_damage))
                + if kills { 2.0 } else { 0.0 }
                + if price.takes_crown {
                    MONARCH_CARD_VALUE / 5.0
                } else {
                    0.0
                }
        };
        let price = price_attack(state, defender, input.slices, blockers, &attackers)?;
        changed |= price.takes_crown;
        let kills = accepted && proposal.finishes || price.surely_kills(life);
        let mut best = PricedProposal {
            defender,
            attackers: Vec::new(),
            joining: Vec::new(),
            kills,
            utility: if proposal.payoff_only {
                PAYOFF_ONLY_PROPOSAL_UTILITY
            } else {
                utility(&price, kills)
            },
            own_losses: price.own_losses,
            payoff_only: proposal.payoff_only,
        };
        let group = if kills && accepted {
            None
        } else {
            plan_group_attack(
                state,
                player,
                GroupAttackInput {
                    opponents: input.all_opponents,
                    defender,
                    profile: input.profile,
                    slices: input.slices,
                    blockers,
                    attacking: &attackers,
                    refused: proposal.refused.iter().copied().chain(declined).collect(),
                    floor: 0.0,
                    deadline,
                },
            )
        };
        if let Some(group) = group {
            let kills = group.price.surely_kills(life);
            let utility = utility(&group.price, kills);
            if utility > 0.0 && (kills, utility) > (best.kills, best.utility) {
                changed = true;
                attackers.extend(&group.joining);
                best = PricedProposal {
                    defender,
                    attackers: Vec::new(),
                    joining: group.joining,
                    kills,
                    utility,
                    own_losses: group.price.own_losses,
                    payoff_only: false,
                };
            }
        }
        best.attackers = attackers;
        priced.push(best);
    }
    if !changed || expired() {
        return None;
    }

    // A certain kill first, then the utility. Without one, the turn picks among those
    // within the first pass's tie band that cost no more than the best.
    priced.retain(|proposal| proposal.utility > 0.0);
    let best = priced.iter().max_by(|left, right| {
        left.kills
            .cmp(&right.kills)
            .then(left.utility.total_cmp(&right.utility))
    })?;
    let mut tied: Vec<&PricedProposal> = if best.kills {
        vec![best]
    } else {
        priced
            .iter()
            .filter(|proposal| {
                proposal.payoff_only == best.payoff_only
                    && proposal.own_losses <= best.own_losses
                    && best.utility - proposal.utility <= MULTIPLAYER_COMPARISON_TIE_BAND
            })
            .collect()
    };
    tied.sort_by_key(|proposal| proposal.defender);
    let selected = tied[(state.turn_number as usize + player.0 as usize) % tied.len()];
    Some(ExpandedMultiplayerChoice {
        defender: selected.defender,
        attackers: Some(selected.attackers.clone()),
        joining: selected.joining.clone(),
    })
}

/// What `damage` to `defender` is worth in the free-for-all comparison.
fn attack_pressure(state: &GameState, player: PlayerId, defender: PlayerId, damage: i32) -> f64 {
    let life = state.players[defender.0 as usize].life.max(0);
    0.25 * f64::from(damage.max(0).min(life)) * (0.5 + threat_level(state, player, defender))
}

pub(crate) fn commander_attack_finishes(
    state: &GameState,
    defender: PlayerId,
    attacker_id: ObjectId,
    blocked_damage: i32,
) -> bool {
    state.objects.get(&attacker_id).is_some_and(|attacker| {
        attacker.is_commander
            && commander_lethal_headroom(state, defender, attacker_id)
                .is_some_and(|headroom| blocked_damage.max(0) as u32 >= headroom)
    })
}

fn fallback_multiplayer_defender(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
) -> Option<PlayerId> {
    opponents.iter().copied().max_by(|left, right| {
        threat_level(state, player, *left)
            .total_cmp(&threat_level(state, player, *right))
            .then_with(|| right.cmp(left))
    })
}

fn reachable_player_defenders(input: &ExpandedComparisonInput<'_>) -> Vec<PlayerId> {
    let issued: Option<HashSet<PlayerId>> = match input.valid_attack_targets_by_attacker {
        Some(targets_by_attacker) => Some(
            input
                .candidates
                .iter()
                .filter_map(|attacker| targets_by_attacker.get(attacker))
                .flatten()
                .filter_map(|target| match target {
                    AttackTarget::Player(player) => Some(*player),
                    _ => None,
                })
                .collect(),
        ),
        None => input.valid_attack_targets.map(|targets| {
            targets
                .iter()
                .filter_map(|target| match target {
                    AttackTarget::Player(player) => Some(*player),
                    _ => None,
                })
                .collect()
        }),
    };
    input
        .opponents
        .iter()
        .copied()
        .filter(|opponent| {
            issued
                .as_ref()
                .is_none_or(|players| players.contains(opponent))
        })
        .collect()
}

fn preferred_attack_opponent(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    candidate_attackers: &[ObjectId],
) -> Option<PlayerId> {
    if opponents.is_empty() {
        return None;
    }
    if opponents.len() == 1 {
        return Some(opponents[0]);
    }

    if let Some(weakest) = weakest_lethal_opponent(state, opponents, candidate_attackers) {
        return Some(weakest);
    }

    multiplayer_pressure_target(state, player, opponents)
}

/// CR 702.16e + CR 702.16j: whether `defender`'s protection prevents all damage
/// `attacker` would deal to them (The One Ring, Teferi's Protection, Serra's
/// Emissary). The engine's `pre_replacement_damage_gate` applies the same query
/// to combat damage, so an attack into such a player deals nothing.
pub(crate) fn player_damage_prevented(
    state: &GameState,
    defender: PlayerId,
    attacker: ObjectId,
) -> bool {
    engine::game::static_abilities::player_protection_from(state, defender, Some(attacker))
}

/// Whether declaring `attacker` against `target` pays its controller off
/// through attack triggers rather than combat damage, so prevention (CR
/// 702.16j) doesn't make the attack pointless. Reads every attack trigger that
/// attack fires for that player, through the engine's own per-attack matcher
/// (`attack_trigger_matches_attack`, which also applies "attacks a player"
/// restrictions):
/// - the attacker's own — CR 508.3a "whenever [this creature] attacks"
///   (including "enters or attacks" and "attacks or blocks") and CR 508.3f +
///   CR 509.3g "attacks and isn't blocked";
/// - CR 603.2: each functioning permanent the same player controls whose
///   "whenever a creature you control attacks" matches it (Druids'
///   Repository, Mardu Ascendancy).
///
/// The triggers' values to that player (`resolved_ability_value_for_controller`)
/// are summed, and only a net gain counts: Ebonblade Reaper's "you lose half
/// your life" outweighs a Druids' Repository counter, Goblin Guide's land for
/// the defending player is worth nothing, and so is a recipient the parse
/// leaves unbound.
///
/// Not read: controller-scoped "whenever you attack" payoffs (CR 508.3d),
/// intervening-if conditions, and a targeted trigger's target availability —
/// against a protected player (CR 702.16j: can't be targeted) a damage
/// trigger such as Inferno Titan's still counts, even if only the attacker's
/// own side offers targets.
fn attack_trigger_payoff(state: &GameState, attacker: ObjectId, target: AttackTarget) -> bool {
    let Some(controller) = state.objects.get(&attacker).map(|obj| obj.controller) else {
        return false;
    };
    let mut value = 0.0;
    for source in state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| obj.controller == controller)
    {
        for active in engine::game::functioning_abilities::active_trigger_definitions(state, source)
        {
            let trigger = active.definition;
            let mode_fires = if matches!(trigger.valid_card, Some(TargetFilter::SelfRef)) {
                source.id == attacker
                    && matches!(
                        trigger.mode,
                        TriggerMode::Attacks
                            | TriggerMode::EntersOrAttacks
                            | TriggerMode::AttacksOrBlocks
                            | TriggerMode::AttackerUnblocked
                            | TriggerMode::AttackerUnblockedOnce
                    )
            } else {
                matches!(trigger.mode, TriggerMode::Attacks)
            };
            let fires = mode_fires
                && engine::game::triggers::attack_trigger_matches_attack(
                    state, source, trigger, attacker, target,
                );
            if !fires {
                continue;
            }
            if let Some(execute) = trigger.execute.as_deref() {
                let ability = engine::game::ability_utils::build_resolved_from_def(
                    execute, source.id, controller,
                );
                value += crate::policies::effect_classify::resolved_ability_value_for_controller(
                    state, &ability,
                );
            }
        }
    }
    value > 0.0
}

/// CR 702.16e + CR 702.16j: the opponents at least one candidate's combat
/// damage reaches.
fn damageable_opponents(
    state: &GameState,
    opponents: &[PlayerId],
    candidates: &[ObjectId],
) -> Vec<PlayerId> {
    opponents
        .iter()
        .copied()
        .filter(|&opponent| {
            candidates
                .iter()
                .any(|&id| !player_damage_prevented(state, opponent, id))
        })
        .collect()
}

/// CR 702.16e + CR 702.16j: the opponents an attack can do something to — at
/// least one candidate's combat damage reaches them, or a candidate's attack
/// triggers pay off whoever it attacks (`attack_trigger_payoff`).
fn attack_worthy_opponents(
    state: &GameState,
    opponents: &[PlayerId],
    candidates: &[ObjectId],
) -> Vec<PlayerId> {
    opponents
        .iter()
        .copied()
        .filter(|&opponent| {
            candidates.iter().any(|&id| {
                !player_damage_prevented(state, opponent, id)
                    || attack_trigger_payoff(state, id, AttackTarget::Player(opponent))
            })
        })
        .collect()
}

/// CR 702.16e + CR 702.16j: the power of `attackers` whose damage `opponent`
/// does not prevent.
fn reaching_power(state: &GameState, opponent: PlayerId, attackers: &[ObjectId]) -> i32 {
    let reaching: Vec<ObjectId> = attackers
        .iter()
        .copied()
        .filter(|&id| !player_damage_prevented(state, opponent, id))
        .collect();
    sum_power(state, &reaching)
}

/// CR 702.16e + CR 702.16j: the lowest-life opponent whose life the reaching
/// power of `attackers` covers. Every lethal read — the attack objective, the
/// defender preference, and the alpha-strike assignment — goes through this, so
/// a player who prevents the damage is never read as a kill.
fn weakest_lethal_opponent(
    state: &GameState,
    opponents: &[PlayerId],
    attackers: &[ObjectId],
) -> Option<PlayerId> {
    opponents
        .iter()
        .copied()
        .filter(|&opponent| {
            let life = state.players[opponent.0 as usize].life;
            life > 0 && reaching_power(state, opponent, attackers) >= life
        })
        .min_by_key(|&opponent| state.players[opponent.0 as usize].life)
}

/// `determine_attack_objective`'s lethal read.
fn lethal_on_damageable_opponent(
    state: &GameState,
    opponents: &[PlayerId],
    candidates: &[ObjectId],
) -> bool {
    weakest_lethal_opponent(state, opponents, candidates).is_some()
}

/// The attack targets the engine issued for `attacker`: its per-attacker
/// support when present (a missing key means none), else the aggregate list,
/// else the live defender universe.
fn attacker_legal_targets<'a>(
    targeting: &AttackTargetingContext<'a>,
    attackable: &'a [AttackTarget],
    attacker: ObjectId,
) -> &'a [AttackTarget] {
    match targeting.valid_attack_targets_by_attacker {
        Some(targets_by_attacker) => targets_by_attacker
            .get(&attacker)
            .map_or(&[], Vec::as_slice),
        None => targeting.valid_attack_targets.unwrap_or(attackable),
    }
}

/// Whether `attacker`'s combat damage would be dealt to `target`: a player only
/// when their protection doesn't prevent it; planeswalkers and battles carry
/// their own protection, which the block/damage evaluation already reads.
fn target_takes_damage_from(state: &GameState, target: AttackTarget, attacker: ObjectId) -> bool {
    match target {
        AttackTarget::Player(defender) => !player_damage_prevented(state, defender, attacker),
        AttackTarget::Planeswalker(_) | AttackTarget::Battle(_) => true,
    }
}

/// Whether declaring `attacker` can accomplish anything: some legal target
/// takes its damage, or the declaration itself triggers it.
fn attack_can_matter(
    state: &GameState,
    targeting: &AttackTargetingContext<'_>,
    attackable: &[AttackTarget],
    attacker: ObjectId,
) -> bool {
    attacker_legal_targets(targeting, attackable, attacker)
        .iter()
        .any(|&target| {
            target_takes_damage_from(state, target, attacker)
                || attack_trigger_payoff(state, attacker, target)
        })
}

/// CR 702.16e + CR 702.16j: settle each assignment against the engine-issued
/// legal targets and damage prevention.
///
/// A must-attack creature (CR 508.1d) keeps a legal assignment even when its
/// damage is prevented; an illegal one is repaired by `mandatory_repair_target`.
///
/// A voluntary attack stays when its target takes the damage or its attack
/// triggers pay off (`attack_trigger_payoff`). Otherwise it moves only to another
/// target with the same defending player (CR 508.5) — that player's
/// planeswalker or battle, defended by the blockers the attack was evaluated
/// against — or is dropped. It never moves to a different player, whose blocks
/// and value were never weighed for it.
fn retarget_prevented_player_attacks(
    state: &GameState,
    targeting: &AttackTargetingContext<'_>,
    attackable: &[AttackTarget],
    mandatory: &[ObjectId],
    assignments: Vec<(ObjectId, AttackTarget)>,
) -> Vec<(ObjectId, AttackTarget)> {
    assignments
        .into_iter()
        .filter_map(|(id, target)| {
            let legal = attacker_legal_targets(targeting, attackable, id);
            if mandatory.contains(&id) {
                return legal
                    .contains(&target)
                    .then_some(target)
                    .or_else(|| mandatory_repair_target(state, id, legal))
                    .map(|chosen| (id, chosen));
            }
            if legal.contains(&target)
                && (target_takes_damage_from(state, target, id)
                    || attack_trigger_payoff(state, id, target))
            {
                return Some((id, target));
            }
            let defender = engine::game::combat::defending_player_for_target(state, target);
            let same_defender = |other: &AttackTarget| {
                defender.is_some()
                    && engine::game::combat::defending_player_for_target(state, *other) == defender
            };
            legal
                .iter()
                .copied()
                .filter(same_defender)
                .find(|&other| {
                    target_takes_damage_from(state, other, id)
                        || attack_trigger_payoff(state, id, other)
                })
                .map(|chosen| (id, chosen))
        })
        .collect()
}

/// CR 508.1d + CR 508.1h: a must-attack requirement is met by any legal attack,
/// and the attacking player isn't required to pay an attack cost to meet it.
/// So repair an illegal mandatory assignment onto the first issued target that
/// costs nothing to attack, falling back to the first issued target. Repairing
/// onto a taxed target instead lets tax planning strip that attack, and engine
/// completion then replaces the whole declaration with its smallest free one.
fn mandatory_repair_target(
    state: &GameState,
    attacker: ObjectId,
    legal: &[AttackTarget],
) -> Option<AttackTarget> {
    legal
        .iter()
        .copied()
        .find(|target| {
            engine::game::combat::compute_attack_tax(state, &[(attacker, *target)]).is_none()
        })
        .or_else(|| legal.first().copied())
}

/// Assign each attacker to an opponent based on threat and lethal detection.
fn assign_attack_targets(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    attacking_ids: Vec<ObjectId>,
) -> Vec<(ObjectId, AttackTarget)> {
    let threat_ranked = threat_ranked_opponents(state, player, opponents);

    // Check for alpha-strike: can we eliminate the weakest opponent? Only power
    // that opponent doesn't prevent counts (CR 702.16e + CR 702.16j).
    if let Some(weak_opp) = weakest_lethal_opponent(state, opponents, &attacking_ids) {
        let weak_life = state.players[weak_opp.0 as usize].life;
        // Send enough to kill the weakest, rest to highest threat
        let target_weak = AttackTarget::Player(weak_opp);
        let primary_target = AttackTarget::Player(threat_ranked[0].0);
        let mut result = Vec::new();
        let mut allocated_power = 0;

        // Sort attackers by power (ascending) — send smallest first to just-kill threshold
        let mut sorted_attackers: Vec<(ObjectId, i32)> = attacking_ids
            .iter()
            .filter_map(|&id| state.objects.get(&id).map(|o| (id, assigned_damage(o))))
            .collect();
        sorted_attackers.sort_by_key(|&(_, p)| p);

        for (id, power) in sorted_attackers {
            if allocated_power < weak_life && !player_damage_prevented(state, weak_opp, id) {
                result.push((id, target_weak));
                allocated_power += power;
            } else {
                // If weakest IS the highest threat, keep sending there. An
                // attacker the weakest prevents stays aimed there too: it was
                // weighed against that player's blockers, not the primary's, so
                // the retarget either keeps it on that player's own planeswalker
                // or battle or drops it.
                let target = if weak_opp == threat_ranked[0].0
                    || player_damage_prevented(state, weak_opp, id)
                {
                    target_weak
                } else {
                    primary_target
                };
                result.push((id, target));
            }
        }
        return result;
    }

    // Default: pressure the next opponent in turn order unless one opponent is
    // a clear archenemy. This prevents every bot in a multiplayer pod from
    // dogpiling the same seat on small, noisy threat-score differences.
    let primary = AttackTarget::Player(
        multiplayer_pressure_target(state, player, opponents).unwrap_or(threat_ranked[0].0),
    );
    attacking_ids.into_iter().map(|id| (id, primary)).collect()
}

const MULTIPLAYER_FOCUS_THREAT_MARGIN: f64 = 0.18;

fn threat_ranked_opponents(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
) -> Vec<(PlayerId, f64)> {
    let mut ranked: Vec<_> = opponents
        .iter()
        .map(|&opp| (opp, threat_level(state, player, opp)))
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ranked
}

fn multiplayer_pressure_target(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
) -> Option<PlayerId> {
    let ranked = threat_ranked_opponents(state, player, opponents);
    let (top, top_score) = ranked.first().copied()?;
    if ranked.len() == 1 {
        return Some(top);
    }

    let second_score = ranked[1].1;
    if top_score - second_score >= MULTIPLAYER_FOCUS_THREAT_MARGIN {
        return Some(top);
    }

    let next = players::next_player(state, player);
    if opponents.contains(&next) {
        Some(next)
    } else {
        Some(top)
    }
}

/// Backward-compatible wrapper: returns just attacker IDs (all targeting first opponent).
pub fn choose_attackers(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    choose_attackers_with_targets(state, player)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

#[cfg(test)]
thread_local! {
    /// Test witness: one count per creature (blocker or attacker) the block search evaluates.
    static BLOCK_SEARCH_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Choose blocker assignments to minimize damage.
/// Assigns deathtouch creatures to highest-value attackers.
/// Prefers blocks where the blocker survives.
pub fn choose_blockers(
    state: &GameState,
    player: PlayerId,
    attacker_ids: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    choose_blockers_with_profile(state, player, attacker_ids, &AiProfile::default(), None)
}

/// CR 509.1a-c: the AI's complete blocker declaration. When a blocker cap binds and the
/// engine-completed declaration leaves lethal damage (CR 510.1c), prefer a legal
/// declaration within the cap that keeps the defender alive.
pub(crate) fn choose_blocker_declaration(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    valid_block_targets: &HashMap<ObjectId, Vec<ObjectId>>,
    features: &DeckFeatures,
) -> GameAction {
    let action =
        choose_blocker_declaration_ungated(state, player, profile, valid_block_targets, features);
    let action = gate_blocker_declaration(state, player, action);
    drop_idle_gang_blockers(state, player, action)
}

/// Drop the bodies that a gang on an indestructible attacker without trample does not need.
/// Lethal damage does not destroy it (CR 702.12b). Under normal combat damage assignment, the
/// fewest legal blockers already stop its damage from reaching what it attacked (CR 510.1c). The
/// cheapest ones fill that number, and of the rest the idle ones leave. When the engine refuses a
/// smaller declaration, because a blocker must block or its partner can't block alone
/// (CR 509.1b-c), the rest of that gang stays as planned.
///
/// Only indestructible in the attacker's `base_keywords` counts. A lord that lends it can
/// die in this same combat, and then the gang's damage does destroy the attacker. The gang
/// also stays:
///
/// - When a trigger watches the attacker become blocked, because it could give it trample.
/// - When a delayed trigger is waiting, because it could wait for a body's damage or death
///   (CR 603.7).
/// - In front of an attacking band, because its bodies block every creature in the band
///   (CR 702.22h).
/// - When "bands with other" lets the defending player divide the attacker's damage.
///
/// A single body with banding does that too (CR 702.22j), so the cheapest one stays next to two
/// or more others, because then one of them can take all the damage. If the gang can take it
/// all together and survive, or if the engine can't tell, each body that may be able to take a
/// share of it stays.
///
/// A trigger that an opponent controls, such as Stuffy Doll's, can turn the damage of a body
/// against that opponent. That keeps the body only if it is what makes an opponent lose the game
/// in this combat, or makes one more of their creatures leave the battlefield. The same goes for
/// damage that is not all dealt to the attacker, because another creature is dealt it, as with
/// Palisade Giant (CR 614.9), or something else happens instead, as with Weeping Angel.
///
/// A player with a teammate keeps every gang, because the engine may accept a declaration
/// that the teammate then has to complete (CR 805.10d).
fn drop_idle_gang_blockers(state: &GameState, player: PlayerId, action: GameAction) -> GameAction {
    let GameAction::DeclareBlockers { mut assignments } = action else {
        return action;
    };
    let mut attackers: Vec<ObjectId> = assignments.iter().map(|&(_, attacker)| attacker).collect();
    attackers.sort_unstable();
    attackers.dedup();
    attackers.retain(|&id| {
        let blockers = assignments.iter().filter(|&&(_, target)| target == id);
        let banded = state.combat.as_ref().is_some_and(|combat| {
            combat.attackers.iter().any(|info| {
                info.object_id == id
                    && info
                        .band_id
                        .is_some_and(|band| band_members(combat, band).len() > 1)
            })
        });
        blockers.count() > 1
            && !banded
            && state.objects.get(&id).is_some_and(|attacker| {
                attacker.has_keyword(&Keyword::Indestructible)
                    && attacker.base_keywords.contains(&Keyword::Indestructible)
                    && !attacker.has_keyword(&Keyword::Trample)
            })
    });
    if attackers.is_empty()
        || !state.delayed_triggers.is_empty()
        || !players::teammates(state, player).is_empty()
    {
        return GameAction::DeclareBlockers { assignments };
    }
    // The planned blocks, made on a copy: there the engine can answer a trigger's filter that
    // asks for a blocking creature.
    let mut planned = state.clone();
    if declare_blockers_for_player(&mut planned, player, &assignments, &mut Vec::new()).is_err() {
        return GameAction::DeclareBlockers { assignments };
    }
    attackers.retain(|&id| {
        !functioning_triggers(&planned).any(|(source, trigger)| {
            matches!(
                gang_cue(trigger),
                GangCue::BecomesBlocked | GangCue::BlocksOrBecomesBlocked
            ) && assignments
                .iter()
                .filter(|&&(_, target)| target == id)
                .any(|&(body, _)| trigger_watches(&planned, source, trigger, id, body))
        })
    });
    let restrictions = BlockRestrictions::from_statics(state);
    let mut damage = CombatDamageForecast::new(state);
    // The shares of a gang with banding have their own allowance, so that they don't use up the
    // combats that `gain_from_block` may need.
    let mut shares = CombatDamageForecast::new(state);
    for attacker in attackers {
        let mut gang: Vec<(ObjectId, f64)> = assignments
            .iter()
            .filter(|&&(_, target)| target == attacker)
            .map(|&(blocker, _)| (blocker, evaluate_creature(state, blocker)))
            .collect();
        let bodies: Vec<ObjectId> = gang.iter().map(|&(blocker, _)| blocker).collect();
        let floor = min_blockers_required_from_precomputed(state, attacker, &restrictions);
        let excess = gang.len().saturating_sub(floor as usize);
        if excess == 0 || has_bands_with_other_damage_assignment_group(state, &bodies) {
            continue;
        }
        gang.sort_by(|a, b| b.1.total_cmp(&a.1));
        let banding = gang
            .iter()
            .rev()
            .map(|&(blocker, _)| blocker)
            .find(|&id| has_banding(state, id));
        let sharing = match banding {
            Some(_) => bodies_that_share_damage(state, &mut shares, &bodies, attacker),
            None => Vec::new(),
        };
        let mut idle: Vec<ObjectId> = gang
            .into_iter()
            .take(excess)
            .map(|(blocker, _)| blocker)
            .filter(|&id| {
                !sharing.contains(&id)
                    && blocker_is_idle(&planned, &mut damage, &assignments, id, attacker)
            })
            .collect();
        if idle.is_empty() {
            continue;
        }
        // The cheapest body with banding is the last one to go.
        idle.sort_by_key(|&id| Some(id) == banding);
        // Whether some damage of the gang may not be dealt to the attacker.
        let diverted = bodies.iter().any(|&body| {
            combat_damage_recipient(&planned, body, attacker) != Some(TargetRef::Object(attacker))
        });
        // What `assignments` gains, if it is known already.
        let mut gained = None;
        for blocker in idle {
            let mut smaller = assignments.clone();
            smaller.retain(|&pair| pair != (blocker, attacker));
            let left = smaller.iter().filter(|&&(_, target)| target == attacker);
            if Some(blocker) == banding && left.count() > 1 {
                break;
            }
            if validate_block_declaration_for_apply(state, player, &smaller).is_err() {
                break;
            }
            let watched = functioning_triggers(&planned).any(|(source, trigger)| {
                source.controller != player
                    && !matches!(gang_cue(trigger), GangCue::Later)
                    && trigger_notices_body(
                        &planned,
                        &assignments,
                        source,
                        trigger,
                        blocker,
                        attacker,
                    )
            });
            let known = gained.take();
            if watched || diverted {
                let all = known
                    .unwrap_or_else(|| gain_from_block(state, &mut damage, player, &assignments));
                if all > BlockGain::default() {
                    let fewer = gain_from_block(state, &mut damage, player, &smaller);
                    gained = Some(all.max(fewer));
                    if fewer < all {
                        continue;
                    }
                }
            }
            assignments = smaller;
        }
    }
    GameAction::DeclareBlockers { assignments }
}

/// Whether `blocker` is known to add nothing to a gang on an indestructible attacker. It
/// adds something if its damage is dealt as -1/-1 counters (CR 120.3d) or if it has lifelink
/// (CR 702.15b). It may also add something if the attacker puts -1/-1 counters on it, because a
/// trigger could look for them, if any effect prevents or turns into something else the damage it
/// is dealt, if one with a limit redirects all of it, or if a player would have to choose which
/// effect applies first to that damage (CR 616.1). An effect that only changes the amount of that
/// damage, or redirects it without a limit, doesn't count. Effects that prevent, redirect or
/// replace the damage that the blocker deals aren't read here: [`gain_from_block`] says what comes
/// of them.
///
/// It also counts as adding something if a trigger that its controller controls could notice it.
/// Such a trigger may still give nothing: its effect, the amount of damage it asks for, how
/// often it can trigger and most of its conditions aren't read.
fn blocker_is_idle(
    planned: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    assignments: &[(ObjectId, ObjectId)],
    blocker: ObjectId,
    attacker: ObjectId,
) -> bool {
    let Some(object) = planned.objects.get(&blocker) else {
        return false;
    };
    if combat_damage_recipient(planned, attacker, blocker).is_none()
        || object.has_keyword(&Keyword::Lifelink)
        || damage.results_in_counters(blocker, &TargetRef::Object(attacker), None) != Some(false)
        || damage.results_in_counters(attacker, &TargetRef::Object(blocker), None) != Some(false)
    {
        return false;
    }
    !functioning_triggers(planned).any(|(source, trigger)| {
        source.controller == object.controller
            && trigger_notices_body(planned, assignments, source, trigger, blocker, attacker)
    })
}

/// Whether `trigger` works in this turn and could notice that `blocker` is in a gang on
/// `attacker`. By its [`GangCue`]:
///
/// - `Blocks`, `BlocksOrBecomesBlocked`, `DealsDamage`, `TakesDamage` and `Leaves` do if they
///   watch this creature. They also do if their source is a declared blocker that they watch,
///   because its effect could count the others.
/// - `DealsDamage` and `TakesDamage` also do if they watch the attacker, and `Leaves` if it
///   watches an Aura attached to this creature (CR 704.5m) that isn't bestowed (CR 702.103f).
/// - `HauntedDeath` does if this creature is the haunted one and could die, which it can't if it
///   would go somewhere else (CR 700.4). `Later` always does.
fn trigger_notices_body(
    planned: &GameState,
    assignments: &[(ObjectId, ObjectId)],
    source: &GameObject,
    trigger: &TriggerDefinition,
    blocker: ObjectId,
    attacker: ObjectId,
) -> bool {
    let (controller, active) = (source.controller, planned.active_player);
    let other_turn = controller != active && trigger.condition.as_ref().is_some_and(needs_own_turn);
    if other_turn || !phase_trigger_scoped_to_turn_of(planned, trigger, controller, active) {
        return false;
    }
    let watches = |body, opposite| trigger_watches(planned, source, trigger, body, opposite);
    let noticed = || {
        watches(blocker, attacker)
            || assignments
                .iter()
                .any(|&(body, opposite)| body == source.id && watches(body, opposite))
    };
    match gang_cue(trigger) {
        // `drop_idle_gang_blockers` keeps the whole gang if one watches the attacker.
        GangCue::BecomesBlocked | GangCue::Unrelated => false,
        GangCue::Blocks | GangCue::BlocksOrBecomesBlocked => noticed(),
        GangCue::DealsDamage | GangCue::TakesDamage => noticed() || watches(attacker, blocker),
        GangCue::Leaves => {
            let attached = planned.objects.get(&blocker);
            let mut auras = attached
                .into_iter()
                .flat_map(|object| &object.attachments)
                .filter(|id| {
                    planned.objects.get(id).is_some_and(|aura| {
                        is_aura_subtype(&aura.card_types.subtypes) && aura.bestow_form.is_none()
                    })
                });
            noticed() || auras.any(|&id| watches(id, attacker))
        }
        GangCue::HauntedDeath => {
            haunted_creature(planned, source.id) == Some(blocker)
                && zone_after_death(planned, blocker).is_none_or(|zone| zone == Zone::Graveyard)
        }
        GangCue::Later => true,
    }
}

/// The order in which an opponent puts its triggers on the stack (CR 603.3b).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TriggerOrder {
    /// The first one that the engine offers.
    First,
    /// The last one that the engine offers, which is the opposite.
    Last,
}

/// What an opponent does with its effects that say "you may".
#[derive(Clone, Copy, PartialEq, Eq)]
enum OptionalEffects {
    Accept,
    Decline,
}

/// What a declaration of blockers gains in this combat. A gain in the first field is worth more
/// than any in the second.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct BlockGain {
    /// How many opponents lose the game (CR 704.5a).
    opponents_beaten: usize,
    /// How many of the opponents' creatures leave the battlefield.
    creatures_removed: usize,
}

/// What `player` gains in this combat if it declares `assignments`. The engine plays combat out on
/// a copy for each [`TriggerOrder`] and each choice of [`OptionalEffects`], so it is the engine
/// that works out who is dealt damage and how much. The lowest gain counts, because the opponents
/// choose what suits them.
///
/// Nothing is gained if `player` loses too, if a copy doesn't get to the end of combat damage, or
/// if `damage` allows no more copies.
fn gain_from_block(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    player: PlayerId,
    assignments: &[(ObjectId, ObjectId)],
) -> BlockGain {
    let mut lowest: Option<BlockGain> = None;
    for order in [TriggerOrder::First, TriggerOrder::Last] {
        for optional in [OptionalEffects::Accept, OptionalEffects::Decline] {
            let played = damage
                .reserve_projection()
                .and_then(|()| play_out_block(state, player, assignments, order, optional))
                .filter(|board| players::is_alive(board, player));
            let Some(board) = played else {
                return BlockGain::default();
            };
            let opponents = players::opponents(state, player);
            let beaten = opponents
                .iter()
                .filter(|&&seat| !players::is_alive(&board, seat));
            let removed = state.battlefield.iter().filter(|&id| {
                let creature = state.objects.get(id).is_some_and(|object| {
                    opponents.contains(&object.controller)
                        && object.card_types.core_types.contains(&CoreType::Creature)
                });
                creature && !board.battlefield.contains(id)
            });
            let gain = BlockGain {
                opponents_beaten: beaten.count(),
                creatures_removed: removed.count(),
            };
            if gain == BlockGain::default() {
                return gain;
            }
            lowest = Some(lowest.map_or(gain, |lowest| lowest.min(gain)));
        }
    }
    lowest.unwrap_or_default()
}

/// `state` after the combat damage, if `player` declares `assignments` and every player passes
/// priority (CR 117.4). `player` pays a block tax if it can. The opponents aim at `player` if
/// they can, and use their triggers as `order` and `optional` say. Nobody aims at itself if it
/// can aim at something else. Any other prompt gets its first legal answer, so the players that
/// have yet to declare blockers don't block unless they must.
fn play_out_block(
    state: &GameState,
    player: PlayerId,
    assignments: &[(ObjectId, ObjectId)],
    order: TriggerOrder,
    optional: OptionalEffects,
) -> Option<GameState> {
    let damage_is_done = |board: &GameState| match &board.waiting_for {
        WaitingFor::GameOver { .. } => true,
        WaitingFor::Priority { .. } => {
            let combat = board.combat.as_ref();
            board.stack.is_empty() && combat.is_none_or(|combat| combat.regular_damage_done)
        }
        _ => false,
    };
    let mut declaration = Some(GameAction::DeclareBlockers {
        assignments: assignments.to_vec(),
    });
    let choose = |board: &GameState, prompt: &WaitingFor| {
        let chooser = prompt.acting_player();
        let opposes = chooser != Some(player);
        let mut answers = legal_actions(board);
        answers.sort_by_key(|answer| match answer {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(seat)),
            } if chooser == Some(*seat) => 2,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(seat)),
            } if *seat == player => 0,
            GameAction::DecideOptionalEffect { accept } if opposes => {
                i32::from(*accept != (optional == OptionalEffects::Accept))
            }
            _ => 1,
        });
        let last = opposes && order == TriggerOrder::Last;
        if last && matches!(prompt, WaitingFor::OrderTriggers { .. }) {
            return answers.pop();
        }
        answers.into_iter().next()
    };
    let answer = |board: &GameState| {
        declaration.take().or_else(|| match &board.waiting_for {
            WaitingFor::Priority { .. } => Some(GameAction::PassPriority),
            WaitingFor::CombatTaxPayment { player: payer, .. } if *payer == player => {
                Some(GameAction::PayCombatTax {
                    accept: pending_combat_tax_is_affordable(board),
                })
            }
            prompt => choose(board, prompt),
        })
    };
    manland::settle(state.clone(), damage_is_done, answer)
}

/// The creatures in `gang` that may be able to take a share of `attacker`'s combat damage, if their
/// controller can divide it so that all of them survive, or if a [`damage_survived`] is unknown.
/// None of them if some have to die.
///
/// They take it one after another on the same board, so what one of them uses up of a shield is
/// gone for the others (CR 615.7). The shares of both hits of an attacker with double strike are
/// added up, without looking at how much of each hit they are.
fn bodies_that_share_damage(
    state: &GameState,
    forecast: &mut CombatDamageForecast<'_>,
    gang: &[ObjectId],
    attacker: ObjectId,
) -> Vec<ObjectId> {
    let needed = combat_hits(state, attacker).map_or(0, |(amount, hits)| amount * hits);
    let mut board = state.clone();
    let shares: Vec<(ObjectId, Option<u32>)> = gang
        .iter()
        .map(|&id| (id, damage_survived(&mut board, forecast, id, attacker)))
        .collect();
    let survived = shares.iter().filter_map(|&(_, share)| share);
    if survived.fold(0, u32::saturating_add) < needed
        && shares.iter().all(|(_, share)| share.is_some())
    {
        return Vec::new();
    }
    let sharing = shares.into_iter().filter(|&(_, share)| share != Some(0));
    sharing.map(|(id, _)| id).collect()
}

/// The combat damage that `creature` assigns in one hit, which is its power (CR 510.1a) unless an
/// effect says otherwise (CR 613.11), and how many hits it has: with double strike it has two
/// (CR 702.4b).
fn combat_hits(state: &GameState, creature: ObjectId) -> Option<(u32, u32)> {
    let object = state.objects.get(&creature)?;
    let hits = 1 + u32::from(object.has_keyword(&Keyword::DoubleStrike));
    Some((combat_damage_amount(object), hits))
}

/// How much of `attacker`'s combat damage `body` can be assigned on `board` and survive. Each hit
/// gives it the greatest share that it survives after the hits before (CR 702.4b). `board` keeps
/// what those shares use up of the effects on them, such as part of a shield (CR 615.7), but not
/// the damage. There is no limit if the body is indestructible. `None` if it depends on a share
/// that [`damage_after_effects`] doesn't know. An effect that would replace its destruction isn't
/// read.
///
/// It assumes that a greater share isn't dealt less, so each try halves what is left.
fn damage_survived(
    board: &mut GameState,
    forecast: &mut CombatDamageForecast<'_>,
    body: ObjectId,
    attacker: ObjectId,
) -> Option<u32> {
    let target = board.objects.get(&body)?;
    let source = board.objects.get(&attacker)?;
    if target.has_keyword(&Keyword::Indestructible) {
        return Some(u32::MAX);
    }
    let (amount, hits) = combat_hits(board, attacker)?;
    let deathtouch = source.has_keyword(&Keyword::Deathtouch);
    let none = AssignedThisStep::default();
    let mut lethal = combat_lethal_damage_remaining(board, body, deathtouch, none);
    let mut survived = 0;
    for _ in 0..hits {
        // The greatest share that it is known to survive, and the least one that it isn't.
        let (mut share, mut limit) = (0, amount + 1);
        // Whether it is known to die from `limit`, or `limit` is more than the attacker assigns.
        let mut limited = true;
        let (mut dealt, mut after) = (0, None);
        let mut next = amount;
        while next > share {
            match damage_after_effects(board, forecast, attacker, body, next) {
                Some(hit) if hit.0 < lethal => {
                    share = next;
                    (dealt, after) = hit;
                }
                hit => {
                    limit = next;
                    limited = hit.is_some();
                }
            }
            next = share + (limit - share) / 2;
        }
        if !limited {
            return None;
        }
        survived += share;
        lethal -= dealt;
        if let Some(after) = after {
            *board = after;
        }
    }
    Some(survived)
}

/// How much of `amount` combat damage from `source` to the creature `target` is left after the
/// effects that change or prevent it, and the board after them if there are any. Damage that is
/// redirected whole, as by Palisade Giant, still counts (CR 614.9), but not what an effect with a
/// limit redirects, such as Harm's Way. `None` if a player would have to choose which effect
/// applies first (CR 616.1), if one of them also does something else (CR 615.5), as with Test of
/// Faith, or if `forecast` allows no more probes.
fn damage_after_effects(
    board: &GameState,
    forecast: &mut CombatDamageForecast<'_>,
    source: ObjectId,
    target: ObjectId,
    amount: u32,
) -> Option<(u32, Option<GameState>)> {
    let hit = combat_hit(board, source, target, amount);
    if find_applicable_replacements(board, &hit, replacement_registry()).is_empty() {
        return Some((amount, None));
    }
    forecast.reserve_projection()?;
    let mut after = board.clone();
    let left = match replace_event(&mut after, hit, &mut Vec::new()) {
        ReplacementResult::Execute(ProposedEvent::Damage { amount, .. }) => amount,
        ReplacementResult::Prevented => 0,
        ReplacementResult::Execute(_) | ReplacementResult::NeedsChoice(_) => return None,
    };
    (!after.has_post_replacement_drain()).then_some((left, Some(after)))
}

/// Who is dealt `source`'s combat damage if it assigns it all to the creature `target`, in
/// whatever amount. `None` if an effect prevents some of it or turns it into something else, if one
/// with a limit redirects all of it, or if a player would have to choose which effect applies
/// first (CR 616.1).
fn combat_damage_recipient(
    state: &GameState,
    source: ObjectId,
    target: ObjectId,
) -> Option<TargetRef> {
    let amount = combat_hits(state, source).map_or(1, |(amount, _)| amount.max(1));
    let hit = combat_hit(state, source, target, amount);
    if find_applicable_replacements(state, &hit, replacement_registry()).is_empty() {
        return Some(TargetRef::Object(target));
    }
    let mut events = Vec::new();
    let result = replace_event(&mut state.clone(), hit, &mut events);
    let prevented = |event: &GameEvent| matches!(event, GameEvent::DamagePrevented { .. });
    match result {
        ReplacementResult::Execute(ProposedEvent::Damage { target, .. })
            if !events.iter().any(prevented) =>
        {
            Some(target)
        }
        ReplacementResult::Execute(_)
        | ReplacementResult::Prevented
        | ReplacementResult::NeedsChoice(_) => None,
    }
}

/// `source` would deal `amount` combat damage to the creature `target`. Some shields work only
/// against the source that was chosen for them (CR 609.7a), so it says which object it is.
fn combat_hit(state: &GameState, source: ObjectId, target: ObjectId, amount: u32) -> ProposedEvent {
    let incarnation = state.objects.get(&source).map(|object| object.incarnation);
    ProposedEvent::Damage {
        source_id: source,
        target: TargetRef::Object(target),
        amount,
        is_combat: true,
        source_name: None,
        source_incarnation: incarnation,
        applied: HashSet::new(),
    }
}

/// Whether `condition` holds only in the turn of the trigger's controller.
fn needs_own_turn(condition: &TriggerCondition) -> bool {
    match condition {
        TriggerCondition::DuringPlayersTurn { player } => *player == PlayerFilter::Controller,
        TriggerCondition::EventTime { condition } => needs_own_turn(condition),
        _ => false,
    }
}

/// How a gang on an indestructible attacker can set off a trigger.
enum GangCue {
    /// A creature blocks.
    Blocks,
    /// The attacker becomes blocked.
    BecomesBlocked,
    /// Either of those two.
    BlocksOrBecomesBlocked,
    /// A creature deals damage.
    DealsDamage,
    /// A creature is dealt damage, or that damage removes counters from it.
    TakesDamage,
    /// A permanent leaves the battlefield.
    Leaves,
    /// The creature that the source haunts dies (CR 702.55c).
    HauntedDeath,
    /// It triggers at a later time, whatever the gang does, and it could count the creatures
    /// that died.
    Later,
    /// The gang can't set it off, or only through another trigger or a lifelink that is
    /// judged on its own, or its effect is no reason to keep a body.
    Unrelated,
}

/// The [`GangCue`] of a trigger. No arm is a wildcard, so that a new [`TriggerMode`] doesn't
/// compile until someone decides whether a gang can set it off.
fn gang_cue(trigger: &TriggerDefinition) -> GangCue {
    match &trigger.mode {
        TriggerMode::Blocks | TriggerMode::BlockersDeclared | TriggerMode::AttacksOrBlocks => {
            GangCue::Blocks
        }
        TriggerMode::BecomesBlocked
        | TriggerMode::AttackerBlocked
        | TriggerMode::AttackerBlockedOnce
        | TriggerMode::AttackerBlockedByCreature => GangCue::BecomesBlocked,
        TriggerMode::BlocksOrBecomesBlocked => GangCue::BlocksOrBecomesBlocked,

        // CR 120.2a: blockers and attackers deal combat damage.
        TriggerMode::DamageDone
        | TriggerMode::DamageDoneOnce
        | TriggerMode::DamageAll
        | TriggerMode::DamageDealtOnce
        | TriggerMode::ExcessDamage
        | TriggerMode::DamageReceived
        | TriggerMode::DamagePreventedOnce
        | TriggerMode::ExcessDamageAll
            if trigger.damage_kind == DamageKindFilter::NoncombatOnly =>
        {
            GangCue::Unrelated
        }
        TriggerMode::DamageDone
        | TriggerMode::DamageDoneOnce
        | TriggerMode::DamageAll
        | TriggerMode::DamageDealtOnce
        | TriggerMode::ExcessDamage => GangCue::DealsDamage,
        TriggerMode::DamageReceived
        | TriggerMode::DamagePreventedOnce
        | TriggerMode::ExcessDamageAll => GangCue::TakesDamage,
        // The engine sets it off only for damage to a player, and one more blocker doesn't
        // change that.
        TriggerMode::DamageDoneOnceByController => GangCue::Unrelated,

        // Combat damage puts counters on a blocker only if it is dealt as counters or if an
        // effect prevents or replaces it, and `blocker_is_idle` keeps the body without this.
        TriggerMode::CounterAdded
        | TriggerMode::CounterAddedOnce
        | TriggerMode::CounterAddedAll
        | TriggerMode::CounterTypeAddedAll => GangCue::Unrelated,
        // Damage to a creature removes no other counters: only loyalty, if it is also a
        // planeswalker (CR 120.3c), and shield counters (CR 122.1c). If an effect prevents the
        // damage and removes others, such as Protean Hydra's, `blocker_is_idle` keeps the body.
        TriggerMode::CounterRemoved | TriggerMode::CounterRemovedOnce
            if trigger.counter_filter.as_ref().is_some_and(|filter| {
                !matches!(
                    filter.counter_type,
                    CounterType::Loyalty | CounterType::Shield
                )
            }) =>
        {
            GangCue::Unrelated
        }
        TriggerMode::CounterRemoved | TriggerMode::CounterRemovedOnce => GangCue::TakesDamage,

        TriggerMode::ChangesZone
        | TriggerMode::ChangesZoneAll
        | TriggerMode::LeavesBattlefield
        | TriggerMode::Destroyed
        | TriggerMode::Exiled => GangCue::Leaves,
        TriggerMode::HauntedCreatureDies => GangCue::HauntedDeath,

        // `Immediate` and `Always` match any event.
        TriggerMode::Phase
        | TriggerMode::TurnBegin
        | TriggerMode::Immediate
        | TriggerMode::Always => GangCue::Later,

        // An Equipment that loses its host this way only destroys or sacrifices that host.
        TriggerMode::Unattach => GangCue::Unrelated,
        // A body that dies can end its control of a permanent, which is no gain.
        TriggerMode::ChangesController { .. } => GangCue::Unrelated,
        // A state that a dead body can bring about, such as "you control no creatures", only
        // makes its source be sacrificed.
        TriggerMode::StateCondition => GangCue::Unrelated,
        // The engine never sets these off.
        TriggerMode::AsSetInMotion | TriggerMode::Unknown(_) => GangCue::Unrelated,
        // Only the half on entering. The engine adds the other as `HauntedCreatureDies`.
        TriggerMode::EntersOrHauntedCreatureDies => GangCue::Unrelated,

        TriggerMode::SpellCast
        | TriggerMode::SpellCopy
        | TriggerMode::SpellCastOrCopy
        | TriggerMode::AbilityCast
        | TriggerMode::AbilityResolves
        | TriggerMode::AbilityTriggered { .. }
        | TriggerMode::SpellAbilityCast
        | TriggerMode::SpellAbilityCopy
        | TriggerMode::Countered
        | TriggerMode::Attacks
        | TriggerMode::AttackersDeclared
        | TriggerMode::YouAttack
        | TriggerMode::YouAttackUnblocked
        | TriggerMode::AttackersDeclaredOneTarget
        | TriggerMode::AttackerUnblocked
        | TriggerMode::AttackerUnblockedOnce
        | TriggerMode::CounterPlayerAddedAll
        | TriggerMode::Sacrificed
        | TriggerMode::SacrificedOnce
        | TriggerMode::Taps
        | TriggerMode::TapsForMana
        | TriggerMode::TapAll
        | TriggerMode::Untaps
        | TriggerMode::UntapAll
        | TriggerMode::BecomesTarget
        | TriggerMode::BecomesTargetOnce
        | TriggerMode::Drawn
        | TriggerMode::Discarded
        | TriggerMode::DiscardedAll
        | TriggerMode::Milled
        | TriggerMode::MilledOnce
        | TriggerMode::MilledAll
        | TriggerMode::Revealed
        | TriggerMode::Shuffled
        | TriggerMode::LifeGained
        | TriggerMode::LifeLost
        | TriggerMode::LifeLostAll
        | TriggerMode::LifeChanged
        | TriggerMode::PayLife
        | TriggerMode::PayCumulativeUpkeep
        | TriggerMode::PayEcho
        | TriggerMode::TokenCreated
        | TriggerMode::TokenCreatedOnce
        | TriggerMode::TurnFaceUp
        | TriggerMode::Transformed
        | TriggerMode::PhaseIn
        | TriggerMode::PhaseOut
        | TriggerMode::PhaseOutAll
        | TriggerMode::NewGame
        | TriggerMode::BecomeMonarch
        | TriggerMode::TakesInitiative
        | TriggerMode::LosesGame
        | TriggerMode::Championed
        | TriggerMode::Exerted
        | TriggerMode::Crewed
        | TriggerMode::Crews
        | TriggerMode::Saddled
        | TriggerMode::Saddles
        | TriggerMode::SaddlesOrCrews
        | TriggerMode::Cycled
        | TriggerMode::CycledOrDiscarded
        | TriggerMode::NinjutsuActivated
        | TriggerMode::KeywordAbilityActivated(_)
        | TriggerMode::AbilityActivated
        | TriggerMode::LoyaltyAbilityActivated
        | TriggerMode::Evolve
        | TriggerMode::Evolved
        | TriggerMode::GotchaSaid
        | TriggerMode::Touched
        | TriggerMode::Explored { .. }
        | TriggerMode::Exploited
        | TriggerMode::Enlisted
        | TriggerMode::ManaAdded
        | TriggerMode::ManaAbilityProduced
        | TriggerMode::ManaExpend
        | TriggerMode::LandPlayed
        | TriggerMode::PlayCard
        | TriggerMode::Attached
        | TriggerMode::Adapt
        | TriggerMode::Connives
        | TriggerMode::Foretell
        | TriggerMode::Investigated
        | TriggerMode::DungeonCompleted
        | TriggerMode::RoomEntered
        | TriggerMode::PlanarDice
        | TriggerMode::Planeswalked { .. }
        | TriggerMode::ChaosEnsues
        | TriggerMode::RolledDie
        | TriggerMode::RolledDieOnce
        | TriggerMode::FlippedCoin
        | TriggerMode::Clashed
        | TriggerMode::DayTimeChanges
        | TriggerMode::ClassLevelGained
        | TriggerMode::Copied
        | TriggerMode::ConjureAll
        | TriggerMode::Vote
        | TriggerMode::BecomeRenowned
        | TriggerMode::BecomeMonstrous
        | TriggerMode::Proliferate
        | TriggerMode::RingTemptsYou
        | TriggerMode::Surveil
        | TriggerMode::Scry
        | TriggerMode::PlayerPerformedAction
        | TriggerMode::Fight
        | TriggerMode::FightOnce
        | TriggerMode::Abandoned
        | TriggerMode::CaseSolved
        | TriggerMode::ClaimPrize
        | TriggerMode::CollectEvidence
        | TriggerMode::CommitCrime
        | TriggerMode::CrankContraption
        | TriggerMode::Devoured
        | TriggerMode::Discover
        | TriggerMode::Forage
        | TriggerMode::FullyUnlock
        | TriggerMode::GiveGift
        | TriggerMode::ManifestDread
        | TriggerMode::Mentored
        | TriggerMode::Mutates
        | TriggerMode::SearchedLibrary
        | TriggerMode::SeekAll
        | TriggerMode::SetInMotion
        | TriggerMode::Specializes
        | TriggerMode::Stationed
        | TriggerMode::Trains
        | TriggerMode::UnlockDoor
        | TriggerMode::VisitAttraction
        | TriggerMode::BecomesCrewed
        | TriggerMode::BecomesPlotted
        | TriggerMode::BecomesSaddled
        | TriggerMode::EntersOrAttacks
        | TriggerMode::Airbend
        | TriggerMode::Earthbend
        | TriggerMode::Firebend
        | TriggerMode::Waterbend
        | TriggerMode::ElementalBend
        | TriggerMode::FinalSagaChapterAbility { .. } => GangCue::Unrelated,
    }
}

/// Every trigger that functions from the zone its source is in, such as an emblem's (CR 114.4),
/// and every one of a permanent that is about something leaving the battlefield. The
/// permanent's own "dies" trigger lists the graveyard as its zone.
fn functioning_triggers(
    state: &GameState,
) -> impl Iterator<Item = (&GameObject, &TriggerDefinition)> {
    state.objects.values().flat_map(move |source| {
        active_trigger_definitions(state, source)
            .map(|active| active.definition)
            .filter(|trigger| {
                trigger_definition_functions_in_zone(trigger, source.zone)
                    || source.zone == Zone::Battlefield
                        && matches!(gang_cue(trigger), GangCue::Leaves)
            })
            .map(move |trigger| (source, trigger))
    })
}

/// Whether `trigger` would see `subject` block, become blocked, deal or be dealt damage, or
/// die, whichever its [`GangCue`] is. `opposite` is the creature that `subject` blocks or is
/// blocked by. A trigger without a filter counts as one that watches every object. A
/// face-down creature is judged by its face-down characteristics.
fn trigger_watches(
    state: &GameState,
    source: &GameObject,
    trigger: &TriggerDefinition,
    subject: ObjectId,
    opposite: ObjectId,
) -> bool {
    let context = FilterContext::from_source(state, source.id);
    let fits =
        |id: ObjectId, filter: &TargetFilter| matches_target_filter(state, id, filter, &context);
    let card = trigger.valid_card.as_ref();
    let target = trigger.valid_target.as_ref();
    match gang_cue(trigger) {
        // `valid_target` is the creature on the other side of the block. A player there is a
        // target of the effect.
        GangCue::Blocks | GangCue::BecomesBlocked | GangCue::BlocksOrBecomesBlocked => {
            card.is_none_or(|filter| fits(subject, filter))
                && target.is_none_or(|filter| filter.is_player_scope() || fits(opposite, filter))
        }
        // `valid_target` is what is dealt the damage, and that is never a player here.
        GangCue::DealsDamage => {
            let dealer = trigger.valid_source.as_ref();
            dealer.is_none_or(|filter| fits(subject, filter))
                && target.is_none_or(|filter| !filter.is_player_scope() && fits(opposite, filter))
        }
        // Without `valid_card`, `valid_target` is the player that is dealt the damage.
        GangCue::TakesDamage => {
            card.map_or_else(|| target.is_none(), |filter| fits(subject, filter))
        }
        GangCue::Leaves => {
            // The engine's `zone_change_origin`, private to that crate, reads the origin like
            // this. Its default for `LeavesBattlefield` makes no difference here.
            let scalar = [ZoneChangeClause {
                origin: match trigger.origin {
                    _ if !trigger.origin_zones.is_empty() => {
                        OriginConstraint::OneOf(trigger.origin_zones.clone())
                    }
                    Some(zone) => OriginConstraint::Equals(zone),
                    None => OriginConstraint::Any,
                },
                destination: match trigger.mode {
                    TriggerMode::Exiled => Some(Zone::Exile),
                    _ => trigger.destination,
                },
                destination_constraint: trigger.destination_constraint.clone(),
                valid_card: trigger.valid_card.clone(),
            }];
            let clauses = match trigger.zone_change_clauses.as_slice() {
                [] => scalar.as_slice(),
                clauses => clauses,
            };
            let functions = trigger_definition_functions_in_zone(trigger, source.zone);
            (functions || subject == source.id)
                && clauses.iter().any(|clause| {
                    let card = clause.valid_card.as_ref();
                    clause.origin.matches_from(&Some(Zone::Battlefield))
                        && card.is_none_or(|filter| fits(subject, filter))
                        && zone_after_death(state, subject).is_none_or(|zone| {
                            clause
                                .destination
                                .is_none_or(|destination| destination == zone)
                                && clause.destination_constraint.matches_from(&Some(zone))
                        })
                })
        }
        GangCue::HauntedDeath | GangCue::Later | GangCue::Unrelated => false,
    }
}

/// The zone that `permanent` would go to if it died now, such as exile if its owner's
/// opponent controls Leyline of the Void. `None` if a player would have to choose.
fn zone_after_death(state: &GameState, permanent: ObjectId) -> Option<Zone> {
    let death = ProposedEvent::zone_change(permanent, Zone::Battlefield, Zone::Graveyard, None);
    match replace_event(&mut state.clone(), death, &mut Vec::new()) {
        ReplacementResult::Execute(ProposedEvent::ZoneChange { to, .. }) => Some(to),
        ReplacementResult::Execute(_)
        | ReplacementResult::Prevented
        | ReplacementResult::NeedsChoice(_) => None,
    }
}

/// CodeRabbit round-4 Q5: the heuristic can propose a declaration the
/// team-maximum check rejects (an optional block spending a teammate's
/// mandated slot). Re-validate here with the apply validator and fall back
/// to the decline when the proposal fails but the decline is legal, or to
/// the engine's last-resort offer when neither validates, instead of
/// submitting a reducer-rejected declaration that stops autoplay with
/// ApplyFailed. Split from `choose_blocker_declaration` so unit tests can
/// hand-feed proposals the heuristic's own-head threat filter never emits.
pub(crate) fn gate_blocker_declaration(
    state: &GameState,
    player: PlayerId,
    action: GameAction,
) -> GameAction {
    let GameAction::DeclareBlockers { assignments } = &action else {
        return action;
    };
    if engine::game::combat::validate_block_declaration_for_apply(state, player, assignments)
        .is_ok()
    {
        return action;
    }
    if engine::game::combat::validate_block_declaration_for_apply(state, player, &[]).is_ok() {
        return GameAction::DeclareBlockers {
            assignments: Vec::new(),
        };
    }
    if let Some(offer) = engine::game::combat::last_resort_block_offer_for_player(state, player) {
        return GameAction::DeclareBlockers { assignments: offer };
    }
    action
}

fn choose_blocker_declaration_ungated(
    state: &GameState,
    player: PlayerId,
    profile: &AiProfile,
    valid_block_targets: &HashMap<ObjectId, Vec<ObjectId>>,
    features: &DeckFeatures,
) -> GameAction {
    use engine::game::combat::{
        complete_blocker_proposal, distinct_blocker_allowance, find_blocker_proposal,
        is_attacker_in_play,
    };

    let Some(combat) = &state.combat else {
        return GameAction::DeclareBlockers {
            assignments: Vec::new(),
        };
    };
    let attackers: Vec<_> = combat
        .attackers
        .iter()
        .filter(|attacker| attacker.defending_player == player)
        .collect();
    let attacker_ids: Vec<_> = attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .collect();
    let mut forecast = CombatDamageForecast::new(state);
    let proposed = choose_blockers_with_forecast(
        state,
        &mut forecast,
        player,
        &attacker_ids,
        profile,
        Some(valid_block_targets),
    );
    let posture = crate::combat_tax::plan_block_tax(state, player, features, &proposed);
    let action = complete_blocker_proposal(state, player, &proposed, posture);

    // Under a blocker cap the heuristic passes spend the allowance in value order,
    // even when the cap equals the number of available blockers, so check survival.
    let allowance = distinct_blocker_allowance(state, player);
    if allowance == 0 || allowance == usize::MAX {
        return action;
    }
    let GameAction::DeclareBlockers { assignments } = &action else {
        return action;
    };

    // Stabilize before value when the capped declaration would leave lethal damage.
    // Evaluate the engine-completed declaration, since requirements may have replaced
    // the heuristic's proposals even before the defender considers a block tax.
    let player_attackers: Vec<_> = attackers
        .iter()
        .filter(|attacker| {
            attacker.attack_target == AttackTarget::Player(player)
                && is_attacker_in_play(state, attacker.object_id)
        })
        .map(|attacker| {
            let id = attacker.object_id;
            (id, commander_lethal_headroom(state, player, id))
        })
        .collect();
    let defender = &state.players[player.0 as usize];
    let poison = players::poison_loss_measure(state, defender);
    let mut survives = |assignments: &[(ObjectId, ObjectId)]| {
        let mut life = i64::from(defender.life);
        let mut poison = poison;
        let mut blockers = Vec::new();
        for &(attacker, commander_headroom) in &player_attackers {
            blockers.clear();
            blockers.extend(
                assignments
                    .iter()
                    .filter_map(|&(blocker, target)| (target == attacker).then_some(blocker)),
            );
            let Some(damage) = forecast.defender_damage(attacker, &blockers, player) else {
                return false;
            };
            life -= i64::from(damage.life_loss);
            if let Some(pool) = &mut poison {
                pool.count = pool.count.saturating_add(damage.poison);
            }
            if life <= 0
                || poison.is_some_and(|pool| pool.is_lethal())
                || commander_headroom.is_some_and(|headroom| damage.damage >= headroom)
            {
                return false;
            }
        }
        true
    };
    if survives(assignments) {
        return action;
    }

    // A surviving declaration is worth an affordable block tax.
    find_blocker_proposal(state, player, CombatTaxPosture::Accept, survives).unwrap_or(action)
}

pub fn choose_blockers_with_profile(
    state: &GameState,
    player: PlayerId,
    attacker_ids: &[ObjectId],
    profile: &AiProfile,
    valid_block_targets: Option<&HashMap<ObjectId, Vec<ObjectId>>>,
) -> Vec<(ObjectId, ObjectId)> {
    choose_blockers_with_forecast(
        state,
        &mut CombatDamageForecast::new(state),
        player,
        attacker_ids,
        profile,
        valid_block_targets,
    )
}

fn choose_blockers_with_forecast(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    player: PlayerId,
    attacker_ids: &[ObjectId],
    profile: &AiProfile,
    valid_block_targets: Option<&HashMap<ObjectId, Vec<ObjectId>>>,
) -> Vec<(ObjectId, ObjectId)> {
    let mut assignments = Vec::new();
    // CR 509.1b: Each pass spends the engine's distinct-blocker allowance in
    // heuristic priority order. Each selected blocker is used at most once.
    let allowance = engine::game::combat::distinct_blocker_allowance(state, player);
    // CR 509.1a: `used_blockers` / `blocked_attackers` are membership indices over
    // the assignment set, hot on large boards (token swarms) where the per-pass
    // `Vec::contains` / `iter().any()` scans were O(blockers²) / O(attackers ·
    // assignments). HashSet lookups make them O(1); the produced assignments are
    // identical because neither set is ever iterated, only membership-tested.
    let mut used_blockers: HashSet<ObjectId> = HashSet::new();
    let mut blocked_attackers: HashSet<ObjectId> = HashSet::new();
    let objective = determine_block_objective(state, player, attacker_ids, profile);

    // Collect available blockers and their pre-computed values in one pass.
    // `evaluate_creature` previously ran for each blocker on every pass
    // (first-pass selection, survives/kills ranking, gang-block sorting).
    // Hoisting it here makes the inner loops pure lookups.
    let available_blockers: Vec<ObjectId> = state
        .battlefield
        .iter()
        .filter_map(|&id| {
            let obj = state.objects.get(&id)?;
            if obj.controller == player
                && obj.card_types.core_types.contains(&CoreType::Creature)
                && !tapped_status_bars_block(state, obj)
            {
                Some(id)
            } else {
                None
            }
        })
        .collect();

    // CR 509.1 + CR 704.5a: Hopeless-block fast-path. If no legal assignment
    // can prevent lethal life loss, bail with empty assignments before doing
    // any per-blocker scoring. This guards against pathological boards (e.g.
    // 1000 Scute Swarm tokens vs a 1200/1200 trampler, or 1000 attackers vs
    // 5 blockers) where the existing per-blocker chump heuristic burns CPU
    // assigning a futile chump that cannot meaningfully reduce damage.
    if matches!(objective, CombatObjective::Stabilize)
        && block_is_futile(state, player, attacker_ids, &available_blockers)
    {
        emit_block_trace(player, &available_blockers, &[]);
        return Vec::new();
    }

    let blocker_values: HashMap<ObjectId, f64> = available_blockers
        .iter()
        .map(|&id| {
            #[cfg(test)]
            BLOCK_SEARCH_EVALUATIONS.with(|counter| counter.set(counter.get() + 1));
            (id, evaluate_creature(state, id))
        })
        .collect();
    let blocker_value = |id: &ObjectId| -> f64 { blocker_values.get(id).copied().unwrap_or(0.0) };

    // CR 509.1b + CR 702.111b: the minimum number of creatures that must block a
    // given attacker. Menace is only the most common source of that floor — a
    // `MinBlockers` restriction ("can't be blocked except by three or more
    // creatures", e.g. Pathrazer of Ulamog) imposes an arbitrary one, and every
    // pass below must respect it or the declaration it builds is illegal and gets
    // rewritten to the empty witness by `complete_blocker_proposal` (issue #7183).
    //
    // `min_blockers_required` is the engine's single authority for the floor — the
    // same value `validate_blockers` enforces and `block_requirements_for_player`
    // shows the UI — so the AI can never plan against a rule different from the one
    // enforced. Read through it rather than through `block_requirements_for_player`
    // because that helper derives from `state.combat`, which callers that evaluate
    // a hypothetical block (lookahead, tests) may not have populated; the floor is
    // a property of the attacker's own restrictions, not of the combat record.
    //
    // The block-restriction statics are collected once here and threaded through
    // the precomputed variant: every pass below reads this per attacker, and the
    // non-precomputed entry point re-walks the battlefield on each call.
    let block_restriction_statics = BlockRestrictions::from_statics(state);
    let required_blockers = |attacker_id: &ObjectId| -> usize {
        engine::game::combat::min_blockers_required_from_precomputed(
            state,
            *attacker_id,
            &block_restriction_statics,
        ) as usize
    };

    // Sort attackers by value (highest first) to prioritize blocking high-value threats
    let mut sorted_attackers: Vec<(ObjectId, f64)> = attacker_ids
        .iter()
        .map(|&id| {
            #[cfg(test)]
            BLOCK_SEARCH_EVALUATIONS.with(|counter| counter.set(counter.get() + 1));
            (id, evaluate_creature(state, id))
        })
        .collect();
    sorted_attackers.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    // First pass: assign deathtouch blockers to highest-value attackers.
    // CR 509.1b: Skip attackers with a minimum-blocker floor above 1 — a lone
    // blocker is an illegal declaration against them (handled in gang-block pass).
    for &(attacker_id, _) in &sorted_attackers {
        if used_blockers.len() >= allowance {
            break;
        }
        if !state.objects.contains_key(&attacker_id) {
            continue;
        }
        if required_blockers(&attacker_id) > 1 {
            continue;
        }

        if let Some(pos) = available_blockers.iter().position(|&bid| {
            if used_blockers.contains(&bid) {
                return false;
            }
            let blocker = match state.objects.get(&bid) {
                Some(b) => b,
                None => return false,
            };
            blocker.has_keyword(&Keyword::Deathtouch)
                && can_block_with_engine_map(state, bid, attacker_id, valid_block_targets)
        }) {
            let blocker_id = available_blockers[pos];
            assignments.push((blocker_id, attacker_id));
            used_blockers.insert(blocker_id);
            blocked_attackers.insert(attacker_id);
        }
    }

    // Reserved favourable trades (maintainer verdict on the reported block:
    // "100% should have traded"). The second pass walks `sorted_attackers` in
    // descending value order, so the biggest attacker gets first claim on every
    // blocker — including a blocker that can only CHUMP it but could KILL a
    // smaller attacker further down the list. Trading a body for a body is worth
    // strictly more than the two or three life a chump saves, so a blocker with a
    // reserved trade is withheld from the chump.
    //
    // The one exception is survival: when the chump is what keeps the player alive
    // through this combat, a trade next turn is worth nothing. The guard below
    // (`chump_is_survival_critical`) suppresses the reservation in that case.
    // Both halves are load-bearing — do not collapse either one away.
    //
    // Built once, only under the two objectives whose chump predicates can fire,
    // and only from values already in hand (`sorted_attackers`, `blocker_value`,
    // `evaluate_block_outcome`): no `evaluate_creature` re-calls, no board scans.
    // Deathtouch blockers already committed above are skipped, and a blocker that
    // reflects damage to its controller is never reserved because blocking with it
    // costs life on top of the exchange (handled per-attacker below).
    let incoming_power = sum_power(state, attacker_ids);
    let p_life = state.players[player.0 as usize].life;
    let favorable_kill_targets: HashMap<ObjectId, Vec<ObjectId>> = if matches!(
        objective,
        CombatObjective::Race | CombatObjective::Stabilize
    ) {
        available_blockers
            .iter()
            .filter_map(|&bid| {
                if used_blockers.contains(&bid) {
                    return None;
                }
                let blocker = state.objects.get(&bid)?;
                if has_damage_reflection_to_controller(blocker) {
                    return None;
                }
                let selected_blocker_value = blocker_value(&bid);
                let targets: Vec<ObjectId> = sorted_attackers
                    .iter()
                    .filter_map(|&(aid, attacker_value)| {
                        // CR 509.1b: a lone blocker is an illegal declaration
                        // against an attacker with a minimum-blocker floor, so
                        // those never count as a reservable trade.
                        if required_blockers(&aid) > 1
                            || !can_block_with_engine_map(state, bid, aid, valid_block_targets)
                        {
                            return None;
                        }
                        let attacker = state.objects.get(&aid)?;
                        let (kills, survives) = evaluate_block_outcome(damage, blocker, attacker)?;
                        if !kills {
                            return None;
                        }
                        // Same `favorable_trade` arithmetic the pass applies below,
                        // including CR 702.19b trample (a dying blocker only stops
                        // its own toughness worth of damage).
                        let priority = (survives as u8) * 2 + (kills as u8);
                        let damage_prevented = if attacker.has_keyword(&Keyword::Trample) {
                            blocker.toughness(Reader::Outside).unwrap_or(1)
                        } else {
                            assigned_damage(attacker)
                        };
                        let favorable_trade = priority != 1
                            || selected_blocker_value <= attacker_value + damage_prevented as f64;
                        favorable_trade.then_some(aid)
                    })
                    .collect();
                (!targets.is_empty()).then_some((bid, targets))
            })
            .collect()
    } else {
        HashMap::new()
    };

    // Second pass: assign remaining blockers where they'd survive.
    // CR 509.1b: Skip attackers with a minimum-blocker floor above 1 — a lone
    // blocker is an illegal declaration against them (handled in gang-block pass).
    for &(attacker_id, attacker_value) in &sorted_attackers {
        if used_blockers.len() >= allowance {
            break;
        }
        if blocked_attackers.contains(&attacker_id) {
            continue; // Already blocked
        }

        let attacker = match state.objects.get(&attacker_id) {
            Some(a) => a,
            None => continue,
        };
        if required_blockers(&attacker_id) > 1 {
            continue;
        }

        let attacker_power = assigned_damage(attacker);
        // CR 903.10a: For commander attackers, the effective lethal threshold can be
        // tighter than raw life. Use min(life, headroom) so we chump-stabilize when
        // a 5-power commander would cross the 21-cmd-damage threshold.
        let effective_life = commander_lethal_headroom(state, player, attacker_id)
            .map(|h| p_life.min(h as i32))
            .unwrap_or(p_life);
        // Survival guard for the reserved-trade skip above: the aggregate attack is
        // already lethal (CR 704.5a), or this single attacker alone is (raw life, or
        // the tighter CR 903.10a commander-damage threshold folded into
        // `effective_life`). Keeping a body for a future trade is worthless then.
        let chump_is_survival_critical =
            incoming_power >= p_life || effective_life <= attacker_power;

        // Find a blocker that survives and can kill the attacker
        let best = available_blockers
            .iter()
            .filter(|&&bid| {
                !used_blockers.contains(&bid)
                    && can_block_with_engine_map(state, bid, attacker_id, valid_block_targets)
            })
            .filter_map(|&bid| {
                let blocker = state.objects.get(&bid)?;
                let (kills, survives) =
                    evaluate_block_outcome(damage, blocker, attacker).unwrap_or_default();
                // Prefer: survives and kills > survives > kills > neither
                let priority = (survives as u8) * 2 + (kills as u8);
                // This blocker can only chump here, but it kills a still-unblocked
                // attacker later in `sorted_attackers` — hold it for that trade.
                if priority == 0
                    && favorable_kill_targets.get(&bid).is_some_and(|targets| {
                        targets
                            .iter()
                            .any(|&aid| aid != attacker_id && !blocked_attackers.contains(&aid))
                    })
                    && !chump_is_survival_critical
                {
                    return None;
                }
                Some((bid, priority, blocker_value(&bid)))
            })
            .max_by(|a, b| {
                a.1.cmp(&b.1)
                    .then(a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal))
            });

        if let Some((blocker_id, priority, selected_blocker_value)) = best {
            // Damage-reflection check (Jackal Pup pattern): if the blocker has a
            // DamageReceived trigger that deals the same damage to its controller,
            // blocking effectively costs the player that damage too. Skip blocking
            // when the reflected damage would be lethal, and reduce blocking priority
            // when the net damage prevented is negative.
            let blocker_obj = state.objects.get(&blocker_id);
            let reflects_damage = blocker_obj.is_some_and(has_damage_reflection_to_controller);
            if reflects_damage {
                let reflected = attacker_power;
                if reflected >= p_life {
                    // Blocking would be lethal from the reflected damage alone — skip
                    continue;
                }
            }

            // Chump block: sacrifice the blocker to prevent significant damage
            // when life total is threatened (attacker power >= 3 and life <= 3x that)
            // CR 702.19b: Trample means a chump blocker only prevents blocker_toughness
            // damage, not the full attacker_power. Skip chump blocking tramplers when
            // the blocker is too small to make a meaningful difference.
            let has_trample = attacker.has_keyword(&Keyword::Trample);
            let blocker_toughness = blocker_obj
                .and_then(|b| b.toughness(Reader::Outside))
                .unwrap_or(1);
            let damage_prevented = if has_trample {
                blocker_toughness
            } else {
                attacker_power
            };

            // For damage-reflection creatures, the net life change from blocking is
            // (damage_prevented - reflected_damage). If net is non-positive, blocking
            // costs more life than it saves — skip unless the block actually kills
            // the attacker (trading the creature is still valuable).
            if reflects_damage && priority < 2 {
                let reflected = attacker_power;
                let net = damage_prevented - reflected;
                if net <= 0 {
                    continue;
                }
            }

            let should_chump_stabilize = priority == 0
                && damage_prevented >= 2
                && matches!(objective, CombatObjective::Stabilize)
                && effective_life <= attacker_power * 3;
            // Race chump: losing the damage race, block anything with power >= 2
            let should_chump_race =
                priority == 0 && attacker_power >= 2 && matches!(objective, CombatObjective::Race);
            // CR 903.10a: Skip chumps that don't actually save under commander damage
            // (e.g. 1/1 in front of a 12/12 trample commander with 3 cmd-damage headroom).
            let chump_unsafe = priority == 0
                && commander_chump_unsafe(state, damage, player, attacker_id, &[blocker_id])
                    != Some(false);
            let favorable_trade =
                priority != 1 || selected_blocker_value <= attacker_value + damage_prevented as f64;
            if !chump_unsafe
                && ((priority > 0 && favorable_trade)
                    || should_chump_stabilize
                    || should_chump_race)
            {
                assignments.push((blocker_id, attacker_id));
                used_blockers.insert(blocker_id);
                blocked_attackers.insert(attacker_id);
            }
        }
    }

    // Gang-blocking pass (CR 509.1a): assign multiple blockers to a single attacker
    // when no single blocker can kill it but combined power can.
    // Only gang-block when the combined blocker value is less than the attacker value.
    for &(attacker_id, attacker_value) in &sorted_attackers {
        if used_blockers.len() >= allowance {
            break;
        }
        if blocked_attackers.contains(&attacker_id) {
            continue; // Already blocked
        }
        let attacker = match state.objects.get(&attacker_id) {
            Some(a) => a,
            None => continue,
        };
        let attacker_toughness = attacker.toughness(Reader::Outside).unwrap_or(0);
        let attacker_power = assigned_damage(attacker);
        let attacker_has_deathtouch = attacker.has_keyword(&Keyword::Deathtouch);
        let attacker_has_first_strike = attacker.has_keyword(&Keyword::FirstStrike)
            || attacker.has_keyword(&Keyword::DoubleStrike);
        let attacker_has_trample = attacker.has_keyword(&Keyword::Trample);

        // Collect eligible unused blockers sorted by value (ascending = sacrifice cheapest)
        let mut gang_candidates: Vec<(ObjectId, i32, f64)> = available_blockers
            .iter()
            .filter(|&&bid| {
                !used_blockers.contains(&bid)
                    && can_block_with_engine_map(state, bid, attacker_id, valid_block_targets)
            })
            .filter_map(|&bid| {
                let b = state.objects.get(&bid)?;
                Some((bid, assigned_damage(b), blocker_value(&bid)))
            })
            .collect();
        gang_candidates.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));

        // Skip if any single blocker can already kill it (handled in second pass above).
        // CR 509.1b: Exception — an attacker with a minimum-blocker floor MUST be
        // gang-blocked even when a single blocker could kill it, because a lone
        // block is an illegal declaration.
        let needed_blockers = required_blockers(&attacker_id);
        let remaining_allowance = allowance.saturating_sub(used_blockers.len());
        if needed_blockers > remaining_allowance {
            continue;
        }
        if needed_blockers <= 1
            && gang_candidates.iter().any(|&(bid, _, _)| {
                state
                    .objects
                    .get(&bid)
                    .and_then(|b| evaluate_block_outcome(damage, b, attacker))
                    .is_some_and(|(kills, _)| kills)
            })
        {
            continue;
        }

        // CR 509.1b + CR 903.10a: the lethal-pressure test for the survival override
        // below. Hoisted above the two value heuristics that follow because both of
        // them short-circuit this attacker out of the pass entirely, and whether
        // that is correct depends on whether a block is the player's last line.
        let p_life = state.players[player.0 as usize].life;
        let effective_life = commander_lethal_headroom(state, player, attacker_id)
            .map(|headroom| p_life.min(headroom as i32))
            .unwrap_or(p_life);

        // CR 509.1b: an attacker whose minimum-blocker floor exceeds 1 is skipped by
        // both single-blocker passes, so this gang pass is its only blocking route.
        let floor_stabilize_route = needed_blockers > 1
            && matches!(objective, CombatObjective::Stabilize)
            && effective_life <= attacker_power * 3;

        // CR 510.1c: a blocked creature assigns its combat damage to the creatures
        // blocking it, and "if no creatures are currently blocking it (if, for
        // example, they were destroyed or removed from combat), it assigns no combat
        // damage." So for a *nontrampling* attacker a legal block prevents every
        // point of damage to the player whether or not the blockers survive it and
        // whether or not they can kill the attacker — a doomed block is still a full
        // save. Trample is the exception (CR 702.19b): excess damage past lethal to
        // the blockers is assigned to the player, and under deathtouch "lethal" is
        // only 1 per blocker (CR 702.2c), so a trampler's damage still lands.
        //
        // The two heuristics below are value heuristics — correct when the question
        // is "is this trade worth it", wrong when the question is "do I survive".
        // They may only decline a block that is not the difference between living
        // and losing (issue #7183).
        let survival_route_is_live = floor_stabilize_route;

        // CR 702.7b: If attacker has first strike and blocker doesn't, the blocker
        // dies before dealing damage. Skip blockers that would die to first strike —
        // they contribute no damage, so they cannot be counted toward a kill.
        let effective_candidates: Vec<(ObjectId, i32, f64)> = gang_candidates
            .iter()
            .copied()
            .filter(|&(bid, _, _)| {
                if !attacker_has_first_strike {
                    return true;
                }
                let b = match state.objects.get(&bid) {
                    Some(b) => b,
                    None => return false,
                };
                // Blocker survives first strike if it has first strike too,
                // or if attacker can't kill it in the first strike step
                b.has_keyword(&Keyword::FirstStrike)
                    || b.has_keyword(&Keyword::DoubleStrike)
                    || attacker_power < b.toughness(Reader::Outside).unwrap_or(0)
            })
            .collect();

        // CR 702.2c: Deathtouch means any nonzero damage is lethal, so one
        // blocker with deathtouch is enough — no need to gang-block.
        // Also skip if attacker has deathtouch: every blocker dies, so
        // gang-blocking just loses more creatures — unless the block is the
        // player's only route to surviving the turn, where CR 510.1c makes the
        // doomed block a full save anyway.
        if attacker_has_deathtouch && !survival_route_is_live {
            continue;
        }

        // Find minimum set of blockers whose combined power >= attacker toughness
        let mut combined_power = 0;
        let mut gang_set: Vec<ObjectId> = Vec::new();
        let mut gang_value = 0.0;
        for &(bid, power, value) in effective_candidates.iter().take(remaining_allowance) {
            combined_power += power;
            gang_set.push(bid);
            gang_value += value;
            if combined_power >= attacker_toughness {
                break;
            }
        }

        // CR 509.1b: The declaration needs at least `needed_blockers` creatures on
        // this attacker. Top the gang set up to that floor even when combined power
        // already suffices — a short set is an illegal declaration, not a cheaper
        // one. Loops rather than adding a single blocker: menace's floor is 2, but a
        // `MinBlockers` restriction can require any number (Pathrazer of Ulamog
        // requires 3), so one top-up is not enough (issue #7183).
        // Damage-dealing candidates come first so the kill claim below stays honest.
        // Only when a doomed block is still a full save (CR 510.1c) may the floor be
        // filled out with blockers that die to first strike before dealing damage
        // (CR 702.7b) — otherwise a legal, life-saving declaration is impossible to
        // reach for a floored first- or double-striker at all.
        while gang_set.len() < needed_blockers {
            let next = effective_candidates
                .iter()
                .find(|(bid, _, _)| !gang_set.contains(bid))
                .copied()
                .or_else(|| {
                    if !survival_route_is_live {
                        return None;
                    }
                    // Contributes no damage, so it is added with zero power: it pads
                    // the CR 509.1b floor without inflating `combined_power`.
                    gang_candidates
                        .iter()
                        .find(|(bid, _, _)| !gang_set.contains(bid))
                        .map(|&(bid, _, value)| (bid, 0, value))
                });
            let Some((bid, power, value)) = next else {
                break;
            };
            combined_power += power;
            gang_set.push(bid);
            gang_value += value;
        }

        // The engine owns this calculation. `combat_damage_to_defender` models both
        // damage steps (CR 702.4b), the blockers a first striker removes between them
        // (CR 702.7b), per-blocker lethal minimums including damage already marked
        // (CR 702.19b), a blocked trampler left with no blockers (CR 702.19d), and
        // deathtouch (CR 702.2c). Every one of those interacts, and the AI's previous
        // hand-rolled single-step estimate got the double-strike case wrong by a
        // whole second strike.
        let mut damage_through = |set: &[ObjectId]| damage.damage_to_defender(attacker_id, set);
        // The no-block baseline, read from the same authority so the comparison below
        // is like for like. NOT `attacker_power`: that is one damage step's worth,
        // while `damage_through` reports the whole combat phase, so a double striker
        // makes the two disagree by an entire strike (CR 702.4b) — and disagree in
        // the direction that rejects a block which does save the game.
        let unblocked_damage = damage_through(&[]);
        // CR 510.1c: a block that lets nothing through is a full save whatever
        // becomes of the blockers. Otherwise it has to get the player under lethal
        // AND actually prevent something worth the creatures — the same
        // `damage_prevented >= 2` floor the single-blocker pass applies.
        let mut averts_lethal = |set: &[ObjectId]| {
            damage_through(set).map(|through| {
                through < effective_life
                    && (through == 0 || unblocked_damage.is_some_and(|open| open - through >= 2))
            })
        };

        // CR 509.1b + CR 510.1c + CR 702.7b + CR 702.19b: the survival gang answers a
        // different question from the kill gang, so it draws from a different pool.
        // EVERY legal blocker absorbs, including one the attacker kills in the
        // first-strike step — trample still has to assign that blocker its lethal
        // damage before excess reaches the player, and a nontrampler assigns nothing
        // to the player once blocked whatever becomes of its blockers. Filtering the
        // first-strike casualties out is right for a kill estimate and wrong here: it
        // left an 11/11 menace first-strike trampler unblockable by two 4/4s at 4
        // life, though that block absorbs 4+4 and tramples only 3.
        //
        // Ordering: against a trampler what a blocker contributes is absorption, not
        // cheapness, so take the biggest absorbers first and break ties on value —
        // a value-ordered walk spends several 1/1s where one 6/6 would do. Against a
        // nontrampler any legal block already prevents everything (CR 510.1c), so the
        // cheapest bodies are correct there and the existing value order stands.
        let mut find_survival_gang = || -> Option<Vec<ObjectId>> {
            if !floor_stabilize_route {
                return None;
            }
            let mut pool: Vec<(ObjectId, f64)> = gang_candidates
                .iter()
                .map(|&(bid, _, value)| (bid, value))
                .collect();
            if attacker_has_trample {
                pool.sort_by(|a, b| {
                    let absorb = |bid: ObjectId| {
                        engine::game::combat_damage::lethal_damage_needed(
                            state,
                            bid,
                            attacker_has_deathtouch,
                        )
                    };
                    absorb(b.0)
                        .cmp(&absorb(a.0))
                        .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                });
            }
            let mut set: Vec<ObjectId> = Vec::new();
            let mut pool = pool.into_iter();
            // An unknown forecast cannot certify survival. Stop growing the
            // set instead of retrying after the decision has spent its budget.
            while set.len() < needed_blockers || !averts_lethal(&set)? {
                set.push(pool.next()?.0);
            }

            // The walk above adds by *static* absorption, which cannot see what a
            // blocker contributes beyond soaking damage — a first-striking
            // deathtouch blocker can kill the attacker outright in the first step
            // (CR 702.7b + CR 702.2c) and cancel its regular-step damage entirely.
            // So once the set survives, drop any member the rest has made redundant,
            // judged through the same whole-combat authority rather than the
            // ordering heuristic. One bounded pass over the gang, never below the
            // CR 509.1b floor.
            //
            // Concretely: a 10/10 menace double-strike trampler against two 0/6
            // walls and a 1/1 first-strike deathtouch blocker. Absorption order
            // takes both walls (8 still gets through) and then the 1/1 to survive —
            // but one wall plus the 1/1 holds it to 3, because the attacker dies
            // before the regular step. Three creatures spent where two suffice.
            let mut index = 0;
            while index < set.len() && set.len() > needed_blockers {
                let mut trial = set.clone();
                trial.remove(index);
                match averts_lethal(&trial) {
                    Some(true) => set = trial,
                    Some(false) => index += 1,
                    // Keep the last gang already known to survive.
                    None => break,
                }
            }

            (set.len() <= remaining_allowance).then_some(set)
        };
        let survival_gang = find_survival_gang();

        // CR 509.1b + CR 704.5a: Survival override, restricted to attackers that a
        // minimum-blocker floor routes here. Such an attacker is skipped by BOTH
        // single-blocker chump passes, which are the only places carrying a
        // survival override (`should_chump_stabilize`), so this gang pass is its
        // sole blocking route — and the kill-and-trade gates below are a pure value
        // heuristic that declines a legal, life-saving block. That is how a menace /
        // "can't be blocked except by three or more creatures" attacker (Pathrazer
        // of Ulamog) walks past a full board for lethal (issue #7183).
        //
        // Deliberately NOT applied when the floor is 1: those attackers already ran
        // through the single-blocker passes with their full guard set, so widening
        // the gate here would double-count their chump decision.
        //
        // Mirrors the single-blocker pass guard-for-guard: the same
        // `effective_life <= attacker_power * 3` threshold with the CR 903.10a
        // commander-damage tightening, the same `commander_chump_unsafe` rejection
        // (evaluated against the gang's absorption, since trample assigns lethal
        // damage to every blocker before any tramples through, CR 702.19b), and the
        // same exclusion of damage-reflection blockers, which hand the attacker's
        // power straight back to the player and so save nothing.
        let reflects_damage = |set: &[ObjectId]| -> bool {
            set.iter().any(|bid| {
                state
                    .objects
                    .get(bid)
                    .is_some_and(has_damage_reflection_to_controller)
            })
        };

        // CR 702.2c: never gang a deathtouch attacker for *value* — every blocker
        // assigned any damage dies, so the kill is paid for with the whole gang.
        // Preserves the pre-existing skip for deathtouch attackers now that the
        // survival route no longer short-circuits them out of the pass.
        let gang_kills_for_value = !attacker_has_deathtouch
            && combined_power >= attacker_toughness
            && gang_value <= attacker_value
            && gang_set.len() >= needed_blockers
            && !reflects_damage(&gang_set)
            && !effective_candidates.iter().any(|&(bid, power, _)| {
                gang_set.contains(&bid)
                    && BlockStats::for_exchange(damage, &state.objects[&bid], attacker_id, None)
                        .and_then(|stats| {
                            combat_hit_counter_placement_can_change(
                                damage,
                                &stats,
                                attacker_id,
                                power,
                            )
                        })
                        .unwrap_or(true)
            });

        // The survival route already proved its own set legal and lethal-averting;
        // it only remains to reject the two shapes that save nothing.
        let stabilizing_gang = survival_gang.filter(|set| {
            !reflects_damage(set)
                && commander_chump_unsafe(state, damage, player, attacker_id, set) == Some(false)
        });

        // Gang-block to kill when the trade is worth it, else to survive. Never below
        // the CR 509.1b floor, which would make the declaration illegal.
        let declared_gang = if gang_kills_for_value {
            Some(gang_set)
        } else {
            stabilizing_gang
        };
        if let Some(gang_set) = declared_gang {
            for bid in gang_set {
                assignments.push((bid, attacker_id));
                used_blockers.insert(bid);
            }
            blocked_attackers.insert(attacker_id);
        }
    }

    // Third pass: if unblocked damage is still lethal, greedily assign remaining
    // blockers to the highest-power unblocked attackers to survive.
    if matches!(objective, CombatObjective::Stabilize) {
        let p_life = state.players[player.0 as usize].life;
        let unblocked_damage: i32 = sorted_attackers
            .iter()
            .filter(|&&(aid, _)| !blocked_attackers.contains(&aid))
            .filter_map(|&(aid, _)| state.objects.get(&aid))
            .map(assigned_damage)
            .sum();

        if unblocked_damage >= p_life {
            // Sort unblocked attackers by damage prevented descending.
            // Non-tramplers are fully blocked (damage_prevented = power).
            // Tramplers only lose blocker_toughness worth of damage, so we
            // estimate 1 here (minimum toughness) and refine at assignment time.
            let mut unblocked: Vec<(ObjectId, i32, i32)> = sorted_attackers
                .iter()
                .filter(|&&(aid, _)| !blocked_attackers.contains(&aid))
                .filter_map(|&(aid, _)| {
                    let obj = state.objects.get(&aid)?;
                    let power = assigned_damage(obj);
                    let estimated_prevented = if obj.has_keyword(&Keyword::Trample) {
                        1 // chump only prevents ~1 damage vs trample
                    } else {
                        power
                    };
                    Some((aid, power, estimated_prevented))
                })
                .collect();
            unblocked.sort_by_key(|b| std::cmp::Reverse(b.2));

            let mut remaining_damage = unblocked_damage;
            for (attacker_id, attacker_power, _) in unblocked {
                if remaining_damage < p_life || used_blockers.len() >= allowance {
                    break;
                }
                let attacker = match state.objects.get(&attacker_id) {
                    Some(a) => a,
                    None => continue,
                };
                // CR 509.1b: Skip attackers with a minimum-blocker floor above 1 —
                // a single chump block is an illegal declaration against them.
                if required_blockers(&attacker_id) > 1 {
                    continue;
                }
                // Find any unused blocker that can legally block this attacker.
                // Skip damage-reflection creatures (Jackal Pup) — blocking with them
                // deals the attacker's power to the player, negating the damage prevented.
                if let Some(&blocker_id) = available_blockers.iter().find(|&&bid| {
                    !used_blockers.contains(&bid)
                        && can_block_with_engine_map(state, bid, attacker_id, valid_block_targets)
                        && state
                            .objects
                            .get(&bid)
                            .map(|b| !has_damage_reflection_to_controller(b))
                            .unwrap_or(false)
                }) {
                    assignments.push((blocker_id, attacker_id));
                    used_blockers.insert(blocker_id);
                    blocked_attackers.insert(attacker_id);
                    // CR 702.19b: Trample only requires lethal damage assigned to blocker;
                    // excess tramples through. A chump block only prevents blocker_toughness.
                    let damage_prevented = if attacker.has_keyword(&Keyword::Trample) {
                        state
                            .objects
                            .get(&blocker_id)
                            .and_then(|b| b.toughness(Reader::Outside))
                            .unwrap_or(1)
                    } else {
                        attacker_power
                    };
                    remaining_damage -= damage_prevented;
                }
            }
        }

        // CR 903.10a: Per-commander chump pass. Chumping commander A doesn't reduce
        // lethality from commander B, so iterate each unblocked commander attacker
        // independently and chump if a safe (non-trample-defeated) blocker exists.
        for &(attacker_id, _) in &sorted_attackers {
            if used_blockers.len() >= allowance {
                break;
            }
            if blocked_attackers.contains(&attacker_id) {
                continue; // Already blocked
            }
            let attacker = match state.objects.get(&attacker_id) {
                Some(a) => a,
                None => continue,
            };
            // CR 509.1b: A minimum-blocker floor above 1 is handled by the
            // gang-block pass, not by a single-creature chump.
            if required_blockers(&attacker_id) > 1 {
                continue;
            }
            let Some(headroom) = commander_lethal_headroom(state, player, attacker_id) else {
                continue; // Not a commander or no commander-damage threshold
            };
            let attacker_power = combat_damage_amount(attacker);
            if attacker_power < headroom {
                continue; // This commander can't push lethal commander damage this combat
            }

            // Find any legal blocker that's "safe" — i.e., not defeated by trample-over.
            let safe_blocker = available_blockers.iter().find(|&&bid| {
                if used_blockers.contains(&bid) {
                    return false;
                }
                if !can_block_with_engine_map(state, bid, attacker_id, valid_block_targets) {
                    return false;
                }
                commander_chump_unsafe(state, damage, player, attacker_id, &[bid]) == Some(false)
            });
            if let Some(&blocker_id) = safe_blocker {
                assignments.push((blocker_id, attacker_id));
                used_blockers.insert(blocker_id);
                blocked_attackers.insert(attacker_id);
            }
            // No safe chump exists — accept the loss on this commander rather than
            // wasting a creature that won't actually save the player. Continue to
            // the next commander attacker so other independent threats can still chump.
        }
    }

    emit_block_trace(player, &available_blockers, &assignments);
    assignments
}

/// CR 510.1c + CR 903.10a: Whether these blockers would leave lethal commander damage.
/// For non-commander attackers
/// or non-commander formats, returns `Some(false)`. A paused forecast returns `None`.
///
/// For trample attackers, the defending player still receives `(power - lethal_to_blocker)`
/// worth of commander damage that counts toward the 21-damage threshold. A 1/1 chump in front
/// of a 12/12 trample commander with only 3 headroom is unsafe — the player still loses to
/// commander damage even though the block was legal.
///
/// CR 702.2c + CR 702.19b: A deathtouch+trample attacker only needs to assign 1 damage to a
/// blocker before tramping the rest, so a 4/4 deathtouch+trample with 3 headroom defeats any
/// chump (trample-through = 3, lethal = 1 due to deathtouch).
fn commander_chump_unsafe(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    defender: PlayerId,
    attacker_id: ObjectId,
    blockers: &[ObjectId],
) -> Option<bool> {
    let Some(headroom) = commander_lethal_headroom(state, defender, attacker_id) else {
        return Some(false);
    };
    // CR 903.10a: unsafe when what still gets through would cross the
    // commander-damage threshold. Delegates to the engine's damage authority rather
    // than re-deriving trample and deathtouch here — the previous local version took
    // a single blocker's toughness and replaced it with 1 under deathtouch (CR
    // 702.2c), which is right for one chump blocker and throws away a whole gang's
    // absorption when handed one, rejecting legal blocks that do prevent lethality.
    damage
        .damage_to_defender(attacker_id, blockers)
        .map(|damage| damage as u32 >= headroom)
}

pub(crate) fn determine_attack_objective(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    candidate_attackers: &[ObjectId],
    opponent_blockers: &[ObjectId],
    profile: &AiProfile,
) -> CombatObjective {
    let my_life = state.players[player.0 as usize].life;
    let min_opp_life = opponents
        .iter()
        .map(|&opp| state.players[opp.0 as usize].life)
        .min()
        .unwrap_or(20);
    // CR 702.16e + CR 702.16j: lethal counts, per opponent, only the power whose
    // damage that opponent does not prevent — a protected player's low life is
    // not a kill, so the read falls through to the stabilize/race tail below.
    if opponent_blockers.is_empty()
        && lethal_on_damageable_opponent(state, opponents, candidate_attackers)
    {
        return CombatObjective::PushLethal;
    }

    let my_board_power = battlefield_power(state, player);
    let opp_board_power: i32 = opponents
        .iter()
        .map(|&opp| battlefield_power(state, opp))
        .sum();

    if my_life as f64 <= opp_board_power.max(0) as f64 * profile.stabilize_bias {
        CombatObjective::Stabilize
    } else if my_board_power as f64
        >= opp_board_power as f64 * (1.0 - (profile.risk_tolerance * 0.2))
        && my_life >= min_opp_life
    {
        CombatObjective::PreserveAdvantage
    } else {
        // Race velocity: compute turns-to-kill for both sides.
        // If our clock is shorter (we die sooner), stabilize instead of racing blindly.
        let our_clock = opponents
            .iter()
            .map(|&opp| race_clock(state, opp, player))
            .min()
            .unwrap_or(u32::MAX);
        let their_clock = opponents
            .iter()
            .map(|&opp| race_clock(state, player, opp))
            .min()
            .unwrap_or(u32::MAX);

        if our_clock <= 2 && our_clock < their_clock {
            // We die in 1-2 turns and can't kill them faster — stabilize
            CombatObjective::Stabilize
        } else {
            CombatObjective::Race
        }
    }
}

fn determine_block_objective(
    state: &GameState,
    player: PlayerId,
    attacker_ids: &[ObjectId],
    profile: &AiProfile,
) -> CombatObjective {
    let life = state.players[player.0 as usize].life;
    let incoming_power = sum_power(state, attacker_ids);

    // CR 704.5a: A player with 0 or less life loses the game.
    // Path A — life-loss path: if raw aggregate damage equals or exceeds raw life,
    // we are facing immediate lethal this turn and must Stabilize unconditionally.
    // The bias multiplier is meaningless here — bias was previously applied to this
    // check and made low-bias profiles (Easy/VeryEasy at 0.8/0.9) miss exact lethal.
    if incoming_power >= life {
        return CombatObjective::Stabilize;
    }

    // CR 903.10a: A player loses if dealt 21+ combat damage from a single commander.
    // Path B — per-commander path: if ANY single commander attacker can cross its
    // remaining damage threshold this combat (accounting for prior commander damage),
    // the position is commander-lethal regardless of life total. Independent of Path A
    // because chumping commander A doesn't reduce lethality from commander B.
    let cmd_path_lethal = attacker_ids.iter().any(|&aid| {
        let Some(headroom) = commander_lethal_headroom(state, player, aid) else {
            return false;
        };
        let attacker_power = state.objects.get(&aid).map_or(0, combat_damage_amount);
        attacker_power >= headroom
    });
    if cmd_path_lethal {
        return CombatObjective::Stabilize;
    }

    // Bias-weighted near-lethal anticipation. With Path A handling exact lethal,
    // these bands govern multi-turn pressure where a more defensive bias (>1.0)
    // tells the AI to Stabilize earlier. Profiles below 1.0 still rely on Path A
    // for the unconditional save; the bands here only widen the Stabilize window.
    let threshold = incoming_power as f64 * profile.stabilize_bias;

    // Multi-turn lethality: dead in ~2-3 turns at this rate
    if life as f64 <= threshold * 2.5 {
        return CombatObjective::Stabilize;
    }

    // Race detection: losing the damage race (opponent hits harder than we do)
    // Only enter Race if we'd die in ~3 turns AND opponent outpaces us
    let my_board_power = battlefield_power(state, player);
    if life as f64 <= threshold * 3.0 && incoming_power > my_board_power {
        return CombatObjective::Race;
    }

    CombatObjective::PreserveAdvantage
}

fn should_attack_given_objective(
    objective: CombatObjective,
    free_damage: bool,
    favorable_trade: bool,
    has_lifelink: bool,
    attacker_power: i32,
    attacker_survives: bool,
    is_commander: bool,
) -> bool {
    // CR 903.8: a commander recast from the command zone costs an extra {2} per
    // prior cast (commander tax), and trading it away surrenders the player's
    // most valuable permanent. Don't trade the commander in combat — only swing
    // it into a block when it survives (free_damage) or when pushing lethal.
    // Unblockable / no-blocker commander swings are handled by the earlier
    // branch (before this function is reached), so this only suppresses trades.
    if is_commander && !free_damage && objective != CombatObjective::PushLethal {
        return false;
    }
    // CR 702.15b: lifelink gains life whenever the creature *deals* combat
    // damage — including a value-unfavorable simultaneous trade, and a
    // first-strike pinger that then dies. So life IS still gained on a bad
    // trade; this is a VALUE decision, not a rules claim: don't let the lifelink
    // swing justify throwing the creature away for nothing (it dies, the blocker
    // lives, no kill). Pursue the swing only when the attack is otherwise
    // non-losing — free damage, a favorable trade, or the attacker survives.
    let lifelink_bonus =
        has_lifelink && attacker_power > 0 && (free_damage || favorable_trade || attacker_survives);
    match objective {
        CombatObjective::PushLethal => true,
        CombatObjective::Stabilize => free_damage || lifelink_bonus,
        CombatObjective::PreserveAdvantage => free_damage || favorable_trade || lifelink_bonus,
        CombatObjective::Race => free_damage || favorable_trade || lifelink_bonus,
    }
}

/// Estimate how many turns until `defender` dies from `attacker`'s board.
/// Returns u32::MAX if the attacker has no damage on board.
fn race_clock(state: &GameState, attacker: PlayerId, defender: PlayerId) -> u32 {
    let defender_life = state.players[defender.0 as usize].life;
    if defender_life <= 0 {
        return 0;
    }
    let attack_power = battlefield_power(state, attacker);
    if attack_power <= 0 {
        return u32::MAX;
    }
    // Ceiling division: turns to deal lethal. Both operands are positive past the
    // guards above, so the unsigned form is exact and cannot overflow near
    // `i32::MAX` life.
    defender_life
        .unsigned_abs()
        .div_ceil(attack_power.unsigned_abs())
}

/// Compute the maximum damage an opponent can deal on the crackback,
/// assuming the given set of `tapped_attackers` are tapped and unavailable
/// to block. Vigilance creatures in `tapped_attackers` are still available.
///
/// When a `projection` is provided, opponent creature power/keywords are
/// read from the projected state (after their upcoming phase-triggers and
/// attack-triggers have resolved). This catches Ouroboroid-class scaling,
/// Battle Cry / Mentor / Hellrider pumps, saga advances, and similar
/// growth that would otherwise be invisible to the snapshot heuristic.
/// Creatures removed during projection fall back to the current state's
/// power for a conservative read.
fn crackback_damage(
    state: &GameState,
    player: PlayerId,
    opponents: &[PlayerId],
    tapped_attackers: &[ObjectId],
    projection: Option<&Projection>,
) -> i32 {
    let mut our_blockers: Vec<ObjectId> = state
        .battlefield
        .iter()
        .filter_map(|&id| {
            let obj = state.objects.get(&id)?;
            if obj.controller != player
                || !obj.card_types.core_types.contains(&CoreType::Creature)
                || tapped_status_bars_block(state, obj)
            {
                return None;
            }
            if tapped_attackers.contains(&id) && !obj.has_keyword(&Keyword::Vigilance) {
                return None;
            }
            Some(id)
        })
        .collect();

    our_blockers.sort_by(|&a, &b| {
        let ta = state
            .objects
            .get(&a)
            .and_then(|o| o.toughness(Reader::Outside))
            .unwrap_or(0);
        let tb = state
            .objects
            .get(&b)
            .and_then(|o| o.toughness(Reader::Outside))
            .unwrap_or(0);
        tb.cmp(&ta)
    });

    // Opponent's creatures that could attack next turn. When a projection
    // is available, read identity AND `tapped`/keywords from the projected
    // state — creatures untap during the opponent's upcoming untap step, so
    // reading `tapped` from the current state would incorrectly exclude them
    // whenever the AI is evaluating an attack on the turn after a user swing.
    // Without a projection, fall back to current-state filtering.
    let projected_state = projection.map(|p| &p.state);
    let attacker_source = projected_state.unwrap_or(state);
    // CR 508.1f: declaring attackers taps them, and the projection stops at
    // `OpponentAttackersDeclared` — so the opponent's declared non-vigilance
    // attackers are tapped there. A declared attacker cracks back exactly when
    // its announced target (CR 508.1b) is this player, tapped or not; one sent
    // at another player (e.g. goaded away, CR 701.15b) deals this player
    // nothing. An undeclared creature counts only if untapped.
    let can_crack_back = |obj: &engine::game::game_object::GameObject| -> bool {
        match projected_state
            .and_then(|ps| ps.combat.as_ref())
            .and_then(|combat| combat.attackers.iter().find(|a| a.object_id == obj.id))
        {
            Some(attack) => attack.attack_target == AttackTarget::Player(player),
            None => !obj.tapped,
        }
    };
    // Hoist block-legality statics once for the greedy O(attackers × blockers)
    // assignment sweep below. `attacker_source` is the only state queried.
    let slices = BlockLegalitySlices::collect(attacker_source);
    let mut opp_attackers: Vec<(ObjectId, i32)> = opponents
        .iter()
        .flat_map(|&opp| {
            attacker_source.battlefield.iter().filter_map(move |&id| {
                let obj = attacker_source.objects.get(&id)?;
                if obj.controller == opp
                    && obj.card_types.core_types.contains(&CoreType::Creature)
                    && can_crack_back(obj)
                    && !obj.has_keyword(&Keyword::Defender)
                {
                    Some((id, assigned_damage(obj)))
                } else {
                    None
                }
            })
        })
        .collect();

    opp_attackers.sort_by_key(|b| std::cmp::Reverse(b.1));

    let mut unblocked_damage = 0i32;
    // CR 509.1: greedy 1:1 blocker assignment. Track which blockers have been
    // committed rather than a single advancing cursor: a blocker that can't
    // legally block the CURRENT attacker (e.g. a ground creature vs a flyer)
    // must remain available for later attackers it CAN block. A shared cursor
    // permanently discarded such a blocker, over-estimating crackback and making
    // the AI hold back profitable attacks.
    let mut used = vec![false; our_blockers.len()];
    for &(opp_id, opp_power) in &opp_attackers {
        // Keyword lookup mirrors the power lookup: prefer the projected view
        // (e.g., Battle Cry / Mentor pumps, newly-granted Trample).
        let opp_obj = match projected_state
            .and_then(|ps| ps.objects.get(&opp_id))
            .or_else(|| state.objects.get(&opp_id))
        {
            Some(o) => o,
            None => continue,
        };
        // First not-yet-committed blocker that can legally block this attacker.
        let mut blocked = false;
        for (i, &bid) in our_blockers.iter().enumerate() {
            if used[i] {
                continue;
            }
            if !slices.can_block_pair(attacker_source, bid, opp_id) {
                continue; // skip — still available for other attackers
            }
            used[i] = true;
            blocked = true;
            if opp_obj.has_keyword(&Keyword::Trample) {
                let blocker_toughness = attacker_source
                    .objects
                    .get(&bid)
                    .and_then(|b| b.toughness(Reader::Outside))
                    .unwrap_or(0);
                unblocked_damage += (opp_power - blocker_toughness).max(0);
            }
            break;
        }
        if !blocked {
            unblocked_damage += opp_power;
        }
    }

    unblocked_damage
}

/// CR 510.1a: the combat damage `obj` assigns, from the engine's authority.
/// Differs from power under effects such as Felothar the Steadfast's.
pub(crate) fn assigned_damage(obj: &GameObject) -> i32 {
    i32::try_from(combat_damage_amount(obj)).unwrap_or(i32::MAX)
}

/// Combat damage `player`'s board threatens. CR 702.3b: creatures that
/// defender keeps from attacking threaten none.
fn battlefield_power(state: &GameState, player: PlayerId) -> i32 {
    sum_power(state, &creatures_not_held_by_defender(state, player))
}

/// Combat damage the creatures `ids` assign in total.
pub(crate) fn sum_power(state: &GameState, ids: &[ObjectId]) -> i32 {
    ids.iter()
        .filter_map(|id| state.objects.get(id))
        .map(assigned_damage)
        .sum()
}

/// CR 509.1 + CR 702.19b: Returns true when no legal blocker assignment can
/// prevent lethal life loss against `attacker_ids`. Computes an *optimistic*
/// upper bound on absorption (any blocker can block any attacker; chumping
/// non-trample fully neutralizes one attacker; tramplers absorb only blocker
/// toughness; unblockable attackers absorb nothing) and bails only when even
/// that upper bound leaves residual damage >= life.
///
/// The relaxation makes this a *safe* fast-path: false negatives (missing a
/// bail) only cost CPU; false positives (bailing when a save existed) cannot
/// happen because the bound dominates any real assignment's absorption.
///
/// Optimal allocation under the relaxation: a blocker spent chumping absorbs the
/// attacker's full power (toughness-independent); a blocker spent on trample
/// absorbs its own toughness. Chumping the most attackers is NOT always optimal —
/// chumping a low-power attacker can waste a high-toughness blocker that would
/// soak more trample. So maximize over every chump count `k` in `0..=min(chumps,
/// blockers)`: chump the `k` highest-power attackers (using the `k` smallest
/// blockers) and reserve the `blockers - k` largest-toughness blockers for trample.
fn block_is_futile(
    state: &GameState,
    player: PlayerId,
    attacker_ids: &[ObjectId],
    available_blockers: &[ObjectId],
) -> bool {
    let life = state.players[player.0 as usize].life;
    if life <= 0 {
        return false; // Already dead; let SBAs handle it, don't short-circuit.
    }

    let mut chumpable_powers: Vec<i32> = Vec::new();
    let mut trample_power: i32 = 0;
    let mut unblockable_power: i32 = 0;
    let mut total_attacker_power: i32 = 0;

    for &aid in attacker_ids {
        let Some(a) = state.objects.get(&aid) else {
            continue;
        };
        let power = assigned_damage(a);
        total_attacker_power += power;
        if has_cant_be_blocked(state, a) {
            unblockable_power += power;
        } else if a.has_keyword(&Keyword::Trample) {
            trample_power += power;
        } else {
            chumpable_powers.push(power);
        }
    }

    // Optimistic chump: highest-power non-trample attackers fully absorbed first.
    chumpable_powers.sort_unstable_by(|a, b| b.cmp(a));
    let mut blocker_toughnesses: Vec<i32> = available_blockers
        .iter()
        .filter_map(|&id| {
            state
                .objects
                .get(&id)
                .and_then(|o| o.toughness(Reader::Outside))
        })
        .map(|t| t.max(0))
        .collect();
    blocker_toughnesses.sort_unstable_by(|a, b| b.cmp(a));

    // CR 510.1c: Chumping a non-trample attacker absorbs its full power regardless
    // of the blocker's toughness, so chump with the SMALLEST blockers and reserve
    // the LARGEST-toughness ones to soak trample. `blocker_toughnesses` is sorted
    // descending, so `toughness_prefix[m]` is the absorption of the m largest.
    let total_blockers = blocker_toughnesses.len();
    let mut toughness_prefix = vec![0i32; total_blockers + 1];
    for (i, &t) in blocker_toughnesses.iter().enumerate() {
        toughness_prefix[i + 1] = toughness_prefix[i] + t;
    }

    // Maximize absorption over every chump count `k`: chumping the `k` biggest
    // attackers frees the `total_blockers - k` largest blockers for trample.
    // Forcing the maximum `k` under-counted absorption (a small chump can cost a
    // big trample blocker) and wrongly reported survivable boards as futile.
    let max_chump = chumpable_powers.len().min(total_blockers);
    let mut max_absorption = 0;
    let mut chump_absorption = 0;
    for k in 0..=max_chump {
        if k > 0 {
            chump_absorption += chumpable_powers[k - 1];
        }
        let trample_absorption = trample_power.min(toughness_prefix[total_blockers - k]);
        max_absorption = max_absorption.max(chump_absorption + trample_absorption);
    }
    let min_residual = total_attacker_power - max_absorption;

    // Residual = unblockable_power + uncovered chumpables + uncovered trample.
    // Absorption only ever neutralizes chumpable/trample power, never unblockable,
    // so the residual can never drop below the unblockable total. Bail iff residual
    // STRICTLY EXCEEDS life — at exact lethal we still chump per the existing
    // "minimize damage even when dying" semantics (opponent miscounts / lifegain).
    debug_assert!(min_residual >= unblockable_power);
    debug_assert!(max_absorption <= chumpable_powers.iter().sum::<i32>() + trample_power);
    min_residual > life
}

/// Check if a creature can attack (not tapped, no defender, no summoning sickness).
fn can_attack(state: &GameState, obj_id: ObjectId) -> bool {
    let obj = match state.objects.get(&obj_id) {
        Some(o) => o,
        None => return false,
    };

    if obj.zone != Zone::Battlefield {
        return false;
    }
    if !obj.card_types.core_types.contains(&CoreType::Creature) {
        return false;
    }
    if obj.tapped {
        return false;
    }
    if obj.has_keyword(&Keyword::Defender) {
        return false;
    }

    // CR 508.1c + CR 611.2c: respect an active additional-combat attacker
    // restriction (Last Night Together / Bumi). Hardens this hypothetical/test
    // fallback path; at runtime the AI consumes the engine's pre-filtered
    // valid_attacker_ids, and validate_attackers remains the ultimate gate.
    if !engine::game::combat::passes_combat_attacker_restriction(state, obj_id) {
        return false;
    }

    // Summoning sickness check
    if obj.has_keyword(&Keyword::Haste) {
        return true;
    }
    obj.entered_battlefield_turn
        .is_some_and(|etb| etb < state.turn_number)
}

/// Returns true when the AI can deal lethal damage this turn by attacking:
/// - Tapped status bars every opponent creature from blocking (no blockers available)
/// - For some opponent, the damage assigned by the AI's creatures that can attack that
///   player >= that player's life total
///
/// Used in the pre-combat main phase to discourage spending resources (mana from
/// dorks, convoke creatures) before attacking when a winning attack is available.
pub fn is_lethal_attack_available(state: &GameState, ai_player: PlayerId) -> bool {
    let opponents: Vec<PlayerId> = players::opponents(state, ai_player);
    if opponents.is_empty() {
        return false;
    }
    let min_opp_life = opponents
        .iter()
        .map(|&opp| state.players[opp.0 as usize].life)
        .min()
        .unwrap_or(20);
    if min_opp_life <= 0 {
        return false;
    }
    // Check if tapped status leaves ANY opponent creature free to block.
    let any_untapped_blocker = opponents.iter().any(|&opp| {
        state.battlefield.iter().any(|&id| {
            state.objects.get(&id).is_some_and(|o| {
                o.controller == opp
                    && o.card_types.core_types.contains(&CoreType::Creature)
                    && !tapped_status_bars_block(state, o)
            })
        })
    });
    if any_untapped_blocker {
        return false;
    }
    // Cheap upper bound: build the engine's attack prompt only if the board could kill.
    let board_damage: i32 = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| {
            obj.controller == ai_player && obj.card_types.core_types.contains(&CoreType::Creature)
        })
        .map(assigned_damage)
        .sum();
    if board_damage < min_opp_life {
        return false;
    }
    // CR 508.1b + CR 508.1c: a creature may be able to attack only some players, so
    // read the engine's targets per attacker and total each opponent's separately.
    let WaitingFor::DeclareAttackers {
        valid_attack_targets_by_attacker: Some(targets_by_attacker),
        ..
    } = build_declare_attackers_waiting_for(state, ai_player)
    else {
        return false;
    };
    opponents.iter().any(|&opp| {
        let damage: i32 = targets_by_attacker
            .iter()
            .filter(|(_, targets)| targets.contains(&AttackTarget::Player(opp)))
            .filter_map(|(id, _)| state.objects.get(id))
            .filter(|obj| obj.controller == ai_player)
            .map(assigned_damage)
            .sum();
        damage >= state.players[opp.0 as usize].life
    })
}

/// Check if a creature has the absolute "can't be blocked" static ability.
/// Intentionally excludes CantBeBlockedExceptBy / CantBeBlockedBy — those creatures
/// can still be blocked by matching creatures and should go through normal evaluation.
///
/// CR 702.26b + CR 114.4 + CR 604.1: route through the engine's single-authority
/// `active_static_definitions` helper so a phased-out attacker with CantBeBlocked
/// is not mis-evaluated by the combat AI.
fn has_cant_be_blocked(state: &GameState, obj: &engine::game::game_object::GameObject) -> bool {
    engine::game::functioning_abilities::active_static_definitions(state, obj)
        .any(|sd| sd.mode == StaticMode::CantBeBlocked)
}

/// Check if a blocker can legally block an attacker, using the engine's pre-validated
/// `valid_block_targets` map when available. Falls back to the engine's `can_block_pair`
/// when the map is not provided (e.g. unit tests without a WaitingFor state).
fn can_block_with_engine_map(
    state: &GameState,
    blocker_id: ObjectId,
    attacker_id: ObjectId,
    valid_block_targets: Option<&HashMap<ObjectId, Vec<ObjectId>>>,
) -> bool {
    if let Some(map) = valid_block_targets {
        map.get(&blocker_id)
            .is_some_and(|targets| targets.contains(&attacker_id))
    } else {
        can_block_pair(state, blocker_id, attacker_id)
    }
}

/// The block a rational defending player would commit against one attacker,
/// described from the ATTACKER's point of view.
pub(crate) struct DefenderBlock {
    /// The exact blocker whose value may be credited by a proposal. `None` for a
    /// synthetic latent man-land body (it has no `ObjectId` yet).
    pub(crate) blocker_id: Option<ObjectId>,
    /// Value of the blocking creature the defender chooses.
    pub(crate) blocker_value: f64,
    /// Whether the attacker kills that blocker in the exchange.
    pub(crate) kills_blocker: bool,
    /// Whether the attacker survives the exchange.
    pub(crate) attacker_survives: bool,
    /// The defender's own utility from making this block: attacker value removed
    /// (if the block is lethal) minus blocker value lost (if it dies). `<= 0`
    /// means a rational defender would not make this block at all — the
    /// `defender_best_block` `max_by` still returns it as the least-bad option,
    /// so callers that need "would the defender actually block" must check this.
    pub(crate) defender_gain: f64,
}

impl DefenderBlock {
    /// `outcome` is [`block_exchange`]'s: whether the blocker kills the attacker,
    /// and whether it survives.
    fn new(
        blocker_id: Option<ObjectId>,
        attacker_value: f64,
        blocker_value: f64,
        (blocker_kills_attacker, blocker_survives): (bool, bool),
    ) -> Self {
        // Defender utility: the attacker value it removes (only if the block
        // is lethal) minus the value of its own blocker (only if that blocker
        // dies). A free kill scores `attacker_value`; a trade nets the
        // difference; a chump that dies for nothing scores negative.
        let defender_gain = (if blocker_kills_attacker {
            attacker_value
        } else {
            0.0
        }) - (if blocker_survives { 0.0 } else { blocker_value });
        Self {
            blocker_id,
            blocker_value,
            kills_blocker: !blocker_survives,
            attacker_survives: !blocker_kills_attacker,
            defender_gain,
        }
    }
}

/// CR 509.1a: Choose the block the defending player would actually make against
/// a single attacker. A rational defender maximizes its own value — it kills the
/// attacker when that is value-positive, preferring a blocker that survives the
/// exchange (a "free" kill via first strike or a larger body, CR 702.7b) and
/// otherwise the cheapest creature whose loss the kill justifies. Returns `None`
/// when no creature can legally block (the attack connects unimpeded). An
/// indeterminate exchange leaves the best block unknown.
///
/// This deliberately models the defender's *best* block rather than its cheapest
/// creature. The cheapest-blocker model let the AI swing doomed creatures on the
/// false premise of a favorable trade the defender would sidestep — e.g. a 1/1
/// attacker into a 2/1 first-striker that eats it for free while a 2/1 token sat
/// nearby looking like an even trade.
fn defender_best_block(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    attacker_id: ObjectId,
    attacker_value: f64,
    blockers: &[ObjectId],
    slices: &BlockLegalitySlices<'_>,
) -> Result<Option<DefenderBlock>, ()> {
    let eligible: Vec<_> = blockers
        .iter()
        .copied()
        .filter(|&bid| slices.can_block_pair(state, bid, attacker_id))
        .collect();
    defender_best_block_from_eligible(
        state,
        damage,
        attacker_id,
        attacker_value,
        &eligible,
        |id| evaluate_creature(state, id),
    )
}

/// Chooses the best single blocker from a legality-filtered list. The expanded
/// multiplayer comparison performs the expensive legality sweep under its
/// operation ceiling, so it must reuse that exact result here.
fn defender_best_block_from_eligible<F>(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    attacker_id: ObjectId,
    attacker_value: f64,
    eligible_blockers: &[ObjectId],
    value_for: F,
) -> Result<Option<DefenderBlock>, ()>
where
    F: Fn(ObjectId) -> f64,
{
    let attacker = state.objects.get(&attacker_id).ok_or(())?;
    eligible_blockers
        .iter()
        .filter_map(|id| state.objects.get(id))
        .map(|blocker| {
            real_block(
                damage,
                blocker,
                attacker,
                attacker_value,
                value_for(blocker.id),
            )
        })
        .reduce(preferred_defender_block)
        .transpose()
}

/// CR 509.1a: one creature's block of `attacker`, as the defending player would price it.
/// `Err` when the exchange is indeterminate.
pub(crate) fn real_block(
    damage: &mut CombatDamageForecast<'_>,
    blocker: &GameObject,
    attacker: &GameObject,
    attacker_value: f64,
    blocker_value: f64,
) -> Result<DefenderBlock, ()> {
    // CR 702.7b + CR 702.4b + CR 702.2c: keyword-aware outcome (first
    // strike, double strike, deathtouch), not a raw P/T comparison.
    let outcome = evaluate_block_outcome(damage, blocker, attacker).ok_or(())?;
    Ok(DefenderBlock::new(
        Some(blocker.id),
        attacker_value,
        blocker_value,
        outcome,
    ))
}

fn preferred_defender_block(
    left: Result<DefenderBlock, ()>,
    right: Result<DefenderBlock, ()>,
) -> Result<DefenderBlock, ()> {
    let left = left?;
    let right = right?;
    Ok(if left.defender_gain > right.defender_gain {
        left
    } else {
        right
    })
}

/// Minimal combat-relevant stats for one creature or one synthetic animated
/// body, so the exchange math (CR 702.7 / CR 702.4 / CR 702.2) runs against
/// both a real `GameObject` and a latent man-land body identically.
struct BlockStats {
    id: ObjectId,
    controller: PlayerId,
    power: i32,
    toughness: i32,
    /// Damage already marked this turn — combat damage stacks on top of it
    /// toward the lethal threshold (CR 704.5g, engine `combat_damage`).
    damage_marked: i32,
    first_strike: bool,
    double_strike: bool,
    deathtouch: bool,
    /// CR 702.80a / 702.90c: this creature's combat damage to a creature is
    /// dealt as -1/-1 counters (wither / infect), not marked damage.
    damage_as_counters: bool,
    /// CR 702.12b: damage never destroys an indestructible creature, and
    /// deathtouch's destroy (CR 702.2c) is likewise prevented. It does NOT
    /// prevent the CR 704.5f 0-toughness state-based death.
    indestructible: bool,
}

impl BlockStats {
    fn for_exchange(
        damage: &mut CombatDamageForecast<'_>,
        source: &GameObject,
        recipient: ObjectId,
        projected_object: Option<&GameObject>,
    ) -> Option<Self> {
        Some(Self {
            id: source.id,
            controller: source.controller,
            power: assigned_damage(source),
            toughness: source.toughness(Reader::Outside).unwrap_or(0),
            damage_marked: i32::try_from(source.damage_marked(Reader::Outside)).unwrap_or(i32::MAX),
            first_strike: source.has_keyword(&Keyword::FirstStrike),
            double_strike: source.has_keyword(&Keyword::DoubleStrike),
            deathtouch: source.has_keyword(&Keyword::Deathtouch),
            damage_as_counters: damage.results_in_counters(
                source.id,
                &TargetRef::Object(recipient),
                projected_object,
            )?,
            indestructible: source.has_keyword(&Keyword::Indestructible),
        })
    }
}

/// One creature's mutable state threaded through the two combat damage steps.
struct Combatant<'a> {
    stats: &'a BlockStats,
    /// -1/-1 counters accrued during this exchange (wither / infect hits).
    minus_counters: i32,
    /// Damage marked (starts at the pre-existing `damage_marked`).
    marked: i32,
    /// CR 702.2b: has been dealt damage by a deathtouch source this exchange.
    deathtouched: bool,
}

impl<'a> Combatant<'a> {
    fn new(stats: &'a BlockStats) -> Self {
        Self {
            stats,
            minus_counters: 0,
            marked: stats.damage_marked,
            deathtouched: false,
        }
    }

    /// CR 613: -1/-1 counters lower power and toughness.
    fn power(&self) -> i32 {
        (self.stats.power - self.minus_counters).max(0)
    }
    fn toughness(&self) -> i32 {
        self.stats.toughness - self.minus_counters
    }

    /// Apply one creature's combat damage. `amount` is the dealer's effective
    /// power at the start of the step (simultaneity).
    fn take_hit(&mut self, amount: i32, from_deathtouch: bool, as_counters: bool) {
        if amount <= 0 {
            return;
        }
        if as_counters {
            self.minus_counters += amount; // CR 702.80a / 702.90c
        } else {
            self.marked += amount; // CR 120.3e
        }
        if from_deathtouch {
            self.deathtouched = true; // CR 702.2b
        }
    }

    /// State-based death check after a damage step.
    fn dead(&self) -> bool {
        // CR 704.5f: 0-or-less toughness — nothing (indestructible included)
        // saves it.
        if self.toughness() <= 0 {
            return true;
        }
        // CR 702.12b: indestructible is not destroyed by lethal damage or by a
        // deathtouch source.
        if self.stats.indestructible {
            return false;
        }
        // CR 702.2b: any deathtouch damage; CR 704.5g: marked >= toughness.
        self.deathtouched || self.marked >= self.toughness()
    }
}

fn combat_hit_counter_placement_can_change(
    damage: &mut CombatDamageForecast<'_>,
    source: &BlockStats,
    recipient: ObjectId,
    amount: i32,
) -> Option<bool> {
    if !source.damage_as_counters || amount <= 0 {
        return Some(false);
    }
    damage.counter_placement_can_change(source.controller, recipient, amount as u32)
}

/// Stop the exchange when the hit's outcome is unknown.
fn apply_combat_exchange_hit(
    damage: &mut CombatDamageForecast<'_>,
    source: &BlockStats,
    target: &mut Combatant<'_>,
    amount: i32,
) -> Option<()> {
    if combat_hit_counter_placement_can_change(damage, source, target.stats.id, amount)? {
        // CR 702.2b: the actual hit can kill even with no guaranteed counters.
        target.deathtouched |= source.deathtouch && amount > 0;
        return target.dead().then_some(());
    }
    target.take_hit(amount, source.deathtouch, source.damage_as_counters);
    Some(())
}

/// `(blocker_kills_attacker, blocker_survives)` for one blocker vs. one
/// attacker. Resolves the two combat damage steps in sequence per CR 510.1a–d:
/// first-strike / double-strike creatures assign in the first step; then any
/// creature still alive that has double strike (CR 702.4b) or lacks first
/// strike (CR 702.7b) assigns in the second. A creature dead after step 1 deals
/// nothing in step 2. Wither / infect damage (CR 702.80 / 702.90) accrues as
/// -1/-1 counters, so it shrinks P/T for the second step and can push a
/// blocker — indestructible included — to 0 toughness (CR 704.5f).
fn block_exchange(
    damage: &mut CombatDamageForecast<'_>,
    blocker: &BlockStats,
    attacker: &BlockStats,
) -> Option<(bool, bool)> {
    let a_first = attacker.first_strike || attacker.double_strike;
    let b_first = blocker.first_strike || blocker.double_strike;

    let mut atk = Combatant::new(attacker);
    let mut blk = Combatant::new(blocker);

    // Step 1 (CR 510.1a) — only first/double strikers assign, simultaneously.
    let a_p1 = if a_first { atk.power() } else { 0 };
    let b_p1 = if b_first { blk.power() } else { 0 };
    apply_combat_exchange_hit(damage, attacker, &mut blk, a_p1)?;
    apply_combat_exchange_hit(damage, blocker, &mut atk, b_p1)?;
    let atk_dead_1 = atk.dead();
    let blk_dead_1 = blk.dead();

    // Step 2 (CR 510.1c/d) — survivors that double strike or did not strike
    // first, using their step-2 (counter-reduced) power, simultaneously.
    let atk_deals_2 = !atk_dead_1 && (attacker.double_strike || !a_first);
    let blk_deals_2 = !blk_dead_1 && (blocker.double_strike || !b_first);
    let a_p2 = if atk_deals_2 { atk.power() } else { 0 };
    let b_p2 = if blk_deals_2 { blk.power() } else { 0 };
    apply_combat_exchange_hit(damage, attacker, &mut blk, a_p2)?;
    apply_combat_exchange_hit(damage, blocker, &mut atk, b_p2)?;

    Some((atk.dead(), !blk.dead()))
}

/// Evaluate whether a single blocker kills the attacker and/or survives combat.
fn evaluate_block_outcome(
    damage: &mut CombatDamageForecast<'_>,
    blocker: &GameObject,
    attacker: &GameObject,
) -> Option<(bool, bool)> {
    let blocker_stats = BlockStats::for_exchange(damage, blocker, attacker.id, None)?;
    let attacker_stats = BlockStats::for_exchange(damage, attacker, blocker.id, None)?;
    block_exchange(damage, &blocker_stats, &attacker_stats)
}

/// CR 509.1a: man-lands the defender could still animate this combat, as latent
/// blockers. Structural detection (any activated ability that adds the Creature
/// type — no card-name list). Included only when the defender has the open mana
/// for the activation (CR 602.1) and activating it would not leave the source
/// tapped (CR 508.1a / CR 509.1a). Summoning sickness is irrelevant: CR 302.6
/// restricts attacking and tap-abilities, never blocking, so a land animated
/// this turn still blocks.
pub(crate) fn latent_blockers(state: &GameState, defender: PlayerId) -> Vec<GameObject> {
    let open_mana = available_mana(state, defender);
    if open_mana == 0 {
        return Vec::new();
    }
    let mut bodies = Vec::new();
    for &id in &state.battlefield {
        let Some(obj) = state.objects.get(&id) else {
            continue;
        };
        if obj.controller != defender
            || obj.tapped
            || obj.card_types.core_types.contains(&CoreType::Creature)
        {
            continue;
        }
        for (index, ability) in engine::game::casting::activated_ability_definitions(state, id) {
            if !manland::animates_source(&ability) {
                continue;
            }
            match manland::animation_mana_value(&ability) {
                Some(cost) if cost <= open_mana => {}
                _ => continue,
            }
            if manland::activation_leaves_source_tapped(state, defender, id, index, &ability) {
                continue;
            }
            // `None` = a modal ability with mutually exclusive bodies; skip
            // rather than credit a body no legal activation produces.
            if let Some(body) = manland::extract_body(&ability) {
                let mut projected = obj.clone();
                projected.card_types.core_types.push(CoreType::Creature);
                projected.set_power(Some(body.power));
                projected.set_toughness(Some(body.toughness));
                projected.keywords.extend(body.keywords);
                bodies.push(projected);
            }
            break;
        }
    }
    bodies
}

/// CR 509.1b: approximate the common evasion gates for a latent blocker:
/// CR 702.9b flying (needs flying or CR 702.17 reach), CR 702.28b shadow,
/// CR 702.111b menace. Evasion this doesn't model falls through as "can block",
/// which can only ever over-credit a latent blocker in a rare corner — the EV
/// math already discounts latent blocks by `latent_blocker_credence`.
pub(crate) fn latent_body_can_block(body: &GameObject, attacker: &GameObject) -> bool {
    if attacker.has_keyword(&Keyword::Flying)
        && !body.has_keyword(&Keyword::Flying)
        && !body.has_keyword(&Keyword::Reach)
    {
        return false;
    }
    // CR 702.28b: shadow can block / be blocked only by shadow.
    if attacker.has_keyword(&Keyword::Shadow) != body.has_keyword(&Keyword::Shadow) {
        return false;
    }
    // CR 702.111b: menace needs two or more blockers; a lone latent body can't.
    if attacker.has_keyword(&Keyword::Menace) {
        return false;
    }
    true
}

/// CR 509.1a: [`real_block`] for a latent man-land body.
pub(crate) fn latent_block(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    body: &GameObject,
    attacker: &GameObject,
    attacker_value: f64,
) -> Result<DefenderBlock, ()> {
    let blocker_value = creature_combat_value(
        body.power(Reader::Outside).unwrap_or(0),
        body.toughness(Reader::Outside).unwrap_or(0),
        |keyword| body.has_keyword(keyword),
        &KeywordBonuses::default(),
    );
    let blocker_stats = BlockStats::for_exchange(damage, body, attacker.id, Some(body)).ok_or(())?;
    let attacker_stats =
        BlockStats::for_exchange(damage, attacker, body.id, Some(body)).ok_or(())?;
    // The placement filter needs the animated recipient's characteristics.
    // Charge the decision before cloning and keep projected results local.
    let outcome = if attacker_stats.damage_as_counters {
        damage.reserve_projection().ok_or(())?;
        let mut projected = state.clone();
        projected.objects.insert(body.id, body.clone());
        block_exchange(
            &mut CombatDamageForecast::new(&projected),
            &blocker_stats,
            &attacker_stats,
        )
    } else {
        block_exchange(damage, &blocker_stats, &attacker_stats)
    }
    .ok_or(())?;
    Ok(DefenderBlock::new(
        None,
        attacker_value,
        blocker_value,
        outcome,
    ))
}

/// CR 509.1a: the block a rational defender would make with one of its latent
/// man-land bodies — the analog of [`defender_best_block`] over synthetic bodies.
fn latent_defender_best_block(
    state: &GameState,
    damage: &mut CombatDamageForecast<'_>,
    attacker_id: ObjectId,
    attacker_value: f64,
    latent: &[GameObject],
) -> Result<Option<DefenderBlock>, ()> {
    let attacker = state.objects.get(&attacker_id).ok_or(())?;
    latent
        .iter()
        .filter(|body| latent_body_can_block(body, attacker))
        .map(|body| latent_block(state, damage, body, attacker, attacker_value))
        .reduce(preferred_defender_block)
        .transpose()
}

/// Probability mass that the defender's open mana is a combat trick / burn spell
/// that turns a would-be-safe or trading attack into a loss.
///
/// `opponent_threat` is the difficulty-gated profile from
/// `search::build_ai_context_with_session` — this function never builds its own,
/// so the estimate respects the difficulty's information boundary. A `Full`
/// profile (`pool_size > 0`) is mana-gated via `castable_probabilities`; an
/// archetype-only profile carries fixed base rates read directly; with no
/// profile (no threat-awareness) a bounded open-mana proxy is used.
///
/// Ceiling on the trick term. A generic `combat_trick` base rate is a weak
/// signal — we don't know the defender holds one, or that it changes *this*
/// exchange — so it may only ever nudge a borderline attack, never veto it. (An
/// earlier cut fed the un-ceilinged rate into `P(won't connect)` for every
/// attack and `ai-gate` failed `enchantress-mirror`: a 0.1–0.3 archetype base
/// rate applied blind systematically suppresses aggression.)
const MAX_TRICK_FLIP: f64 = 0.15;

/// P(the defender holds a combat trick that flips a block we are currently
/// discounting — a favorable/even trade they'd otherwise decline — into a
/// lethal one). `combat_trick` category only.
///
/// Deliberately NOT modelled: removal in response and player-only burn.
/// `direct_damage` (player-bound `EachSourceDealsDamage` / `Any` burn) cannot
/// touch combat damage. Removal that stops an unblocked attacker needs *known*
/// legal, lethal removal — a generic `targeted_removal` base rate applied to
/// every attack is a connection veto, so it is excluded.
///
/// CR 508.2 + CR 117.1a: the defender responds at instant speed only when it is
/// not their turn and they have untapped mana. `opponent_threat` is the
/// difficulty-gated profile — never a parallel full-information source.
fn defender_trick_risk(
    state: &GameState,
    defender: PlayerId,
    profile: &AiProfile,
    opponent_threat: Option<&crate::threat_profile::ThreatProfile>,
) -> f64 {
    if state.active_player == defender || available_mana(state, defender) == 0 {
        return 0.0;
    }
    let raw = match opponent_threat {
        Some(threat) if threat.pool_size > 0 => {
            crate::threat_profile::castable_probabilities(threat, state, defender).combat_trick
        }
        Some(threat) => threat.probabilities.combat_trick,
        None => (f64::from(available_mana(state, defender).saturating_sub(1)) * 0.08).min(0.25),
    };
    (raw * profile.trick_risk_scale).clamp(0.0, MAX_TRICK_FLIP)
}

/// Extra EV credited to a marginal attack that has a reason to force damage
/// through beyond raw face damage.
const RACE_ATTACK_UPSIDE: f64 = 2.5;
const PLANESWALKER_PRESSURE_UPSIDE: f64 = 1.5;
/// `race_clock` turns-to-die at or above which the opponent is "not a clock",
/// so `PreserveAdvantage` marginal attacks must clear `offclock_attack_ev_floor`.
pub(crate) const OFF_CLOCK_TURNS: u32 = 4;

struct AttackEvInputs<'a> {
    objective: CombatObjective,
    attacker: &'a engine::game::game_object::GameObject,
    attacker_value: f64,
    real_block: Option<&'a DefenderBlock>,
    latent_block: Option<&'a DefenderBlock>,
    latent_credence: f64,
    trick_risk: f64,
    my_open_mana: u32,
    no_follow_up_mult: f64,
    offclock: bool,
    offclock_ev_floor: f64,
    pw_target_available: bool,
}

/// `CombatEvModel::DownsideWeighted` gate:
/// `expected_damage - P(bad_block) * value_at_risk + upside` vs. an
/// objective-scaled floor. `PushLethal` always attacks.
///
/// - `expected_damage` is discounted by `P(won't connect)` — a real block the
///   defender would actually make (`defender_gain > 0`), a latent man-land block
///   (weighted by `latent_credence`), or a trick that flips a currently-discounted
///   block (`trick_risk`, ceilinged low, needs a body).
/// - `P(bad_block)` is the chance we lose the attacker with no compensation: a
///   real/latent block that kills it, or a trick that turns a discounted block
///   lethal. A favorable or even trade is not "bad" — it has `defender_gain <= 0`,
///   so the defender is modelled as declining and we connect.
/// - A generic removal / burn base rate is deliberately NOT a connection veto, so
///   a truly unblocked attacker connects.
/// - The off-clock floor holds a 0-expected-damage marginal attack it would let
///   through at floor 0.
fn should_attack_ev(input: &AttackEvInputs<'_>) -> bool {
    if input.objective == CombatObjective::PushLethal {
        return true;
    }

    let power = f64::from(assigned_damage(input.attacker));
    let has_lifelink = input.attacker.has_keyword(&Keyword::Lifelink);

    // CR 903.8: never trade the commander outside lethal — mirror
    // should_attack_given_objective. "Safe" here = the block is pure free damage.
    let block_is_free = |b: &DefenderBlock| b.kills_blocker && b.attacker_survives;
    if input.attacker.is_commander {
        let real_ok = input.real_block.is_none_or(block_is_free);
        let latent_ok = input.latent_block.is_none_or(block_is_free);
        if !(real_ok && latent_ok) {
            return false;
        }
    }

    let value_at_risk = input.attacker_value
        * if input.my_open_mana == 0 {
            input.no_follow_up_mult
        } else {
            1.0
        };

    // CR 509.1a: would the defender actually make this block? `defender_best_block`
    // returns the least-bad block even when none is worth making, so gate on
    // `defender_gain`: a non-positive gain means the defender declines and we
    // connect. Any block they *would* make (`defender_gain > 0`) kills our
    // attacker without adequate compensation — a favorable or even trade already
    // has `defender_gain <= 0` (attacker value removed ≤ blocker value lost), so
    // it lands in the "declines / we connect" branch, matching Basic's
    // `favorable_trade` arm.
    let real_blocks = input.real_block.is_some_and(|b| b.defender_gain > 0.0);
    let latent_blocks = input.latent_block.is_some_and(|b| b.defender_gain > 0.0);
    let has_body = input.real_block.is_some() || input.latent_block.is_some();
    let trick = input.trick_risk.clamp(0.0, MAX_TRICK_FLIP);

    let base_block = if real_blocks {
        1.0
    } else if latent_blocks {
        input.latent_credence
    } else {
        0.0
    };
    // CR 508.2 + CR 117.1a: the defender responds at instant speed. A trick only
    // matters when a body could block but the block is currently discounted (a
    // favorable/even trade they'd decline) — a pump can flip that block lethal.
    // It is NOT a blanket "won't connect" discount: a truly unblocked attacker
    // connects (a generic trick/removal probability is not a connection veto).
    let trick_flip = if has_body && !real_blocks && !latent_blocks {
        trick
    } else {
        0.0
    };
    let p_block_any = base_block.max(trick_flip);

    let mut p_bad_block = base_block.max(trick_flip);
    if real_blocks || latent_blocks {
        p_bad_block = p_bad_block.max(trick);
    }

    let lifelink_bonus = if has_lifelink { 0.5 } else { 0.0 };
    let expected_dmg = power * (1.0 - p_block_any) * (1.0 + lifelink_bonus);

    let upside = match input.objective {
        CombatObjective::Race => RACE_ATTACK_UPSIDE,
        _ if input.pw_target_available => PLANESWALKER_PRESSURE_UPSIDE,
        _ => 0.0,
    };

    let ev = expected_dmg - p_bad_block * value_at_risk + upside;

    let floor = match input.objective {
        CombatObjective::PreserveAdvantage if input.offclock => input.offclock_ev_floor,
        _ => 0.0,
    };
    ev > floor
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{create_config, AiDifficulty, Platform};
    use crate::planner::cached_position_hash;
    use crate::projection::ProjectionKey;
    use engine::game::combat::{get_valid_attacker_ids, AttackerInfo, CombatState};
    use engine::game::game_object::ObjectIncarnationRefExt;
    use engine::game::scenario::{GameScenario, P0};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        ContinuousModification, Duration, Effect, EffectScope, PreventionAmount, PreventionScope,
        ResolvedAbility, TargetFilter,
    };
    use engine::types::identifiers::CardId;
    use engine::types::keywords::ProtectionTarget;
    use rand::{rngs::SmallRng, SeedableRng};
    use std::time::Instant;

    fn setup() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state
    }

    fn setup_multiplayer(player_count: u8) -> GameState {
        let mut state = GameState::new(
            engine::types::format::FormatConfig::free_for_all(),
            player_count,
            42,
        );
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state
    }

    fn install_combat_prevention_shield(state: &mut GameState, player: PlayerId) {
        let card_id = CardId(state.next_object_id);
        let shield_source = create_object(
            state,
            card_id,
            player,
            "Combat prevention".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::PreventDamage {
                amount: PreventionAmount::All,
                amount_dynamic: None,
                target: TargetFilter::Controller,
                recipient_scope: EffectScope::Single,
                scope: PreventionScope::CombatDamage,
                damage_source_filter: None,
                prevention_duration: None,
                lifetime: engine::types::ability::RedirectionLifetime::Continuous,
            },
            Vec::new(),
            shield_source,
            player,
        );
        let mut events = Vec::new();
        engine::game::effects::prevent_damage::resolve(state, &ability, &mut events)
            .expect("the engine installs a combat prevention shield");
    }

    fn assert_mandatory_permanent_target(
        state: &mut GameState,
        attacker: ObjectId,
        target: AttackTarget,
    ) {
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        let WaitingFor::DeclareAttackers {
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &state.waiting_for
        else {
            panic!("attacker prompt")
        };
        assert!(valid_attack_targets.contains(&target));
        assert!(valid_attack_targets_by_attacker
            .as_ref()
            .and_then(|m| m.get(&attacker))
            .is_some_and(|v| v.contains(&target)));
        let config = create_config(AiDifficulty::Hard, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(state, PlayerId(0), &config, &mut rng)
            .expect("attack action");
        assert!(
            matches!(&action, engine::types::actions::GameAction::DeclareAttackers { attacks, .. } if attacks == &vec![(attacker, target)])
        );
        engine::game::engine::apply_as_current(state, action)
            .expect("mandatory target action is legal");
    }

    #[test]
    fn public_choice_retains_mandatory_planeswalker_target_through_completion() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Forced", 3, 3, vec![]);
        let planeswalker = add_planeswalker(&mut state, PlayerId(1), 4);
        let permanent = engine::types::identifiers::ObjectIncarnationRef::from_object(
            state.objects.get(&planeswalker).unwrap(),
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(engine::types::statics::StaticMode::MustAttackDefender {
                    defender: engine::types::statics::RequiredDefender::Permanent { permanent },
                })
                .affected(engine::types::ability::TargetFilter::SelfRef),
            );
        assert_mandatory_permanent_target(
            &mut state,
            attacker,
            AttackTarget::Planeswalker(planeswalker),
        );
    }

    #[test]
    fn public_choice_retains_mandatory_battle_target_through_completion() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Forced", 3, 3, vec![]);
        let card_id = CardId(state.next_object_id);
        let battle = create_object(
            &mut state,
            card_id,
            PlayerId(1),
            "Battle".to_string(),
            Zone::Battlefield,
        );
        let battle_object = state.objects.get_mut(&battle).unwrap();
        battle_object.card_types.core_types.push(CoreType::Battle);
        battle_object
            .chosen_attributes
            .push(engine::types::ability::ChosenAttribute::Player(PlayerId(1)));
        let permanent = engine::types::identifiers::ObjectIncarnationRef::from_object(
            state.objects.get(&battle).unwrap(),
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(engine::types::statics::StaticMode::MustAttackDefender {
                    defender: engine::types::statics::RequiredDefender::Permanent { permanent },
                })
                .affected(engine::types::ability::TargetFilter::SelfRef),
            );
        assert_mandatory_permanent_target(&mut state, attacker, AttackTarget::Battle(battle));
    }

    #[test]
    fn two_headed_giant_bypasses_comparison_and_accepts_teammate_block() {
        let mut state = GameState::new(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.turn_number = 2;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        let blocker = add_creature(&mut state, PlayerId(3), "Teammate wall", 0, 5, vec![]);
        state.players[2].life = 1;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        reset_expanded_comparison_counters();
        let legacy = choose_attackers_with_targets(&state, PlayerId(0));
        assert_eq!(expanded_comparison_counters().0, 0);
        assert_eq!(legacy, vec![(attacker, AttackTarget::Player(PlayerId(2)))]);
        let config = create_config(AiDifficulty::Hard, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng).unwrap();
        assert!(
            matches!(&action, engine::types::actions::GameAction::DeclareAttackers { attacks, .. } if attacks == &legacy)
        );
        engine::game::engine::apply_as_current(&mut state, action).unwrap();
        engine::game::combat::declare_blockers_for_player(
            &mut state,
            PlayerId(3),
            &[(blocker, attacker)],
            &mut Vec::new(),
        )
        .expect("CR 805.10d teammate block is legal");
        assert_eq!(
            state.combat.as_ref().unwrap().blocker_assignments[&attacker],
            vec![blocker]
        );
    }

    /// CR 805.10b + CR 508.1d: the AI teammate of a staged must-attack
    /// share finishes combat instead of stalling. P0 stages Juggernaut; the
    /// AI (P1) must be offered a stageable share — its Bears or empty —
    /// never Juggernaut again (a duplicate the engine refuses) and never
    /// nothing at all. Applying the AI's choice commits the combined
    /// declaration with Juggernaut attacking exactly once.
    #[test]
    fn ai_teammate_completes_a_staged_must_attack_share() {
        let mut state = GameState::new(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.turn_number = 2;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        let juggernaut = add_creature(&mut state, PlayerId(0), "Juggernaut", 5, 3, vec![]);
        state
            .objects
            .get_mut(&juggernaut)
            .unwrap()
            .static_definitions
            .push(
                engine::types::ability::StaticDefinition::new(
                    engine::types::statics::StaticMode::MustAttack,
                )
                .affected(engine::types::ability::TargetFilter::SelfRef),
            );
        let _bears = add_creature(&mut state, PlayerId(1), "Grizzly Bears", 2, 2, vec![]);
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        // P0 stages Juggernaut; the declaration stays open for the ally.
        let waiting = engine::game::engine::apply_as_current(
            &mut state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: vec![(juggernaut, AttackTarget::Player(PlayerId(2)))],
                bands: vec![],
            },
        )
        .expect("P0 stages Juggernaut")
        .waiting_for;
        assert!(
            matches!(
                waiting,
                engine::types::game_state::WaitingFor::DeclareAttackers { player, .. }
                    if player == PlayerId(1)
            ),
            "the ally must be prompted next, got {waiting:?}"
        );
        // The AI teammate must produce an action the engine accepts.
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&state, PlayerId(1), &config, &mut rng)
            .expect("the AI teammate must have a legal share");
        if let engine::types::actions::GameAction::DeclareAttackers { ref attacks, .. } = action {
            assert!(
                !attacks.iter().any(|(id, _)| *id == juggernaut),
                "the AI must not re-propose the staged Juggernaut: {attacks:?}"
            );
        } else {
            panic!("the AI must answer with a DeclareAttackers share, got {action:?}");
        }
        engine::game::engine::apply_as_current(&mut state, action)
            .expect("the AI share must stage and commit");
        let attackers: Vec<(ObjectId, AttackTarget)> = state
            .combat
            .as_ref()
            .expect("combat state present after the declaration")
            .attackers
            .iter()
            .map(|info| (info.object_id, info.attack_target))
            .collect();
        assert_eq!(
            attackers.iter().filter(|(id, _)| *id == juggernaut).count(),
            1,
            "Juggernaut attacks exactly once: {attackers:?}"
        );
        assert!(
            matches!(
                state.waiting_for,
                engine::types::game_state::WaitingFor::Priority { .. }
            ),
            "the merged declaration completes to priority, got {:?}",
            state.waiting_for
        );
    }

    /// CR 805.10b + CR 508.1c: the combat fast-path gates its emission
    /// through the staged gate instead of stalling. Printed Caverns of
    /// Despair caps the whole combat at two attackers, the teammate stages
    /// two Bears into the cap, and the AI holds only Juggernaut (must
    /// attack): declaring it would break the merged cap, so the AI falls
    /// back to the empty share. The empty share stages (no ApplyFailed
    /// stall); completion then fails the requirement and reopens the whole
    /// declaration so the teammate can rebuild with room for Juggernaut.
    #[test]
    fn ai_teammate_falls_back_to_empty_over_a_filled_cap() {
        let mut scenario = engine::game::scenario::GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        let bear_one = scenario
            .add_creature(PlayerId(0), "Grizzly Bears", 2, 2)
            .id();
        let bear_two = scenario
            .add_creature(PlayerId(0), "Grizzly Bears", 2, 2)
            .id();
        let juggernaut = scenario
            .add_creature_from_oracle(
                PlayerId(1),
                "Juggernaut",
                5,
                3,
                "This creature attacks each combat if able.\nThis creature can't be blocked by Walls.",
            )
            .id();
        scenario.add_enchantment_from_oracle(
            PlayerId(2),
            "Caverns of Despair",
            "No more than two creatures can attack each combat.\nNo more than two creatures can block each combat.",
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.turn_number = 2;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        // The teammate fills the cap; the declaration stays open for the AI.
        engine::game::engine::apply_as_current(
            state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: vec![
                    (bear_one, AttackTarget::Player(PlayerId(2))),
                    (bear_two, AttackTarget::Player(PlayerId(2))),
                ],
                bands: vec![],
            },
        )
        .expect("the teammate stages into the cap");
        // The AI's only creature would break the merged cap, so it falls
        // back to the empty share — which stages instead of stalling.
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(state, PlayerId(1), &config, &mut rng)
            .expect("the AI teammate must have a legal share");
        match &action {
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. } => {
                assert!(
                    attacks.is_empty(),
                    "the AI must fall back to the empty share, got {attacks:?}"
                );
            }
            other => panic!("the AI must answer with a DeclareAttackers share, got {other:?}"),
        }
        engine::game::engine::apply_as_current(state, action)
            .expect("the fallback share must stage, not stall");
        // Completion fails the must-attack requirement with other shares
        // staged, so the whole declaration reopens for a rebuild.
        assert!(
            matches!(
                state.waiting_for,
                engine::types::game_state::WaitingFor::DeclareAttackers { player, .. }
                    if player == PlayerId(0)
            ),
            "the failed completion must re-park on the first declarer, got {:?}",
            state.waiting_for
        );
        assert!(
            state.staged_attack_declarations.is_empty(),
            "the failed completion must clear every staged share"
        );
        // Rebuild with room: one Bear plus Juggernaut commits.
        engine::game::engine::apply_as_current(
            state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: vec![(bear_one, AttackTarget::Player(PlayerId(2)))],
                bands: vec![],
            },
        )
        .expect("the rebuilt share must stage");
        engine::game::engine::apply_as_current(
            state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: vec![(juggernaut, AttackTarget::Player(PlayerId(2)))],
                bands: vec![],
            },
        )
        .expect("Juggernaut must complete the rebuilt declaration");
        let attackers: Vec<(ObjectId, AttackTarget)> = state
            .combat
            .as_ref()
            .expect("combat state present after the declaration")
            .attackers
            .iter()
            .map(|info| (info.object_id, info.attack_target))
            .collect();
        assert_eq!(
            attackers.len(),
            2,
            "exactly the rebuilt pair attacks: {attackers:?}"
        );
    }

    /// CR 805.10b + CR 506.5: the AI completes a companion it holds alone.
    /// Two Mogg Flunkies ("can't attack or block alone") are staged across
    /// separate shares: the human stages one, and the AI must submit its
    /// own — judged against the merged declaration, where the pair is
    /// legal — instead of falling back to empty. Both attack exactly once.
    #[test]
    fn ai_teammate_completes_a_companion_it_holds_alone() {
        let mut scenario = engine::game::scenario::GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        let host_flunkies = scenario
            .add_creature_from_oracle(
                PlayerId(0),
                "Mogg Flunkies",
                3,
                3,
                "This creature can't attack or block alone.",
            )
            .id();
        let ally_flunkies = scenario
            .add_creature_from_oracle(
                PlayerId(1),
                "Mogg Flunkies",
                3,
                3,
                "This creature can't attack or block alone.",
            )
            .id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.turn_number = 2;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        // The human stages one Flunkies; the declaration stays open for the AI.
        engine::game::engine::apply_as_current(
            state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: vec![(host_flunkies, AttackTarget::Player(PlayerId(2)))],
                bands: vec![],
            },
        )
        .expect("the human stages one companion");
        // The AI must submit its own Flunkies — never an empty fallback —
        // and the pair must commit together.
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(state, PlayerId(1), &config, &mut rng)
            .expect("the AI teammate must have a legal share");
        match &action {
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. } => {
                assert!(
                    attacks.iter().any(|(id, _)| *id == ally_flunkies),
                    "the AI must submit its Flunkies, got {attacks:?}"
                );
            }
            other => panic!("the AI must answer with a DeclareAttackers share, got {other:?}"),
        }
        engine::game::engine::apply_as_current(state, action)
            .expect("the companion share must stage and commit");
        let attackers: Vec<(ObjectId, AttackTarget)> = state
            .combat
            .as_ref()
            .expect("combat state present after the declaration")
            .attackers
            .iter()
            .map(|info| (info.object_id, info.attack_target))
            .collect();
        assert_eq!(
            attackers
                .iter()
                .filter(|(id, _)| *id == host_flunkies || *id == ally_flunkies)
                .count(),
            2,
            "both companions attack exactly once: {attackers:?}"
        );
    }

    fn add_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        power: i32,
        toughness: i32,
        keywords: Vec<Keyword>,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(power));
        obj.set_toughness(Some(toughness));
        obj.keywords = keywords;
        obj.entered_battlefield_turn = Some(1);
        id
    }

    /// The race clock is the ceiling of the defender's life over the
    /// attacker's board power; at `i32::MAX` life or power it is computed
    /// without overflowing.
    #[test]
    fn race_clock_at_i32_max_life_is_ceiling_division() {
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Grizzly Bears", 2, 2, vec![]);
        state.players[1].life = i32::MAX;
        assert_eq!(race_clock(&state, PlayerId(0), PlayerId(1)), 1_073_741_824);

        // An Ouroboroid whose power has saturated at `i32::MAX` kills a
        // 20-life defender in one turn.
        let mut state = setup();
        add_creature(
            &mut state,
            PlayerId(0),
            "Ouroboroid",
            i32::MAX,
            i32::MAX,
            vec![],
        );
        state.players[1].life = 20;
        assert_eq!(race_clock(&state, PlayerId(0), PlayerId(1)), 1);

        // In-range controls.
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Hill Giant", 3, 3, vec![]);
        state.players[1].life = 20;
        assert_eq!(race_clock(&state, PlayerId(0), PlayerId(1)), 7);
        state.players[1].life = 1;
        assert_eq!(race_clock(&state, PlayerId(0), PlayerId(1)), 1);
    }

    /// `determine_attack_objective` reads both race clocks when neither the
    /// stabilize nor the preserve-advantage gate decides; the opponent's clock
    /// at `i32::MAX` life no longer overflows, and both outcomes stay reachable.
    #[test]
    fn attack_objective_reads_race_clock_against_i32_max_life() {
        let objective_at = |my_life: i32| {
            let mut state = setup();
            let attacker = add_creature(&mut state, PlayerId(0), "Hill Giant", 3, 3, vec![]);
            add_creature(&mut state, PlayerId(1), "Grizzly Bears", 2, 2, vec![]);
            state.players[0].life = my_life;
            state.players[1].life = i32::MAX;
            determine_attack_objective(
                &state,
                PlayerId(0),
                &[PlayerId(1)],
                &[attacker],
                &[],
                &AiProfile::default(),
            )
        };

        // Our clock 10 turns, theirs 715827883: race.
        assert_eq!(objective_at(20), CombatObjective::Race);
        // Our clock 2 turns, below theirs: stabilize.
        assert_eq!(objective_at(4), CombatObjective::Stabilize);
    }

    /// Item E (revert-failing perf): the must-attack partition computes the
    /// attackable-player set ONCE, so the number of `attackable_player_targets`
    /// sweeps does NOT scale with the goaded-creature count. Pre-fix each
    /// goaded creature's `creature_must_attack` recomputed it, so the sweep count
    /// grew with K.
    fn goaded_attacker_sweep_count(num_goaded: usize) -> u64 {
        let mut state = setup();
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        for _ in 0..num_goaded {
            let id = add_creature(&mut state, PlayerId(0), "Goaded", 2, 2, vec![]);
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .goaded_by
                .insert(PlayerId(1));
        }
        engine::game::perf_counters::reset();
        let _ = choose_attackers(&state, PlayerId(0));
        engine::game::perf_counters::snapshot().attackable_player_sweeps
    }

    #[test]
    fn attacker_choice_sweeps_attackable_players_independent_of_goaded_count() {
        let one = goaded_attacker_sweep_count(1);
        let many = goaded_attacker_sweep_count(4);
        assert!(
            one >= 1,
            "the must-attack partition must actually sweep (non-degenerate fixture)"
        );
        assert_eq!(
            one, many,
            "attackable-player sweeps must not scale with goaded count \
             (revert-failing: pre-fix grows as K)"
        );
    }

    // --- Issue #2514: crackback_damage blocker reuse (CR 509.1) ---

    #[test]
    fn crackback_blocker_not_consumed_by_unblockable_attacker() {
        // A ground wall that can't block a flyer must remain available to block a
        // ground attacker. The old shared cursor discarded the wall after it
        // failed to block the (higher-power) flyer, over-counting crackback.
        let mut state = setup();
        // AI (P0) has only a 0/5 ground wall.
        add_creature(&mut state, PlayerId(0), "Wall", 0, 5, vec![]);
        // Opponent (P1): a 5/5 flyer (sorted first by power) and a 4/4 ground.
        add_creature(
            &mut state,
            PlayerId(1),
            "Flyer",
            5,
            5,
            vec![Keyword::Flying],
        );
        add_creature(&mut state, PlayerId(1), "Ground", 4, 4, vec![]);

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], None);
        // The wall blocks the 4/4; only the 5/5 flyer is unblocked.
        assert_eq!(
            cb, 5,
            "wall must block the ground 4/4, leaving only the flyer's 5"
        );
    }

    #[test]
    fn crackback_uses_all_legal_pairings() {
        // Two ground walls + (flyer, two ground attackers): both walls block the
        // ground attackers; only the flyer is unblocked.
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Wall A", 0, 5, vec![]);
        add_creature(&mut state, PlayerId(0), "Wall B", 0, 4, vec![]);
        add_creature(
            &mut state,
            PlayerId(1),
            "Flyer",
            5,
            5,
            vec![Keyword::Flying],
        );
        add_creature(&mut state, PlayerId(1), "Ground A", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(1), "Ground B", 2, 2, vec![]);

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], None);
        assert_eq!(
            cb, 5,
            "both walls block the ground attackers; flyer unblocked"
        );
    }

    #[test]
    fn crackback_trample_counts_only_excess() {
        // A trampler blocked by a smaller creature contributes only the excess.
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Blocker", 2, 2, vec![]);
        add_creature(
            &mut state,
            PlayerId(1),
            "Trampler",
            5,
            5,
            vec![Keyword::Trample],
        );

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], None);
        // 5 power - 2 toughness blocker = 3 trample-through.
        assert_eq!(cb, 3, "only the trample excess (5-2) is counted");
    }

    #[test]
    fn crackback_projection_drives_block_legality() {
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Wall", 0, 5, vec![]);
        let attacker = add_creature(&mut state, PlayerId(1), "Projected Flyer", 4, 4, vec![]);

        let mut projected = state.clone();
        projected
            .objects
            .get_mut(&attacker)
            .unwrap()
            .keywords
            .push(Keyword::Flying);
        let projection = Projection {
            horizon_reached: ProjectionHorizon::OpponentAttackersDeclared,
            state: projected,
            snapshots: Vec::new(),
            confidence: crate::projection::Confidence::Exact,
            target_opponent: PlayerId(1),
        };

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], Some(&projection));
        assert_eq!(cb, 4, "projected flying must make the attacker unblocked");
    }

    /// CR 508.1f: at the `OpponentAttackersDeclared` horizon the opponent's
    /// declared attackers are tapped by the declaration. They still crack back;
    /// a tapped creature that did not attack does not.
    #[test]
    fn crackback_projection_counts_declared_attackers_despite_tapped() {
        let mut state = setup();
        let declared = add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);
        let idle = add_creature(&mut state, PlayerId(1), "Tapped Giant", 5, 5, vec![]);

        let mut projected = state.clone();
        for id in [declared, idle] {
            projected.objects.get_mut(&id).unwrap().tapped = true;
        }
        projected.combat = Some(CombatState {
            attackers: vec![AttackerInfo::new(
                declared,
                AttackTarget::Player(PlayerId(0)),
                PlayerId(0),
            )],
            ..Default::default()
        });
        let projection = Projection {
            horizon_reached: ProjectionHorizon::OpponentAttackersDeclared,
            state: projected,
            snapshots: Vec::new(),
            confidence: crate::projection::Confidence::Exact,
            target_opponent: PlayerId(1),
        };

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], Some(&projection));
        assert_eq!(
            cb, 5,
            "the declared attacker counts despite being tapped; the idle tapped one does not"
        );
    }

    /// CR 508.1b + CR 701.15b: a projected attacker announced at another player
    /// (e.g. goaded away from P0) deals P0 nothing, tapped or untapped (vigilance).
    #[test]
    fn crackback_projection_ignores_attackers_declared_at_another_player() {
        let mut state = setup_multiplayer(3);
        let at_p0 = add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);
        let at_p2 = add_creature(&mut state, PlayerId(1), "Goaded Giant", 5, 5, vec![]);
        let vigilant_at_p2 = add_creature(
            &mut state,
            PlayerId(1),
            "Vigilant Giant",
            4,
            4,
            vec![Keyword::Vigilance],
        );

        let mut projected = state.clone();
        for id in [at_p0, at_p2] {
            projected.objects.get_mut(&id).unwrap().tapped = true;
        }
        projected.combat = Some(CombatState {
            attackers: vec![
                AttackerInfo::new(at_p0, AttackTarget::Player(PlayerId(0)), PlayerId(0)),
                AttackerInfo::new(at_p2, AttackTarget::Player(PlayerId(2)), PlayerId(2)),
                AttackerInfo::new(
                    vigilant_at_p2,
                    AttackTarget::Player(PlayerId(2)),
                    PlayerId(2),
                ),
            ],
            ..Default::default()
        });
        let projection = Projection {
            horizon_reached: ProjectionHorizon::OpponentAttackersDeclared,
            state: projected,
            snapshots: Vec::new(),
            confidence: crate::projection::Confidence::Exact,
            target_opponent: PlayerId(1),
        };

        let cb = crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], Some(&projection));
        assert_eq!(cb, 5, "only the attacker declared at P0 cracks back at P0");
    }

    /// End to end: P1's tapped 5/5s untap and swing back for 10 into P0's 8 on
    /// the projected turn, so crackback pruning keeps one 3/3 home (10 >= 8 with
    /// all three in; 5 < 8 with one blocker). When the projected declared
    /// attackers were read as tapped, crackback came out 0 and all three
    /// attacked. Entered from P0's declare-attackers step, as production does;
    /// Measurement mode makes the projection step-capped rather than
    /// clock-bound, so this is deterministic.
    #[test]
    fn projected_crackback_keeps_a_blocker_home() {
        let mut state = setup();
        for player in [PlayerId(0), PlayerId(1)] {
            for _ in 0..5 {
                let card_id = CardId(state.next_object_id);
                create_object(
                    &mut state,
                    card_id,
                    player,
                    "Library card".to_string(),
                    Zone::Library,
                );
            }
        }
        state.players[0].life = 8;
        for _ in 0..3 {
            add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        }
        for _ in 0..2 {
            let giant = add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);
            state.objects.get_mut(&giant).unwrap().tapped = true;
        }
        state.priority_player = PlayerId(0);
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.combat = Some(engine::game::combat::CombatState::default());
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ));

        let attacks = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Enabled {
                execution_mode: ExecutionMode::Measurement { seed: 7 },
            },
            None,
            None,
            None,
        );
        assert_eq!(
            attacks.len(),
            2,
            "crackback must keep one blocker home against the 10-power swing-back, got {attacks:?}"
        );
    }

    /// Battlefield planeswalker for `owner` with the given starting loyalty.
    /// Used to drive the planeswalker-attack redirect through the real engine
    /// path: `get_valid_attack_targets` classifies it as an attackable PW.
    fn add_planeswalker(state: &mut GameState, owner: PlayerId, loyalty: u32) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Planeswalker".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        obj.set_loyalty(Some(loyalty));
        obj.entered_battlefield_turn = Some(1);
        id
    }

    /// Engine-derived legal attack targets — the same list the live
    /// `WaitingFor::DeclareAttackers` carries. Deriving from the engine (rather
    /// than hand-building) proves the engine offers the PW and the AI consumes
    /// it, not just that the AI routes to a target we injected.
    fn valid_targets(state: &GameState) -> Vec<AttackTarget> {
        engine::game::combat::get_valid_attack_targets(state)
    }

    /// Issue #484 (P0) — E2E: a goaded creature the value heuristic would skip
    /// MUST still be declared as an attacker, and the resulting declaration must
    /// be accepted by the engine. Drives the real AI → engine pipeline.
    #[test]
    fn goaded_creature_is_declared_and_engine_accepts() {
        let mut state = setup();
        // Goaded 1/5: the value heuristic scores it as a non-attacker into a
        // blocker, but goad (CR 701.15b) forces it to attack.
        let goaded = add_creature(&mut state, PlayerId(0), "Omo", 1, 5, vec![]);
        state
            .objects
            .get_mut(&goaded)
            .unwrap()
            .goaded_by
            .insert(PlayerId(1));
        // A vanilla creature for the heuristic to also (legitimately) decline.
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        // Opponent blocker so the 1/5 looks unprofitable to the heuristic.
        add_creature(&mut state, PlayerId(1), "Wall", 0, 6, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            attacks.iter().any(|(id, _)| *id == goaded),
            "goaded creature must be declared as an attacker (CR 701.15b)"
        );

        // The AI's declaration must be engine-legal.
        let result = engine::game::combat::declare_attackers(&mut state, &attacks, &mut vec![]);
        assert!(
            result.is_ok(),
            "engine must accept the AI's goad-compliant declaration: {result:?}"
        );
    }

    #[test]
    fn attacks_with_evasion_creatures() {
        let mut state = setup();
        let flyer = add_creature(&mut state, PlayerId(0), "Bird", 2, 2, vec![Keyword::Flying]);
        add_creature(&mut state, PlayerId(1), "Bear", 2, 2, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            attackers.contains(&flyer),
            "Flying creature should always attack"
        );
    }

    #[test]
    fn flyer_does_not_attack_into_larger_flying_blocker() {
        let mut state = setup();
        let flyer = add_creature(&mut state, PlayerId(0), "Bird", 2, 2, vec![Keyword::Flying]);
        add_creature(
            &mut state,
            PlayerId(1),
            "Serra Angel",
            4,
            4,
            vec![Keyword::Flying],
        );

        let attackers = choose_attackers(&state, PlayerId(0));

        assert!(
            !attackers.contains(&flyer),
            "Flying is evasion, not unblockable; AI should not suicide into a larger flyer"
        );
    }

    #[test]
    fn vigilance_does_not_attack_into_larger_blocker() {
        let mut state = setup();
        let vigilant = add_creature(
            &mut state,
            PlayerId(0),
            "Watchwolf",
            3,
            3,
            vec![Keyword::Vigilance],
        );
        add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));

        assert!(
            !attackers.contains(&vigilant),
            "Vigilance removes tap cost, but does not make a bad block profitable"
        );
    }

    #[test]
    fn attacks_when_no_blockers() {
        let mut state = setup();
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            attackers.contains(&bear),
            "Should attack with no blockers present"
        );
    }

    #[test]
    fn skips_unprofitable_attack() {
        let mut state = setup();
        // Small attacker vs big blocker, equal life totals
        let small = add_creature(&mut state, PlayerId(0), "Squirrel", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            !attackers.contains(&small),
            "Should skip 1/1 into 5/5 when life is equal"
        );
    }

    /// A 1/1 that would normally NOT attack into a 5/5 blocker is still chosen
    /// when it carries an unblockable static — the `is_unblockable` short-circuit
    /// fires before `defender_best_block`. This guards that the hoisted
    /// `BlockLegalitySlices` path leaves the unblockable-attacker decision
    /// byte-for-byte identical to the pre-hoist behavior. Reverted-fix
    /// discrimination: if the slices threading broke the unblockable detection or
    /// the block sweep, this attacker would be (wrongly) skipped like the plain
    /// 1/1 in `skips_unprofitable_attack`.
    #[test]
    fn unblockable_attacker_still_chosen_with_static_restriction() {
        use engine::types::ability::StaticDefinition;

        let mut state = setup();
        let small = add_creature(&mut state, PlayerId(0), "Squirrel", 1, 1, vec![]);
        state
            .objects
            .get_mut(&small)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeBlocked));
        add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            attackers.contains(&small),
            "an unblockable 1/1 must still attack into a 5/5 blocker"
        );
    }

    /// Regression (gamestate1): the AI must evaluate an attack against the
    /// defender's *best* block, not its cheapest creature. A 2/2 attacker faces a
    /// 1/1 chump (which it would profitably eat) and a 3/3 (which kills it for
    /// free). The old min-value-blocker model picked the 1/1, saw "free damage,"
    /// and attacked — but the defender blocks with the 3/3 and the 2/2 dies for
    /// nothing. The live bug was the first-strike variant (1/1 land into a 2/1
    /// first-striker); a larger body is the same "kills and survives" class and
    /// makes a value-independent, deterministic test.
    #[test]
    fn does_not_attack_when_a_better_blocker_kills_for_free() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        // Cheapest blocker: a 1/1 the attacker would profitably trade up against.
        add_creature(&mut state, PlayerId(1), "Squirrel", 1, 1, vec![]);
        // Best blocker: a 3/3 that kills the 2/2 and survives — a free kill.
        add_creature(&mut state, PlayerId(1), "Centaur", 3, 3, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            !attackers.contains(&attacker),
            "AI must not attack a 2/2 when the defender holds a 3/3 that eats it \
             for free, even though a 1/1 chump is also available"
        );
    }

    /// Companion to the regression above: when the defender's *best* block is
    /// still a losing chump (a 1/1 in front of a 4/4), the attack is correctly
    /// declared — the rational-defender model must not become so pessimistic that
    /// it refuses profitable swings.
    #[test]
    fn attacks_when_best_block_is_only_a_chump() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Rhino", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Squirrel", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Goblin", 1, 1, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));
        assert!(
            attackers.contains(&attacker),
            "AI should attack a 4/4 when every available block is a chump it survives"
        );
    }

    #[test]
    fn lethal_objective_does_not_ignore_available_blockers() {
        let mut state = setup();
        state.players[1].life = 3;
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(1), "Wall", 0, 4, vec![]);

        let attackers = choose_attackers(&state, PlayerId(0));

        assert!(
            !attackers.contains(&attacker),
            "Should not alpha-strike into a blocker just because raw power equals life"
        );
    }

    #[test]
    fn deathtouch_blocker_assigned_to_biggest_threat() {
        let mut state = setup();
        let big = add_creature(
            &mut state,
            PlayerId(0),
            "Dragon",
            6,
            6,
            vec![Keyword::Flying],
        );
        let small = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let dt = add_creature(
            &mut state,
            PlayerId(1),
            "Snake",
            1,
            1,
            vec![Keyword::Deathtouch, Keyword::Flying],
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[big, small]);

        // Deathtouch blocker should be assigned to the dragon (highest value)
        let blocked_target = blockers.iter().find(|&&(b, _)| b == dt).map(|&(_, a)| a);
        assert_eq!(
            blocked_target,
            Some(big),
            "Deathtouch should block highest-value attacker"
        );
    }

    #[test]
    fn valuable_blocker_does_not_trade_down_into_small_deathtouch_attacker() {
        let mut state = setup();
        state.players[1].life = 20;
        let snake = add_creature(
            &mut state,
            PlayerId(0),
            "Snake Token",
            1,
            1,
            vec![Keyword::Deathtouch],
        );
        let sam = add_creature(
            &mut state,
            PlayerId(1),
            "Sam, Loyal Attendant",
            3,
            3,
            vec![],
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[snake]);

        assert!(
            !blockers
                .iter()
                .any(|&(blocker, attacker)| blocker == sam && attacker == snake),
            "AI should not trade a valuable blocker down into a 1/1 deathtouch attacker at 20 life"
        );
    }

    #[test]
    fn blocker_prefers_surviving_block() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let _small = add_creature(&mut state, PlayerId(1), "Squirrel", 1, 1, vec![]);
        let wall = add_creature(&mut state, PlayerId(1), "Wall", 0, 4, vec![]);

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        // Wall should block (survives), squirrel should not (dies for nothing)
        let blocker_ids: Vec<_> = blockers.iter().map(|&(b, _)| b).collect();
        assert!(
            blocker_ids.contains(&wall),
            "Wall should block since it survives"
        );
    }

    #[test]
    fn low_life_prefers_stabilizing_chump_block() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Giant", 5, 5, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 4;

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        assert!(
            blockers.contains(&(chump, attacker)),
            "Low-life defender should chump to stabilize"
        );
    }

    #[test]
    fn stable_life_avoids_pointless_chump_block() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Giant", 5, 5, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        assert!(
            !blockers.contains(&(chump, attacker)),
            "Healthy defender should keep the chump blocker"
        );
    }

    /// Thread 1541556099650691193 — maintainer: "100% should have traded".
    /// `sorted_attackers` puts the 2/5 (value 8.0) ahead of the 3/2 (value 6.5),
    /// so the lone 4/2 used to be spent chumping the wall it cannot kill instead
    /// of trading with the brute it does kill.
    #[test]
    fn race_objective_trades_instead_of_chumping_the_bigger_body() {
        let mut state = setup();
        let wall = add_creature(&mut state, PlayerId(0), "Wall", 2, 5, vec![]);
        let brute = add_creature(&mut state, PlayerId(0), "Brute", 3, 2, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Brawler", 4, 2, vec![]);
        state.players[1].life = 14;

        assert_eq!(
            determine_block_objective(&state, PlayerId(1), &[wall, brute], &AiProfile::default()),
            CombatObjective::Race,
            "life 14 vs incoming 5 over own board power 4 must land in the Race band"
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[wall, brute]);

        assert!(
            blockers.contains(&(blocker, brute)),
            "the 4/2 should trade with the 3/2 it kills, got {blockers:?}"
        );
        assert!(
            !blockers.contains(&(blocker, wall)),
            "the 4/2 must not be spent chumping the 2/5, got {blockers:?}"
        );
    }

    /// The reservation only withholds a blocker that actually has a trade. With
    /// nothing on the board it can kill, the Race chump behaviour is unchanged.
    #[test]
    fn chump_still_taken_when_no_trade_exists() {
        let mut state = setup();
        let wall = add_creature(&mut state, PlayerId(0), "Wall", 2, 5, vec![]);
        let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 6, 6, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Brawler", 4, 2, vec![]);
        state.players[1].life = 22;

        assert_eq!(
            determine_block_objective(&state, PlayerId(1), &[wall, ogre], &AiProfile::default()),
            CombatObjective::Race,
            "life 22 vs incoming 8 over own board power 4 must land in the Race band"
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[wall, ogre]);

        assert!(
            blockers.contains(&(blocker, ogre)),
            "with no trade available the 4/2 should still chump the 6/6, got {blockers:?}"
        );
    }

    /// Same board as the Race case, in the Stabilize band: the stabilize chump
    /// predicate must not consume the blocker either.
    #[test]
    fn stabilize_band_also_prefers_the_trade() {
        let mut state = setup();
        let wall = add_creature(&mut state, PlayerId(0), "Wall", 2, 5, vec![]);
        let brute = add_creature(&mut state, PlayerId(0), "Brute", 3, 2, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Brawler", 4, 2, vec![]);
        state.players[1].life = 6;

        assert_eq!(
            determine_block_objective(&state, PlayerId(1), &[wall, brute], &AiProfile::default()),
            CombatObjective::Stabilize,
            "life 6 vs incoming 5 must land in the Stabilize band"
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[wall, brute]);

        assert!(
            blockers.contains(&(blocker, brute)),
            "the 4/2 should trade with the 3/2 it kills, got {blockers:?}"
        );
        assert!(
            !blockers.contains(&(blocker, wall)),
            "the 4/2 must not be spent chumping the 2/5, got {blockers:?}"
        );
    }

    /// CR 704.5a survival guard: when the attack is already lethal in aggregate,
    /// the chump is what keeps the player alive and outranks the reserved trade.
    #[test]
    fn lethal_board_still_chumps_the_bigger_attacker() {
        let mut state = setup();
        let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 4, 5, vec![]);
        let brute = add_creature(&mut state, PlayerId(0), "Brute", 3, 2, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Brawler", 4, 2, vec![]);
        state.players[1].life = 4;

        assert_eq!(
            determine_block_objective(&state, PlayerId(1), &[ogre, brute], &AiProfile::default()),
            CombatObjective::Stabilize,
            "incoming 7 at life 4 is unconditional Stabilize"
        );

        let blockers = choose_blockers(&state, PlayerId(1), &[ogre, brute]);

        assert!(
            blockers.contains(&(blocker, ogre)),
            "facing lethal, the 4/2 must chump the 4/5 rather than hold its trade, got {blockers:?}"
        );
    }

    #[test]
    fn can_attack_respects_summoning_sickness() {
        let mut state = setup();
        let id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        state.objects.get_mut(&id).unwrap().entered_battlefield_turn = Some(2); // this turn
        assert!(!can_attack(&state, id));
    }

    #[test]
    fn can_attack_haste_ignores_sickness() {
        let mut state = setup();
        let id = add_creature(&mut state, PlayerId(0), "Hasty", 3, 1, vec![Keyword::Haste]);
        state.objects.get_mut(&id).unwrap().entered_battlefield_turn = Some(2); // this turn
        assert!(can_attack(&state, id));
    }

    #[test]
    fn defender_cannot_attack() {
        let mut state = setup();
        let id = add_creature(
            &mut state,
            PlayerId(0),
            "Wall",
            0,
            5,
            vec![Keyword::Defender],
        );
        assert!(!can_attack(&state, id));
    }

    // --- Multiplayer attack target tests ---

    #[test]
    fn three_player_attacks_highest_threat() {
        let mut state = setup_multiplayer(3);
        // Player 1 has strong board (high threat) but creatures are tapped (can't block)
        let d = add_creature(&mut state, PlayerId(1), "Dragon", 5, 5, vec![]);
        state.objects.get_mut(&d).unwrap().tapped = true;
        let a = add_creature(&mut state, PlayerId(1), "Angel", 4, 4, vec![]);
        state.objects.get_mut(&a).unwrap().tapped = true;
        // Player 0 has an attacker
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(!attacks.is_empty(), "Should have attackers");

        // All attacks should target player 1 (highest threat)
        for (_, target) in &attacks {
            assert_eq!(
                *target,
                AttackTarget::Player(PlayerId(1)),
                "Should attack highest-threat opponent"
            );
        }
    }

    #[test]
    fn three_player_splits_to_finish_weak_opponent() {
        let mut state = setup_multiplayer(3);
        // Player 1 has strong board, player 2 is nearly dead
        add_creature(&mut state, PlayerId(1), "Dragon", 5, 5, vec![]);
        state.players[2].life = 3; // Near death

        // Player 0 has multiple attackers with enough total power
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        add_creature(&mut state, PlayerId(0), "Bear2", 2, 2, vec![]);
        add_creature(&mut state, PlayerId(0), "Bear3", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(attacks.len() >= 2, "Should have multiple attackers");

        // Should have some attacks targeting player 2 (weak opponent to finish off)
        let attacks_on_p2 = attacks
            .iter()
            .filter(|(_, t)| *t == AttackTarget::Player(PlayerId(2)))
            .count();
        assert!(
            attacks_on_p2 > 0,
            "Should allocate attackers to finish off weak opponent"
        );
    }

    #[test]
    fn free_for_all_avoids_low_life_defender_with_profitable_block() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Protected", 5, 5, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert_eq!(attacks.len(), 1, "reach guard: the attacker should attack");
        assert_eq!(
            attacks[0].1,
            AttackTarget::Player(PlayerId(2)),
            "the low-life player is protected by a profitable blocker; keep the proposal coherent"
        );
    }

    #[test]
    fn free_for_all_comparator_uses_defender_specific_blockers_for_combat_keywords() {
        let cases = [
            ("normal", vec![], vec![]),
            ("flying_reach", vec![Keyword::Flying], vec![Keyword::Reach]),
            ("first_strike", vec![], vec![Keyword::FirstStrike]),
            ("trample", vec![Keyword::Trample], vec![]),
            ("double_strike", vec![Keyword::DoubleStrike], vec![]),
        ];
        for (name, attacker_keywords, blocker_keywords) in cases {
            let mut state = setup_multiplayer(3);
            state.players[1].life = 3;
            let attacker =
                add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, attacker_keywords);
            add_creature(
                &mut state,
                PlayerId(1),
                "DefenderBlocker",
                5,
                5,
                blocker_keywords,
            );
            reset_expanded_comparison_counters();

            let attacks = choose_attackers_with_targets(&state, PlayerId(0));

            assert_eq!(
                expanded_comparison_counters().0,
                1,
                "{name} reaches comparator"
            );
            assert_eq!(
                attacks,
                vec![(attacker, AttackTarget::Player(PlayerId(2)))],
                "{name}: the protected low-life defender must not win the attacker comparison"
            );
        }
    }

    #[test]
    fn free_for_all_comparator_refreshes_the_defender_when_a_blocker_changes_controller() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        state.players[2].life = 3;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Blocker", 5, 5, vec![]);

        assert_eq!(
            choose_attackers_with_targets(&state, PlayerId(0)),
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "the controller's blocker protects its own defender"
        );
        state.objects.get_mut(&blocker).unwrap().controller = PlayerId(2);
        assert_eq!(
            choose_attackers_with_targets(&state, PlayerId(0)),
            vec![(attacker, AttackTarget::Player(PlayerId(1)))],
            "a refreshed controller moves the blocker to that defender's comparison proposal"
        );
    }

    #[test]
    fn free_for_all_comparator_declines_unprofitable_voluntary_attack_and_bypasses_single_opponent()
    {
        let mut state = setup_multiplayer(3);
        add_creature(&mut state, PlayerId(0), "Attacker", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Wall", 8, 8, vec![]);
        add_creature(&mut state, PlayerId(2), "Wall", 8, 8, vec![]);
        reset_expanded_comparison_counters();
        assert!(
            choose_attackers_with_targets(&state, PlayerId(0)).is_empty(),
            "zero-value voluntary attacks stay declined after comparison fallback"
        );
        assert_eq!(expanded_comparison_counters().0, 1);

        state.players[2].is_eliminated = true;
        reset_expanded_comparison_counters();
        let _ = choose_attackers_with_targets(&state, PlayerId(0));
        assert_eq!(
            expanded_comparison_counters().0,
            0,
            "the two-player path remains outside the free-for-all comparator"
        );
        assert!(
            choose_attackers_with_targets(&setup_multiplayer(3), PlayerId(0)).is_empty(),
            "no creature candidates produces an empty declaration"
        );
    }

    #[test]
    fn free_for_all_comparator_returns_no_attack_without_living_opponents() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        state.players[1].is_eliminated = true;
        state.players[2].is_eliminated = true;
        reset_expanded_comparison_counters();

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert!(
            attacks.is_empty(),
            "no living opponent leaves no legal defender"
        );
        assert_eq!(
            expanded_comparison_counters().0,
            0,
            "the free-for-all comparator only starts with at least two living opponents"
        );
        assert!(state.battlefield.contains(&attacker));
    }

    #[test]
    fn free_for_all_comparison_respects_per_attacker_player_targets() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        // This is deliberately the more threatening player, but the engine-issued
        // per-attacker support only permits the other opponent.
        add_creature(&mut state, PlayerId(1), "Threat", 6, 6, vec![]);
        let mut targets_by_attacker = HashMap::new();
        targets_by_attacker.insert(attacker, vec![AttackTarget::Player(PlayerId(2))]);

        let attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: Some(&[attacker]),
                valid_attack_targets: Some(&[
                    AttackTarget::Player(PlayerId(1)),
                    AttackTarget::Player(PlayerId(2)),
                ]),
                valid_attack_targets_by_attacker: Some(&targets_by_attacker),
                comparison_deadline: Some(Deadline::none()),
                search_deadline: Deadline::none(),
            },
        );

        assert_eq!(attacks, vec![(attacker, AttackTarget::Player(PlayerId(2)))]);
    }

    #[test]
    fn multi_block_floor_does_not_credit_a_single_block_exchange() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Menace",
            3,
            1,
            vec![Keyword::Menace],
        );
        let blocker = add_creature(&mut state, PlayerId(1), "Blocker", 2, 3, vec![]);
        let slices = BlockLegalitySlices::collect(&state);
        let eligible = vec![blocker];
        let single = defender_best_block_from_eligible(
            &state,
            &mut CombatDamageForecast::new(&state),
            attacker,
            evaluate_creature(&state, attacker),
            &eligible,
            |id| evaluate_creature(&state, id),
        )
        .expect("the exchange is determinate")
        .expect("the lone blocker has a one-block outcome");
        assert!(
            single.kills_blocker,
            "the one-block model would produce positive credit"
        );
        assert_eq!(
            engine::game::combat::min_blockers_required_from_precomputed(
                &state,
                attacker,
                &slices.block_restriction,
            ),
            2,
        );

        reset_expanded_comparison_counters();
        let _ = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&state, PlayerId(0)),
                all_opponents: &players::opponents(&state, PlayerId(0)),
                candidates: &[attacker],
                mandatory: &[attacker],
                slices: &slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &state,
                    PlayerId(0),
                    &players::opponents(&state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        );
        let accounting = expanded_proposal_accounting();
        let p1 = accounting
            .iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("the targeted defender has a complete proposal");
        assert_eq!(
            p1.opposing_losses, 0.0,
            "a single-block model cannot credit a menace exchange"
        );
    }

    #[test]
    fn public_comparator_uses_the_minimum_blocker_floor_before_counting_damage() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        state.players[2].life = 20;
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Menace attacker",
            3,
            3,
            vec![Keyword::Menace],
        );
        let first = add_creature(&mut state, PlayerId(1), "First blocker", 2, 3, vec![]);
        let second = add_creature(&mut state, PlayerId(1), "Second blocker", 2, 3, vec![]);

        reset_expanded_comparison_counters();
        let sufficient = choose_attackers_with_targets(&state, PlayerId(0));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "the public path reaches comparison"
        );
        assert_eq!(
            sufficient,
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "two legal blockers satisfy menace and prevent the low-life finish"
        );
        assert!(
            !expanded_proposal_accounting()
                .iter()
                .find(|proposal| proposal.defender == PlayerId(1))
                .expect("the public comparison records P1")
                .finishes,
            "the sufficient floor supplies blockers to the engine damage estimate"
        );

        state.objects.get_mut(&second).unwrap().tapped = true;
        reset_expanded_comparison_counters();
        let insufficient = choose_attackers_with_targets(&state, PlayerId(0));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "the changed floor remains public"
        );
        assert_eq!(
            insufficient,
            vec![(attacker, AttackTarget::Player(PlayerId(1)))],
            "one blocker cannot satisfy menace, so the finish proposal is selected"
        );
        assert!(
            expanded_proposal_accounting()
                .iter()
                .find(|proposal| proposal.defender == PlayerId(1))
                .expect("the public comparison records P1")
                .finishes,
            "one blocker cannot satisfy menace, so the comparison's engine damage estimate is unblocked"
        );
        assert!(state.battlefield.contains(&first));
    }

    #[test]
    fn voluntary_menace_uses_no_block_treatment_before_race_selection() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        state.players[2].life = 20;
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Voluntary menace",
            3,
            3,
            vec![Keyword::Menace],
        );
        let blocker = add_creature(&mut state, PlayerId(1), "Lone 5/5", 5, 5, vec![]);
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let slices = BlockLegalitySlices::collect(&state);
        let WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            ..
        } = &state.waiting_for
        else {
            panic!("fixture must reach DeclareAttackers")
        };
        assert_eq!(valid_attacker_ids, &vec![attacker]);
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(1))));
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(2))));
        let attackable = engine::game::combat::attackable_defender_targets(&state);
        assert!(
            !engine::game::combat::creature_must_attack_with_attackable_targets(
                &state,
                attacker,
                &attackable,
            ),
            "the hostile attacker must remain voluntary"
        );
        let eligible: Vec<_> = [blocker]
            .into_iter()
            .filter(|&id| slices.can_block_pair(&state, id, attacker))
            .collect();
        assert_eq!(eligible, vec![blocker]);
        let lone_block = defender_best_block_from_eligible(
            &state,
            &mut CombatDamageForecast::new(&state),
            attacker,
            evaluate_creature(&state, attacker),
            &eligible,
            |id| evaluate_creature(&state, id),
        )
        .expect("the exchange is determinate")
        .expect("the hostile hypothetical block exists");
        assert_eq!(
            engine::game::combat::min_blockers_required_from_precomputed(
                &state,
                attacker,
                &slices.block_restriction,
            ),
            2,
            "menace requires two blockers"
        );
        assert!(!lone_block.attacker_survives && lone_block.blocker_value > 0.0);
        assert!(
            !should_attack_given_objective(
                CombatObjective::Race,
                lone_block.kills_blocker && lone_block.attacker_survives,
                lone_block.kills_blocker
                    && evaluate_creature(&state, attacker) <= lone_block.blocker_value,
                false,
                3,
                lone_block.attacker_survives,
                false,
            ),
            "the illegal one-block hypothetical would reject Race"
        );

        reset_expanded_comparison_counters();
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng)
            .expect("engine-issued DeclareAttackers decision");
        let p1 = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("P1 proposal completed");
        assert_eq!(p1.attackers, vec![attacker]);
        assert_eq!(p1.blocked_damage, 3);
        assert_eq!(p1.own_losses, 0.0);
        assert_eq!(p1.opposing_losses, 0.0);
        assert!(p1.finishes);
        let p2 = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(2))
            .expect("P2 proposal completed");
        assert_eq!(p2.attackers, vec![attacker]);
        assert_eq!(p2.blocked_damage, 3);
        assert!(!p2.finishes);
        assert!(p2.utility > 0.0);
        let mut engine_state = state.clone();
        assert!(matches!(
            &action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, AttackTarget::Player(PlayerId(1)))]
        ));
        engine::game::engine::apply_as_current(&mut engine_state, action)
            .expect("the real three-player declaration is engine legal");

        let second = add_creature(&mut state, PlayerId(1), "Second 5/5", 5, 5, vec![]);
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let refreshed_slices = BlockLegalitySlices::collect(&state);
        let WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            ..
        } = &state.waiting_for
        else {
            panic!("refreshed fixture must reach DeclareAttackers")
        };
        assert_eq!(valid_attacker_ids, &vec![attacker]);
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(1))));
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(2))));
        let refreshed_attackable = engine::game::combat::attackable_defender_targets(&state);
        assert!(
            !engine::game::combat::creature_must_attack_with_attackable_targets(
                &state,
                attacker,
                &refreshed_attackable,
            ),
            "the sufficient-floor sibling remains voluntary"
        );
        let refreshed_eligible: Vec<_> = [blocker, second]
            .into_iter()
            .filter(|&id| refreshed_slices.can_block_pair(&state, id, attacker))
            .collect();
        assert_eq!(refreshed_eligible, vec![blocker, second]);
        assert_eq!(
            engine::game::combat::min_blockers_required_from_precomputed(
                &state,
                attacker,
                &refreshed_slices.block_restriction,
            ),
            2,
        );
        reset_expanded_comparison_counters();
        let mut refreshed_rng = SmallRng::seed_from_u64(42);
        let refreshed_action =
            crate::search::choose_action(&state, PlayerId(0), &config, &mut refreshed_rng)
                .expect("refreshed engine-issued DeclareAttackers decision");
        let refreshed_accounting = expanded_proposal_accounting();
        let p1 = refreshed_accounting
            .iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("blocked P1 proposal completed");
        assert_eq!(p1.attackers, Vec::<ObjectId>::new());
        assert_eq!(p1.blocked_damage, 0);
        assert!(!p1.finishes);
        let p2 = refreshed_accounting
            .iter()
            .find(|proposal| proposal.defender == PlayerId(2))
            .expect("open P2 proposal completed");
        assert_eq!(p2.attackers, vec![attacker]);
        assert_eq!(p2.blocked_damage, 3);
        assert!(!p2.finishes);
        assert!(p2.utility > 0.0);
        assert!(matches!(
            &refreshed_action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, AttackTarget::Player(PlayerId(2)))]
        ));
        let mut refreshed_engine_state = state.clone();
        engine::game::engine::apply_as_current(&mut refreshed_engine_state, refreshed_action)
            .expect(
                "a sufficient two-block floor keeps the open P2 proposal as the positive choice",
            );
    }

    #[test]
    fn completed_decline_is_distinct_from_fallback_and_records_empty_proposals() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Wall", 8, 8, vec![]);
        add_creature(&mut state, PlayerId(2), "Wall", 8, 8, vec![]);
        let opponents = players::opponents(&state, PlayerId(0));
        let slices = BlockLegalitySlices::collect(&state);
        let groups = group_untapped_creature_blockers(&state, PlayerId(0), &opponents);
        reset_expanded_comparison_counters();
        let choice = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &opponents,
                all_opponents: &opponents,
                candidates: &[attacker],
                mandatory: &[],
                slices: &slices,
                blockers_by_controller: &groups,
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        )
        .expect("the comparator reaches a completed decline");
        assert!(matches!(choice.attackers, Some(ref ids) if ids.is_empty()));
        let accounting = expanded_proposal_accounting();
        assert_eq!(
            accounting.len(),
            2,
            "both defender proposals completed before declining"
        );
        assert!(accounting
            .iter()
            .all(|proposal| proposal.attackers.is_empty()));
        assert_eq!(
            expanded_comparison_receipt(),
            ExpandedComparisonReceipt {
                entries: 1,
                attacker_evaluations: 2,
                pairs: 2,
                completed_proposals: 2,
                grouping_passes: 0,
                cached_value_evaluations: 3,
            }
        );
    }

    #[test]
    fn mandatory_union_and_crackback_pruning_preserve_their_distinct_authorities() {
        let mut mandatory_state = setup_multiplayer(3);
        let voluntary = add_creature(&mut mandatory_state, PlayerId(0), "Voluntary", 1, 1, vec![]);
        let mandatory = add_creature(&mut mandatory_state, PlayerId(0), "Mandatory", 3, 3, vec![]);
        add_creature(&mut mandatory_state, PlayerId(1), "P1 wall", 8, 8, vec![]);
        add_creature(&mut mandatory_state, PlayerId(2), "P2 wall", 8, 8, vec![]);
        let battle_card_id = CardId(mandatory_state.next_object_id);
        let battle = create_object(
            &mut mandatory_state,
            battle_card_id,
            PlayerId(1),
            "Battle".to_string(),
            Zone::Battlefield,
        );
        let battle_object = mandatory_state
            .objects
            .get_mut(&battle)
            .expect("battle exists");
        battle_object.card_types.core_types.push(CoreType::Battle);
        battle_object
            .chosen_attributes
            .push(engine::types::ability::ChosenAttribute::Player(PlayerId(1)));
        let permanent = engine::types::identifiers::ObjectIncarnationRef::from_object(
            mandatory_state.objects.get(&battle).expect("battle exists"),
        );
        mandatory_state
            .objects
            .get_mut(&mandatory)
            .expect("mandatory creature exists")
            .static_definitions
            .push(
                StaticDefinition::new(engine::types::statics::StaticMode::MustAttackDefender {
                    defender: engine::types::statics::RequiredDefender::Permanent { permanent },
                })
                .affected(engine::types::ability::TargetFilter::SelfRef),
            );
        mandatory_state.phase = engine::types::phase::Phase::DeclareAttackers;
        mandatory_state.waiting_for = engine::game::combat::build_declare_attackers_waiting_for(
            &mandatory_state,
            mandatory_state.active_player,
        );
        reset_expanded_comparison_counters();
        let config = create_config(AiDifficulty::Hard, Platform::Native);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&mandatory_state, PlayerId(0), &config, &mut rng)
            .expect("engine-issued declaration has an action");
        let accounting = expanded_proposal_accounting();
        assert!(
            accounting
                .iter()
                .all(|proposal| !proposal.attackers.contains(&mandatory)),
            "the nonplayer-required ID is absent from every pre-mandatory voluntary proposal"
        );
        assert!(
            accounting
                .iter()
                .all(|proposal| !proposal.attackers.contains(&voluntary)),
            "the walls make the scored voluntary set empty"
        );
        assert!(matches!(
            action,
            engine::types::actions::GameAction::DeclareAttackers { ref attacks, .. }
                if attacks.contains(&(mandatory, AttackTarget::Battle(battle)))
        ));
        engine::game::engine::apply_as_current(&mut mandatory_state, action)
            .expect("engine completion retains the mandatory nonplayer target");

        let mut crackback_state = setup_multiplayer(3);
        crackback_state.players[0].life = 3;
        let scored = add_creature(&mut crackback_state, PlayerId(0), "Scored", 4, 4, vec![]);
        add_creature(&mut crackback_state, PlayerId(2), "Crackback", 5, 5, vec![]);
        reset_expanded_comparison_counters();
        let attacks = choose_attackers_with_targets(&crackback_state, PlayerId(0));
        assert!(
            expanded_proposal_accounting()
                .iter()
                .any(|proposal| proposal.defender == PlayerId(1)
                    && proposal.attackers.contains(&scored)),
            "P1 receives a positive completed scorer-owned proposal before crackback"
        );
        assert!(
            attacks.iter().all(|(id, _)| *id != scored),
            "positive crackback prunes the scored nonmandatory attacker without rescoring"
        );
    }

    #[test]
    fn proposal_deduplication_flips_the_competing_public_defender() {
        let mut state = setup_multiplayer(3);
        let attackers: Vec<_> = (0..5)
            .map(|_| add_creature(&mut state, PlayerId(0), "Attacker", 5, 5, vec![]))
            .collect();
        let blocker = add_creature(&mut state, PlayerId(1), "Blocker", 2, 2, vec![]);
        for _ in 0..3 {
            let threat = add_creature(&mut state, PlayerId(1), "Tapped threat", 10, 10, vec![]);
            state.objects.get_mut(&threat).unwrap().tapped = true;
        }
        state.players[1].life = 30;
        state.players[2].life = 30;
        let slices = BlockLegalitySlices::collect(&state);
        reset_expanded_comparison_counters();

        let choice = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&state, PlayerId(0)),
                all_opponents: &players::opponents(&state, PlayerId(0)),
                candidates: &attackers,
                mandatory: &[],
                slices: &slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &state,
                    PlayerId(0),
                    &players::opponents(&state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        )
        .expect("the competing defender proposals complete");

        let accounting = expanded_proposal_accounting();
        let p1 = accounting
            .iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("the blocked defender has a complete proposal");
        let p2 = accounting
            .iter()
            .find(|proposal| proposal.defender == PlayerId(2))
            .expect("the open defender has a complete proposal");
        assert_eq!(p1.own_losses, 0.0);
        assert_eq!(
            p1.opposing_losses,
            evaluate_creature(&state, blocker) / 5.0,
            "five hypothetical blocks by one ObjectId may earn its value only once"
        );
        assert!(
            p1.pre_finish_utility <= p1.open_pressure,
            "optional block credit is bounded by the defender declining every block"
        );
        let fictional_repeated_credit =
            (p1.opposing_losses * attackers.len() as f64).min(p1.open_pressure);
        assert!(
            p1.pre_finish_utility < p2.utility && p2.utility < fictional_repeated_credit,
            "the open defender is between the deduplicated and fictional repeated-credit proposals"
        );
        assert_eq!(choice.defender, PlayerId(2));
        assert_eq!(choice.attackers.as_deref(), Some(attackers.as_slice()));

        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        reset_expanded_comparison_counters();
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng)
            .expect("engine-issued public attacker selection");
        assert!(matches!(
            &action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks.len() == attackers.len()
                    && attacks.iter().all(|(id, target)| attackers.contains(id)
                        && *target == AttackTarget::Player(PlayerId(2)))
        ));
        engine::game::engine::apply_as_current(&mut state, action)
            .expect("the deduplicated public selection is engine legal");
    }

    #[test]
    fn optional_block_credit_is_capped_by_the_all_no_block_alternative() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 10, 10, vec![]);
        add_creature(&mut state, PlayerId(1), "Chump", 4, 4, vec![]);
        state.players[1].life = 30;
        let slices = BlockLegalitySlices::collect(&state);
        reset_expanded_comparison_counters();

        let _ = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&state, PlayerId(0)),
                all_opponents: &players::opponents(&state, PlayerId(0)),
                candidates: &[attacker],
                mandatory: &[],
                slices: &slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &state,
                    PlayerId(0),
                    &players::opponents(&state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        );

        let p1 = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("the chump defender has a complete proposal");
        assert!(
            p1.opposing_losses > p1.open_pressure,
            "reach guard: without the cap, optional chump credit would exceed the no-block line"
        );
        assert_eq!(p1.pre_finish_utility, p1.open_pressure);
    }

    #[test]
    fn comparator_records_the_normalized_positive_vanilla_trade() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 3, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Blocker", 2, 3, vec![]);
        let slices = BlockLegalitySlices::collect(&state);
        reset_expanded_comparison_counters();

        let _ = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&state, PlayerId(0)),
                all_opponents: &players::opponents(&state, PlayerId(0)),
                candidates: &[attacker],
                mandatory: &[],
                slices: &slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &state,
                    PlayerId(0),
                    &players::opponents(&state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        );
        let proposal = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("the blocked trade reaches a complete defender proposal");
        assert!((proposal.opposing_losses - 1.2).abs() < 1e-9);
        assert!((proposal.own_losses - 1.1).abs() < 1e-9);
        assert!(
            (proposal.opposing_losses - proposal.own_losses - 0.1).abs() < 1e-9,
            "the 3/1 into 2/3 exchange is positive in the one normalized unit"
        );
    }

    #[test]
    fn public_comparator_vanilla_trade_matches_engine_combat_resolution() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 3, 1, vec![]);
        let blocker = add_creature(&mut state, PlayerId(1), "Blocker", 2, 3, vec![]);
        add_creature(&mut state, PlayerId(2), "Wall", 8, 8, vec![]);
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        reset_expanded_comparison_counters();

        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng)
            .expect("public attacker selection");
        assert!(matches!(
            &action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, AttackTarget::Player(PlayerId(1)))]
        ));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "the public path reaches comparison"
        );
        engine::game::engine::apply_as_current(&mut state, action)
            .expect("the engine accepts the chosen trade");
        engine::game::combat::declare_blockers_for_player(
            &mut state,
            PlayerId(1),
            &[(blocker, attacker)],
            &mut Vec::new(),
        )
        .expect("the engine accepts the representative block");

        let mut events = Vec::new();
        assert!(
            engine::game::combat_damage::resolve_combat_damage(&mut state, &mut events).is_none(),
            "a single vanilla block needs no interactive damage assignment"
        );
        assert_eq!(
            state.objects[&attacker].zone,
            Zone::Graveyard,
            "the engine resolves the attacker as dead in the chosen trade"
        );
        assert_eq!(
            state.objects[&blocker].zone,
            Zone::Graveyard,
            "the engine resolves the blocker as dead in the chosen trade"
        );
    }

    #[test]
    fn comparator_prefers_a_nonlethal_open_defender_over_a_small_positive_trade() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 20;
        state.players[2].life = 20;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 3, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Blocker", 2, 3, vec![]);
        reset_expanded_comparison_counters();

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert_eq!(expanded_comparison_counters().0, 1);
        assert_eq!(
            attacks,
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "the open nonlethal pressure exceeds the +0.1 normalized trade outside the tie band"
        );
    }

    #[test]
    fn public_comparison_preserves_race_proposal_through_stabilize_selection() {
        let mut state = setup_multiplayer(3);
        state.players[0].life = 4;
        let attacker = add_creature(&mut state, PlayerId(0), "Trader", 3, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Trade blocker", 2, 3, vec![]);
        let threat = add_creature(&mut state, PlayerId(2), "Crackback", 6, 6, vec![]);
        state.objects.get_mut(&threat).unwrap().tapped = true;
        add_creature(&mut state, PlayerId(2), "Withholding blocker", 0, 4, vec![]);
        let defender = add_creature(&mut state, PlayerId(0), "Defender", 0, 4, vec![]);
        state
            .objects
            .get_mut(&defender)
            .unwrap()
            .keywords
            .push(Keyword::Defender);
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let p1 = AttackTarget::Player(PlayerId(1));
        let p2 = AttackTarget::Player(PlayerId(2));
        let engine::types::game_state::WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &state.waiting_for
        else {
            panic!("engine must issue a DeclareAttackers domain")
        };
        assert!(valid_attacker_ids.contains(&attacker));
        assert!(valid_attack_targets.contains(&p1) && valid_attack_targets.contains(&p2));
        assert!(valid_attack_targets_by_attacker
            .as_ref()
            .and_then(|targets| targets.get(&attacker))
            .is_some_and(|targets| targets.contains(&p1) && targets.contains(&p2)));
        let blockers = group_untapped_creature_blockers(
            &state,
            PlayerId(0),
            &players::opponents(&state, PlayerId(0)),
        );
        assert_eq!(
            determine_attack_objective(
                &state,
                PlayerId(0),
                &players::opponents(&state, PlayerId(0)),
                &[attacker],
                blockers.get(&PlayerId(1)).map_or(&[][..], Vec::as_slice),
                &AiProfile::default(),
            ),
            CombatObjective::Stabilize,
            "reach guard: ordinary fallback would reject a mere favorable trade"
        );
        assert!(should_attack_given_objective(
            CombatObjective::Race,
            false,
            true,
            false,
            3,
            false,
            false,
        ));
        assert!(!should_attack_given_objective(
            CombatObjective::Stabilize,
            false,
            true,
            false,
            3,
            false,
            false,
        ));

        reset_expanded_comparison_counters();
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng)
            .expect("public DeclareAttackers decision");
        assert!(matches!(
            &action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, p1)]
        ));
        let winning_proposal = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("P1 proposal completes");
        assert!(winning_proposal.utility > 0.0);
        assert_eq!(winning_proposal.attackers, vec![attacker]);
        assert_eq!(
            expanded_pre_mandatory_selection(),
            Some(ExpandedSelectionReceipt {
                defender: PlayerId(1),
                attackers: winning_proposal.attackers,
            }),
            "the public action uses the same-call pre-mandatory/pre-crackback proposal"
        );
        engine::game::engine::apply_as_current(&mut state, action)
            .expect("engine completion accepts the preserved proposal");
    }

    #[test]
    fn comparator_applies_the_finite_finish_bonus_only_to_blocked_damage() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(1), "Protected", 5, 5, vec![]);
        let slices = BlockLegalitySlices::collect(&state);
        reset_expanded_comparison_counters();

        let _ = expanded_multiplayer_choice(
            &state,
            &mut CombatDamageForecast::new(&state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&state, PlayerId(0)),
                all_opponents: &players::opponents(&state, PlayerId(0)),
                candidates: &[attacker],
                mandatory: &[attacker],
                slices: &slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &state,
                    PlayerId(0),
                    &players::opponents(&state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        );
        let protected = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("protected low-life defender has a complete proposal");
        assert!(
            protected.open_pressure > 0.0,
            "reach guard: the attacker would deal lethal face damage without the blocker"
        );
        assert!(
            !protected.finishes,
            "open damage alone is never a finish certificate"
        );
        assert_eq!(
            protected.utility, protected.pre_finish_utility,
            "a defender whose blocker prevents all damage receives no +2 finish bonus"
        );

        let mut open_state = setup_multiplayer(3);
        open_state.players[1].life = 3;
        let open_attacker = add_creature(&mut open_state, PlayerId(0), "Attacker", 3, 3, vec![]);
        let open_slices = BlockLegalitySlices::collect(&open_state);
        reset_expanded_comparison_counters();
        let _ = expanded_multiplayer_choice(
            &open_state,
            &mut CombatDamageForecast::new(&open_state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &players::opponents(&open_state, PlayerId(0)),
                all_opponents: &players::opponents(&open_state, PlayerId(0)),
                candidates: &[open_attacker],
                mandatory: &[open_attacker],
                slices: &open_slices,
                blockers_by_controller: &group_untapped_creature_blockers(
                    &open_state,
                    PlayerId(0),
                    &players::opponents(&open_state, PlayerId(0)),
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        );
        let open = expanded_proposal_accounting()
            .into_iter()
            .find(|proposal| proposal.defender == PlayerId(1))
            .expect("open low-life defender has a complete proposal");
        assert!(open.finishes);
        assert!(
            (open.utility - open.pre_finish_utility - 2.0).abs() < 1e-9,
            "the finish preference is the documented finite +2 combat-value increment"
        );
    }

    #[test]
    fn public_comparator_prefers_unblocked_lethal_but_not_blocked_face_damage() {
        let mut open = setup_multiplayer(3);
        open.players[1].life = 3;
        let attacker = add_creature(&mut open, PlayerId(0), "Attacker", 3, 3, vec![]);
        open.phase = engine::types::phase::Phase::DeclareAttackers;
        open.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&open, open.active_player);
        reset_expanded_comparison_counters();
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        let open_action = crate::search::choose_action(&open, PlayerId(0), &config, &mut rng)
            .expect("public attacker selection");
        assert!(matches!(
            &open_action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, AttackTarget::Player(PlayerId(1)))]
        ));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "public selection reaches comparator"
        );
        engine::game::engine::apply_as_current(&mut open, open_action)
            .expect("the engine accepts the unblocked lethal declaration");

        let mut blocked = setup_multiplayer(3);
        blocked.players[1].life = 3;
        let blocked_attacker = add_creature(&mut blocked, PlayerId(0), "Attacker", 3, 3, vec![]);
        add_creature(
            &mut blocked,
            PlayerId(1),
            "Preventing blocker",
            5,
            5,
            vec![],
        );
        blocked.phase = engine::types::phase::Phase::DeclareAttackers;
        blocked.waiting_for = engine::game::combat::build_declare_attackers_waiting_for(
            &blocked,
            blocked.active_player,
        );
        reset_expanded_comparison_counters();
        let mut rng = SmallRng::seed_from_u64(42);
        let blocked_action = crate::search::choose_action(&blocked, PlayerId(0), &config, &mut rng)
            .expect("public attacker selection");
        assert!(matches!(
            &blocked_action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(blocked_attacker, AttackTarget::Player(PlayerId(2)))]
        ));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "blocked case reaches comparator"
        );
        engine::game::engine::apply_as_current(&mut blocked, blocked_action)
            .expect("a tactical finish estimate never bypasses engine declaration legality");
    }

    #[test]
    fn public_comparator_finish_estimate_does_not_certify_through_prevention() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);
        install_combat_prevention_shield(&mut state, PlayerId(1));
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let mut rng = SmallRng::seed_from_u64(42);
        reset_expanded_comparison_counters();

        let action = crate::search::choose_action(&state, PlayerId(0), &config, &mut rng)
            .expect("public attacker selection");
        assert!(matches!(
            &action,
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. }
                if attacks == &vec![(attacker, AttackTarget::Player(PlayerId(1)))]
        ));
        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "the public path reaches comparison"
        );
        engine::game::engine::apply_as_current(&mut state, action)
            .expect("the engine accepts a policy-selected potential finish");
        engine::game::combat::declare_blockers_for_player(
            &mut state,
            PlayerId(1),
            &[],
            &mut Vec::new(),
        )
        .expect("the engine accepts no blocks");

        let mut events = Vec::new();
        assert!(
            engine::game::combat_damage::resolve_combat_damage(&mut state, &mut events).is_none(),
            "unblocked combat resolves without a damage-assignment choice"
        );
        assert_eq!(
            state.players[1].life, 3,
            "the engine prevention replacement, not the tactical estimate, decides final damage"
        );
    }

    #[test]
    fn free_for_all_comparison_is_entered_once_and_honors_expired_deadline() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Blocker", 2, 2, vec![]);

        reset_expanded_comparison_counters();
        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        let (entries, pairs, completed) = expanded_comparison_counters();
        let receipt = expanded_comparison_receipt();
        assert_eq!(entries, 1);
        assert_eq!(
            pairs, 1,
            "one attacker against one reachable blocker performs exactly one aggregate pair check"
        );
        assert!(completed >= 2);
        assert_eq!(receipt.attacker_evaluations, 2);
        assert_eq!(receipt.attacker_evaluations + receipt.pairs, 3);
        assert_eq!(receipt.grouping_passes, 1);
        assert_eq!(receipt.cached_value_evaluations, 2);
        assert!(attacks.iter().any(|(id, _)| *id == attacker));

        reset_expanded_comparison_counters();
        let mut targets_by_attacker = HashMap::new();
        targets_by_attacker.insert(attacker, vec![AttackTarget::Player(PlayerId(2))]);
        let attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: None,
                valid_attack_targets: Some(&[AttackTarget::Player(PlayerId(2))]),
                valid_attack_targets_by_attacker: Some(&targets_by_attacker),
                comparison_deadline: Some(Deadline::after(0)),
                search_deadline: Deadline::none(),
            },
        );
        let (entries, pairs, completed) = expanded_comparison_counters();
        assert_eq!(entries, 1, "expired comparison selects the threat fallback");
        assert_eq!(pairs, 0);
        assert_eq!(completed, 0);
        assert_eq!(
            attacks,
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "the expired fallback stays within the engine-issued per-attacker domain"
        );
    }

    #[test]
    fn expired_open_defender_uses_its_empty_group_not_a_protected_sibling() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 3;
        state.players[2].life = 20;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Protected blocker", 5, 5, vec![]);
        let threat = add_creature(&mut state, PlayerId(2), "Tapped threat", 5, 5, vec![]);
        state.objects.get_mut(&threat).unwrap().tapped = true;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        let engine::types::game_state::WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &state.waiting_for
        else {
            panic!("engine must issue DeclareAttackers")
        };
        let valid_attacker_ids = valid_attacker_ids.clone();
        let valid_attack_targets = valid_attack_targets.clone();
        let valid_attack_targets_by_attacker = valid_attack_targets_by_attacker.clone();
        assert_eq!(valid_attacker_ids, vec![attacker]);
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(1))));
        assert!(valid_attack_targets.contains(&AttackTarget::Player(PlayerId(2))));
        assert!(valid_attack_targets_by_attacker
            .as_ref()
            .and_then(|targets| targets.get(&attacker))
            .is_some_and(|targets| {
                targets.contains(&AttackTarget::Player(PlayerId(1)))
                    && targets.contains(&AttackTarget::Player(PlayerId(2)))
            }));

        reset_expanded_comparison_counters();
        let unexpired = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: Some(&valid_attacker_ids),
                valid_attack_targets: Some(&valid_attack_targets),
                valid_attack_targets_by_attacker: valid_attack_targets_by_attacker.as_ref(),
                comparison_deadline: Some(Deadline::none()),
                search_deadline: Deadline::none(),
            },
        );
        assert_eq!(
            unexpired,
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "the same engine-issued board has a positive open-defender control"
        );
        assert!(
            expanded_comparison_receipt().completed_proposals >= 2,
            "the unexpired control completes both reachable defender proposals"
        );

        reset_expanded_comparison_counters();
        let attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: Some(&valid_attacker_ids),
                valid_attack_targets: Some(&valid_attack_targets),
                valid_attack_targets_by_attacker: valid_attack_targets_by_attacker.as_ref(),
                comparison_deadline: Some(Deadline::after(0)),
                search_deadline: Deadline::none(),
            },
        );
        assert_eq!(
            expanded_comparison_receipt(),
            ExpandedComparisonReceipt {
                entries: 1,
                attacker_evaluations: 0,
                pairs: 0,
                completed_proposals: 0,
                grouping_passes: 1,
                cached_value_evaluations: 0,
            },
            "the hostile fallback expires before comparison work"
        );
        assert_eq!(
            attacks,
            vec![(attacker, AttackTarget::Player(PlayerId(2)))],
            "P2 is the selected threat fallback and has no blocker group"
        );
        engine::game::engine::apply_as_current(
            &mut state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks,
                bands: vec![],
            },
        )
        .expect("the engine accepts the open-defender expired fallback");
    }

    #[test]
    fn mixed_and_restricted_comparisons_charge_attacker_and_pair_work_separately() {
        let mut mixed = setup_multiplayer(3);
        let first = add_creature(&mut mixed, PlayerId(0), "First", 4, 4, vec![]);
        let second = add_creature(&mut mixed, PlayerId(0), "Second", 4, 4, vec![]);
        add_creature(&mut mixed, PlayerId(1), "P1 blocker", 2, 2, vec![]);
        add_creature(&mut mixed, PlayerId(2), "P2 blocker one", 2, 2, vec![]);
        add_creature(&mut mixed, PlayerId(2), "P2 blocker two", 2, 2, vec![]);
        reset_expanded_comparison_counters();
        let mixed_attacks = choose_attackers_with_targets(&mixed, PlayerId(0));
        let mixed_receipt = expanded_comparison_receipt();
        assert!(
            !mixed_attacks.is_empty(),
            "the mixed board reaches a positive proposal"
        );
        assert_eq!(mixed_receipt.attacker_evaluations, 4);
        assert_eq!(mixed_receipt.pairs, 6);
        assert_eq!(
            mixed_receipt.attacker_evaluations + mixed_receipt.pairs,
            10,
            "A=2, B={{1,2}} charges aggregate work rather than a pair-only bound"
        );

        let mut restricted = setup_multiplayer(3);
        let restricted_first = add_creature(&mut restricted, PlayerId(0), "First", 4, 4, vec![]);
        let restricted_second = add_creature(&mut restricted, PlayerId(0), "Second", 4, 4, vec![]);
        add_creature(&mut restricted, PlayerId(1), "P1 blocker", 2, 2, vec![]);
        add_creature(&mut restricted, PlayerId(2), "P2 blocker", 2, 2, vec![]);
        let mut targets = HashMap::new();
        targets.insert(restricted_first, vec![AttackTarget::Player(PlayerId(1))]);
        targets.insert(restricted_second, vec![AttackTarget::Player(PlayerId(2))]);
        reset_expanded_comparison_counters();
        let restricted_attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &restricted,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: Some(&[restricted_first, restricted_second]),
                valid_attack_targets: Some(&[
                    AttackTarget::Player(PlayerId(1)),
                    AttackTarget::Player(PlayerId(2)),
                ]),
                valid_attack_targets_by_attacker: Some(&targets),
                comparison_deadline: Some(Deadline::none()),
                search_deadline: Deadline::none(),
            },
        );
        let restricted_receipt = expanded_comparison_receipt();
        assert!(!restricted_attacks.is_empty());
        assert_eq!(restricted_receipt.attacker_evaluations, 4);
        assert_eq!(restricted_receipt.pairs, 2);
        assert_eq!(
            restricted_receipt.attacker_evaluations + restricted_receipt.pairs,
            6
        );
        assert!(
            [first, second]
                .iter()
                .all(|id| mixed.battlefield.contains(id)),
            "the mixed fixture's concrete candidate IDs remain live"
        );
    }

    #[test]
    fn grouping_uses_live_controller_and_excludes_tapped_and_eliminated_blockers() {
        let mut state = setup_multiplayer(4);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        let moved = add_creature(&mut state, PlayerId(1), "Moved", 2, 2, vec![]);
        let tapped = add_creature(&mut state, PlayerId(2), "Tapped", 2, 2, vec![]);
        let live = add_creature(&mut state, PlayerId(2), "Live", 2, 2, vec![]);
        let eliminated = add_creature(&mut state, PlayerId(3), "Eliminated", 2, 2, vec![]);
        state.objects.get_mut(&moved).unwrap().controller = PlayerId(2);
        state.objects.get_mut(&tapped).unwrap().tapped = true;
        state.players[3].is_eliminated = true;
        reset_expanded_comparison_counters();
        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        let groups = expanded_grouped_blockers();
        let receipt = expanded_comparison_receipt();
        assert_eq!(groups.get(&PlayerId(1)), None);
        assert_eq!(groups.get(&PlayerId(2)), Some(&vec![moved, live]));
        assert!(
            groups
                .values()
                .flatten()
                .all(|id| *id != tapped && *id != eliminated),
            "only actual live, untapped controller-owned blockers are grouped"
        );
        assert_eq!(
            receipt.cached_value_evaluations, 3,
            "one attacker plus the two grouped blockers"
        );
        assert_eq!(attacks, vec![(attacker, AttackTarget::Player(PlayerId(1)))]);
    }

    #[test]
    fn open_board_expiry_charges_evaluation_work_without_pairs() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        reset_expanded_comparison_counters();
        force_expanded_comparison_expiry_after_work(1);
        let expired = choose_attackers_with_targets(&state, PlayerId(0));
        let expired_receipt = expanded_comparison_receipt();
        assert_eq!(expired_receipt.attacker_evaluations, 1);
        assert_eq!(expired_receipt.pairs, 0);
        assert_eq!(expired_receipt.completed_proposals, 1);
        assert_eq!(expired, vec![(attacker, AttackTarget::Player(PlayerId(1)))]);

        reset_expanded_comparison_counters();
        let unexpired = choose_attackers_with_targets(&state, PlayerId(0));
        let unexpired_receipt = expanded_comparison_receipt();
        assert_eq!(unexpired_receipt.attacker_evaluations, 2);
        assert_eq!(unexpired_receipt.pairs, 0);
        assert_eq!(unexpired_receipt.completed_proposals, 2);
        assert!(
            !unexpired.is_empty(),
            "the open-board comparison reaches both defenders without expiry"
        );
    }

    #[test]
    fn partial_multiplayer_proposal_cannot_win_after_deterministic_expiry() {
        let mut state = setup_multiplayer(3);
        state.players[1].life = 20;
        state.players[2].life = 20;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 5, 5, vec![]);
        add_creature(&mut state, PlayerId(1), "One blocker", 1, 1, vec![]);
        for _ in 0..8 {
            let threat = add_creature(&mut state, PlayerId(2), "Threat", 5, 5, vec![]);
            state.objects.get_mut(&threat).unwrap().tapped = true;
        }
        add_creature(&mut state, PlayerId(2), "First blocker", 0, 5, vec![]);
        add_creature(&mut state, PlayerId(2), "Second blocker", 0, 5, vec![]);
        assert!(
            threat_level(&state, PlayerId(0), PlayerId(2))
                > threat_level(&state, PlayerId(0), PlayerId(1)),
            "the interrupted defender is the tempting higher-threat choice"
        );
        reset_expanded_comparison_counters();
        force_expanded_comparison_expiry_after_work(4);
        let attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext::unrestricted(),
        );
        assert_eq!(expanded_comparison_counters(), (1, 2, 1));
        let receipt = expanded_comparison_receipt();
        assert_eq!(receipt.attacker_evaluations, 2);
        assert_eq!(receipt.pairs, 2);
        assert_eq!(receipt.attacker_evaluations + receipt.pairs, 4);
        let accounting = expanded_proposal_accounting();
        assert!(
            accounting
                .iter()
                .any(|proposal| proposal.defender == PlayerId(1)),
            "the first defender completed before expiry"
        );
        assert!(
            accounting
                .iter()
                .all(|proposal| proposal.defender != PlayerId(2)),
            "an interrupted defender must never be recorded as a complete proposal"
        );
        assert_eq!(attacks, vec![(attacker, AttackTarget::Player(PlayerId(1)))]);
        reset_expanded_comparison_counters();
    }

    #[test]
    fn shared_team_topology_keeps_the_legacy_combat_path() {
        let mut state = GameState::new(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(2), "Enemy", 2, 2, vec![]);
        reset_expanded_comparison_counters();

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert_eq!(expanded_comparison_counters().0, 0);
        assert!(!attacks.is_empty(), "legacy team combat remains reachable");
    }

    #[test]
    fn non_individual_topologies_bypass_the_free_for_all_comparison() {
        for config in [
            engine::types::format::FormatConfig::two_headed_giant(),
            engine::types::format::FormatConfig::archenemy(),
        ] {
            let mut state = GameState::new(config, 4, 42);
            state.turn_number = 2;
            state.active_player = PlayerId(0);
            add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
            reset_expanded_comparison_counters();

            let _ = choose_attackers_with_targets(&state, PlayerId(0));

            assert_eq!(
                expanded_comparison_counters().0,
                0,
                "{:?} must retain the engine's team-aware legacy combat path",
                state.format_config.topology()
            );
        }
    }

    #[test]
    fn combat_comparison_uses_one_normalized_creature_value_unit() {
        let mut state = setup();
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let giant = add_creature(&mut state, PlayerId(0), "Giant", 5, 5, vec![]);

        assert_eq!(evaluate_creature(&state, bear) / 5.0, 1.0);
        assert_eq!(evaluate_creature(&state, giant) / 5.0, 2.5);
    }

    #[test]
    fn above_pair_ceiling_uses_bounded_fallback() {
        let mut state = setup_multiplayer(3);
        for _ in 0..65 {
            add_creature(
                &mut state,
                PlayerId(0),
                "Attacker",
                4,
                4,
                vec![Keyword::Vigilance],
            );
            add_creature(&mut state, PlayerId(1), "Blocker", 2, 2, vec![]);
            add_creature(&mut state, PlayerId(2), "Blocker", 2, 2, vec![]);
        }
        reset_expanded_comparison_counters();

        let attacks = choose_attackers_with_targets_with_profile_and_deadline(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: None,
                valid_attack_targets: Some(&[AttackTarget::Player(PlayerId(2))]),
                valid_attack_targets_by_attacker: None,
                comparison_deadline: Some(Deadline::none()),
                search_deadline: Deadline::none(),
            },
        );

        let (entries, pairs, completed) = expanded_comparison_counters();
        let receipt = expanded_comparison_receipt();
        assert_eq!(entries, 1);
        assert_eq!(pairs, 0);
        assert_eq!(completed, 0);
        assert_eq!(receipt.attacker_evaluations, 0);
        assert_eq!(receipt.attacker_evaluations + receipt.pairs, 0);
        assert_eq!(
            attacks.len(),
            65,
            "reach guard: every legal attacker remains available at the ceiling"
        );
        assert!(
            attacks
                .iter()
                .all(|(_, target)| { *target == AttackTarget::Player(PlayerId(2)) }),
            "the above-cap fallback uses the aggregate issued target domain when no per-attacker map exists"
        );
    }

    #[test]
    fn open_board_exact_limit_completes_and_next_attacker_falls_back_without_work() {
        let mut exact_state = setup_multiplayer(5);
        let exact_attackers: Vec<_> = (0..1024)
            .map(|_| add_creature(&mut exact_state, PlayerId(0), "Attacker", 2, 2, vec![]))
            .collect();
        let exact_opponents = players::opponents(&exact_state, PlayerId(0));
        let exact_slices = BlockLegalitySlices::collect(&exact_state);
        let exact_groups =
            group_untapped_creature_blockers(&exact_state, PlayerId(0), &exact_opponents);
        reset_expanded_comparison_counters();
        let exact = expanded_multiplayer_choice(
            &exact_state,
            &mut CombatDamageForecast::new(&exact_state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &exact_opponents,
                all_opponents: &exact_opponents,
                candidates: &exact_attackers,
                mandatory: &[],
                slices: &exact_slices,
                blockers_by_controller: &exact_groups,
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        )
        .expect("4096 open-board units are admitted");
        let exact_receipt = expanded_comparison_receipt();
        assert!(matches!(exact.attackers, Some(ref ids) if !ids.is_empty()));
        assert_eq!(exact_receipt.attacker_evaluations, 4096);
        assert_eq!(exact_receipt.pairs, 0);
        assert_eq!(exact_receipt.completed_proposals, 4);

        let mut above_state = setup_multiplayer(5);
        let above_attackers: Vec<_> = (0..1025)
            .map(|_| add_creature(&mut above_state, PlayerId(0), "Attacker", 2, 2, vec![]))
            .collect();
        let above_opponents = players::opponents(&above_state, PlayerId(0));
        let above_slices = BlockLegalitySlices::collect(&above_state);
        let above_groups =
            group_untapped_creature_blockers(&above_state, PlayerId(0), &above_opponents);
        reset_expanded_comparison_counters();
        let above = expanded_multiplayer_choice(
            &above_state,
            &mut CombatDamageForecast::new(&above_state),
            PlayerId(0),
            ExpandedComparisonInput {
                profile: &AiProfile::default(),
                opponents: &above_opponents,
                all_opponents: &above_opponents,
                candidates: &above_attackers,
                mandatory: &[],
                slices: &above_slices,
                blockers_by_controller: &above_groups,
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline: None,
            },
        )
        .expect("above-limit comparison supplies an ordinary fallback defender");
        assert!(above.attackers.is_none());
        assert_eq!(
            expanded_comparison_receipt(),
            ExpandedComparisonReceipt {
                entries: 1,
                attacker_evaluations: 0,
                pairs: 0,
                completed_proposals: 0,
                grouping_passes: 0,
                cached_value_evaluations: 0,
            }
        );
        reset_expanded_comparison_counters();
        let public_fallback = choose_attackers_with_targets(&above_state, PlayerId(0));
        assert_eq!(
            public_fallback.len(),
            1025,
            "the public fallback retains every legal open attacker"
        );
        assert_eq!(
            expanded_comparison_receipt().attacker_evaluations
                + expanded_comparison_receipt().pairs,
            0,
            "the public 4100-unit admission rejection still performs no comparison work"
        );
        above_state.phase = engine::types::phase::Phase::DeclareAttackers;
        above_state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: above_attackers,
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![
                AttackTarget::Player(PlayerId(1)),
                AttackTarget::Player(PlayerId(2)),
                AttackTarget::Player(PlayerId(3)),
                AttackTarget::Player(PlayerId(4)),
            ],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
        engine::game::engine::apply_as_current(
            &mut above_state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: public_fallback,
                bands: vec![],
            },
        )
        .expect("the above-limit public fallback is engine legal");
    }

    #[test]
    fn empty_attacker_declaration_skips_wide_comparison_setup_and_is_engine_legal() {
        let mut state = setup_multiplayer(3);
        for _ in 0..2049 {
            add_creature(&mut state, PlayerId(1), "Wide blocker", 1, 1, vec![]);
            add_creature(&mut state, PlayerId(2), "Wide blocker", 1, 1, vec![]);
        }
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        reset_expanded_comparison_counters();
        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(attacks.is_empty());
        assert_eq!(
            expanded_comparison_receipt(),
            ExpandedComparisonReceipt {
                entries: 0,
                attacker_evaluations: 0,
                pairs: 0,
                completed_proposals: 0,
                grouping_passes: 0,
                cached_value_evaluations: 0,
            },
            "an empty candidate domain performs no comparison grouping or value work"
        );
        engine::game::engine::apply_as_current(
            &mut state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks,
                bands: vec![],
            },
        )
        .expect("the engine accepts the empty declaration on a wide public board");
    }

    fn multiplayer_comparison_fixture(attacker_count: usize, blocker_count: usize) -> GameState {
        let mut state = setup_multiplayer(4);
        for _ in 0..attacker_count {
            add_creature(&mut state, PlayerId(0), "Attacker", 2, 2, vec![]);
        }
        for defender in [PlayerId(1), PlayerId(2), PlayerId(3)] {
            for _ in 0..blocker_count {
                add_creature(&mut state, defender, "Blocker", 2, 2, vec![]);
            }
        }
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        state
    }

    #[test]
    #[ignore = "manual baseline fixture export"]
    fn export_zero_blocker_above_cap_fixture() {
        let state = multiplayer_comparison_fixture(2049, 0);
        let path = std::env::temp_dir().join("ai-threat-zero-blocker-above-cap.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({ "gameState": state }))
                .expect("fixture state serializes"),
        )
        .expect("fixture state writes to the temporary directory");
        println!("zero-blocker above-cap fixture: {}", path.display());
    }

    /// Manual runtime receipt for the bounded free-for-all comparator. Run with
    /// `--ignored --nocapture` on a release binary and compare its p50/p95 output
    /// with the matching baseline checkout. It deliberately uses the production
    /// Medium and Hard profiles and repeats the same public board 100 times by
    /// default. `PHASE_AI_THREAT_TIMING_ITERATIONS` is a test-only diagnostic
    /// override for collecting a single iteration's work receipt.
    #[test]
    #[ignore = "manual multiplayer timing receipt"]
    fn multiplayer_comparison_timing_harness() {
        let iterations = std::env::var("PHASE_AI_THREAT_TIMING_ITERATIONS").map_or(100, |value| {
            value
                .parse::<usize>()
                .expect("PHASE_AI_THREAT_TIMING_ITERATIONS must be a positive integer")
        });
        assert!(
            iterations > 0,
            "PHASE_AI_THREAT_TIMING_ITERATIONS must be a positive integer"
        );
        let fixtures = [
            ("small", 2, 2),
            ("typical_four_player", 12, 8),
            ("blocker_heavy_above_cap", 65, 65),
            ("zero_blocker_above_cap", 2049, 0),
        ];
        for (difficulty, profile) in [
            (
                AiDifficulty::Medium,
                create_config(AiDifficulty::Medium, Platform::Native).profile,
            ),
            (
                AiDifficulty::Hard,
                create_config(AiDifficulty::Hard, Platform::Native).profile,
            ),
        ] {
            for (name, attacker_count, blocker_count) in fixtures {
                let state = multiplayer_comparison_fixture(attacker_count, blocker_count);
                let path = std::env::temp_dir().join(format!("ai-threat-{name}.json"));
                std::fs::write(
                    &path,
                    serde_json::to_vec(&serde_json::json!({ "gameState": &state }))
                        .expect("timing state serializes"),
                )
                .expect("timing state writes to the temporary directory");

                let mut elapsed_us = Vec::with_capacity(iterations);
                let mut attacker_evaluations = 0;
                let mut pair_count = 0;
                let mut grouping_passes = 0;
                let mut cached_value_evaluations = 0;
                for _ in 0..iterations {
                    reset_expanded_comparison_counters();
                    let started = Instant::now();
                    let _ = choose_attackers_with_targets_with_profile_and_deadline(
                        &state,
                        PlayerId(0),
                        &profile,
                        CombatLookahead::Disabled,
                        None,
                        AttackTargetingContext::unrestricted(),
                    );
                    elapsed_us.push(started.elapsed().as_micros());
                    let receipt = expanded_comparison_receipt();
                    attacker_evaluations += receipt.attacker_evaluations;
                    pair_count += receipt.pairs;
                    grouping_passes += receipt.grouping_passes;
                    cached_value_evaluations += receipt.cached_value_evaluations;
                }
                elapsed_us.sort_unstable();
                let p50 = elapsed_us[(iterations - 1) / 2];
                let p95 = elapsed_us[(iterations * 95).div_ceil(100) - 1];
                assert!(
                    attacker_evaluations + pair_count
                        <= iterations * MULTIPLAYER_COMPARISON_WORK_LIMIT
                );
                println!(
                    "multiplayer-comparison {difficulty:?} {name}: iterations={iterations} p50={p50}us p95={p95}us E={attacker_evaluations} P={pair_count} W={} groups={grouping_passes} values={cached_value_evaluations} reducers=0 projections=0",
                    attacker_evaluations + pair_count,
                );
            }
        }
    }

    #[test]
    fn equal_free_for_all_proposals_are_stable_and_cycle_by_turn() {
        let mut state = setup_multiplayer(4);
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);

        let first = choose_attackers_with_targets(&state, PlayerId(0));
        assert_eq!(first, choose_attackers_with_targets(&state, PlayerId(0)));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, attacker);

        let mut defenders = std::collections::HashSet::new();
        for turn in 2..5 {
            state.turn_number = turn;
            let attacks = choose_attackers_with_targets(&state, PlayerId(0));
            assert_eq!(attacks.len(), 1, "every tied turn has one attacker");
            let AttackTarget::Player(defender) = attacks[0].1 else {
                panic!("free-for-all comparison only chooses player defenders");
            };
            assert_ne!(defender, PlayerId(0));
            defenders.insert(defender);
        }
        assert_eq!(
            defenders.len(),
            3,
            "the tie offset visits every living opponent"
        );
    }

    #[test]
    fn clearly_stronger_free_for_all_defender_wins_outside_the_tie_band() {
        let mut state = setup_multiplayer(3);
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 4, 4, vec![]);
        for _ in 0..12 {
            let threat = add_creature(&mut state, PlayerId(1), "Threat", 5, 5, vec![]);
            state.objects.get_mut(&threat).unwrap().tapped = true;
        }
        reset_expanded_comparison_counters();

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert_eq!(
            expanded_comparison_counters().0,
            1,
            "reach guard: comparator runs"
        );
        assert_eq!(
            attacks,
            vec![(attacker, AttackTarget::Player(PlayerId(1)))],
            "a materially stronger defender is not displaced by cyclic near-tie ordering"
        );
    }

    #[test]
    fn generates_per_creature_attack_targets() {
        let mut state = setup_multiplayer(3);
        add_creature(&mut state, PlayerId(0), "A", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(0), "B", 2, 2, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        // Each attack should have a valid target
        for (obj_id, target) in &attacks {
            assert!(state.objects.contains_key(obj_id));
            match target {
                AttackTarget::Player(pid) => {
                    assert_ne!(*pid, PlayerId(0), "Cannot attack self");
                }
                AttackTarget::Planeswalker(_) | AttackTarget::Battle(_) => {}
            }
        }
    }

    #[test]
    fn lethal_aggregate_damage_triggers_chump_blocks() {
        let mut state = setup();
        // Three 2/2s attacking — 6 total damage, player at 5 life = lethal
        let a1 = add_creature(&mut state, PlayerId(0), "Bear1", 2, 2, vec![]);
        let a2 = add_creature(&mut state, PlayerId(0), "Bear2", 2, 2, vec![]);
        let a3 = add_creature(&mut state, PlayerId(0), "Bear3", 2, 2, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 5;

        let blockers = choose_blockers(&state, PlayerId(1), &[a1, a2, a3]);

        // Must chump block at least one attacker to drop damage from 6 to 4 (survivable)
        assert!(
            !blockers.is_empty(),
            "Facing lethal aggregate damage, AI must chump block to survive"
        );
        assert!(
            blockers.iter().any(|&(b, _)| b == chump),
            "The 1/1 token should chump block when facing lethal"
        );
    }

    #[test]
    fn lethal_aggregate_prefers_blocking_highest_power() {
        let mut state = setup();
        // A 3/3 and two 1/1s attacking — 5 total, player at 5 life = lethal
        let big = add_creature(&mut state, PlayerId(0), "Ogre", 3, 3, vec![]);
        let small1 = add_creature(&mut state, PlayerId(0), "Rat1", 1, 1, vec![]);
        let _small2 = add_creature(&mut state, PlayerId(0), "Rat2", 1, 1, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 5;

        let blockers = choose_blockers(&state, PlayerId(1), &[big, small1, _small2]);

        // Should block the 3/3 to prevent the most damage
        assert!(
            blockers.contains(&(chump, big)),
            "Should chump the highest-power attacker to maximize damage prevented"
        );
    }

    #[test]
    fn lethal_aggregate_accounts_for_trample() {
        let mut state = setup();
        // 5/5 trample + 2/2 = 7 total damage, player at 5 life
        // Chumping the 5/5 trample with a 1/1 only prevents 1 damage (4 tramples through)
        // So actual damage after chump = 4 + 2 = 6, still lethal
        // The AI should recognize this and prefer blocking the 2/2 instead
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Trampler",
            5,
            5,
            vec![Keyword::Trample],
        );
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 5;

        let blockers = choose_blockers(&state, PlayerId(1), &[trampler, bear]);

        // Should block the 2/2 (prevents 2 damage) not the 5/5 trampler (prevents only 1)
        assert!(
            blockers.contains(&(chump, bear)),
            "Should chump the non-trampler to prevent more damage, got {:?}",
            blockers
        );
    }

    #[test]
    fn non_lethal_aggregate_skips_chump() {
        let mut state = setup();
        // Two 2/2s attacking — 4 total, player at 20 life = not lethal
        let a1 = add_creature(&mut state, PlayerId(0), "Bear1", 2, 2, vec![]);
        let a2 = add_creature(&mut state, PlayerId(0), "Bear2", 2, 2, vec![]);
        let _chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[a1, a2]);

        // At 20 life, taking 4 is fine — don't waste the chump
        assert!(
            blockers.is_empty(),
            "Healthy defender should not chump block against non-lethal aggregate damage"
        );
    }

    // --- Bug-fix regression tests for AI block decision pipeline ---

    /// Bug 1 regression: Easy difficulty uses `stabilize_bias = 0.9`, which previously
    /// scaled the lethal-detection threshold to `incoming_power * 0.9`. At exact-lethal
    /// (life == incoming_power), the comparison `life <= 0.9 * incoming` failed and the
    /// AI fell through to `PreserveAdvantage`, skipping the third-pass chump loop.
    /// Path A in `determine_block_objective` now uses raw `incoming_power >= life`
    /// unconditionally, regardless of profile bias.
    #[test]
    fn easy_difficulty_blocks_exact_lethal() {
        let mut state = setup();
        // 4× 5/5 = 20 power; defender at 20 life — exact lethal, must chump.
        let a1 = add_creature(&mut state, PlayerId(0), "Bear1", 5, 5, vec![]);
        let a2 = add_creature(&mut state, PlayerId(0), "Bear2", 5, 5, vec![]);
        let a3 = add_creature(&mut state, PlayerId(0), "Bear3", 5, 5, vec![]);
        let a4 = add_creature(&mut state, PlayerId(0), "Bear4", 5, 5, vec![]);
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);
        state.players[1].life = 20;

        let easy_profile = AiProfile {
            risk_tolerance: 0.8,
            interaction_patience: 0.4,
            stabilize_bias: 0.9,
            ..AiProfile::default()
        };
        let assignments = choose_blockers_with_profile(
            &state,
            PlayerId(1),
            &[a1, a2, a3, a4],
            &easy_profile,
            None,
        );

        assert!(
            !assignments.is_empty(),
            "Easy AI must chump at exact lethal (Bug 1 regression)"
        );
        assert!(
            assignments.iter().any(|&(b, _)| b == chump),
            "1/1 token should chump-block under exact lethal on Easy difficulty"
        );
    }

    /// Bug 2 regression: 5-power commander with 18 prior commander damage is
    /// commander-lethal (5 ≥ 21−18) even when raw life (30) far exceeds incoming
    /// damage. Path B in `determine_block_objective` recognizes this; the per-commander
    /// chump pass assigns a blocker.
    #[test]
    fn commander_damage_triggers_chump_block() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        state.players[1].life = 30;

        let commander = add_creature(&mut state, PlayerId(0), "Cmd", 5, 5, vec![]);
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander,
            damage: 18,
        });
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);

        let assignments = choose_blockers(&state, PlayerId(1), &[commander]);

        assert!(
            assignments.contains(&(chump, commander)),
            "AI must chump 5-power commander with 18 prior cmd damage (Bug 2 regression), \
             got {:?}",
            assignments
        );
    }

    /// Bug 2 regression — disjunctive aggregation: two opposing commanders each at
    /// 18 prior cmd damage attacking for 5 are independently commander-lethal.
    /// Sum-of-min-eff-life would be 6, which is `< life=30` and would NOT trigger
    /// Stabilize. The disjunctive Path B catches this via `attackers.iter().any(...)`.
    #[test]
    fn two_commanders_independent_lethality() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        state.players[1].life = 30;

        let cmd_a = add_creature(&mut state, PlayerId(0), "CmdA", 5, 5, vec![]);
        let cmd_b = add_creature(&mut state, PlayerId(0), "CmdB", 5, 5, vec![]);
        state.objects.get_mut(&cmd_a).unwrap().is_commander = true;
        state.objects.get_mut(&cmd_b).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_a,
            damage: 18,
        });
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_b,
            damage: 18,
        });
        let chump_a = add_creature(&mut state, PlayerId(1), "TokenA", 1, 1, vec![]);
        let chump_b = add_creature(&mut state, PlayerId(1), "TokenB", 1, 1, vec![]);

        let assignments = choose_blockers(&state, PlayerId(1), &[cmd_a, cmd_b]);

        let blocked_attackers: Vec<ObjectId> = assignments.iter().map(|&(_, a)| a).collect();
        assert!(
            blocked_attackers.contains(&cmd_a) && blocked_attackers.contains(&cmd_b),
            "Both commanders must be chump-blocked independently — chumping one doesn't \
             save from the other (got assignments: {:?}, chumps: [{:?}, {:?}])",
            assignments,
            chump_a,
            chump_b
        );
    }

    #[test]
    fn proposal_finish_never_sums_damage_from_two_commanders() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        let first = add_creature(&mut state, PlayerId(0), "First", 3, 3, vec![]);
        let second = add_creature(&mut state, PlayerId(0), "Second", 3, 3, vec![]);
        state.objects.get_mut(&first).unwrap().is_commander = true;
        state.objects.get_mut(&second).unwrap().is_commander = true;
        for commander in [first, second] {
            state.commander_damage.push(CommanderDamageEntry {
                player: PlayerId(1),
                commander,
                damage: 16,
            });
        }

        assert!(
            !commander_attack_finishes(&state, PlayerId(1), first, 3)
                && !commander_attack_finishes(&state, PlayerId(1), second, 3),
            "3 + 3 cannot be combined across commander identities to claim a finish"
        );
    }

    #[test]
    fn proposal_finish_recognizes_one_commander_crossing_its_own_headroom() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        let commander = add_creature(&mut state, PlayerId(0), "Commander", 4, 4, vec![]);
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander,
            damage: 18,
        });

        assert!(
            commander_attack_finishes(&state, PlayerId(1), commander, 4),
            "one commander's blocked combat damage crosses only its own engine headroom"
        );
    }

    /// Bug 3 regression: in a 3-player pod, attackers heading to a player other
    /// than the AI must not factor into the AI's block objective. The filter at
    /// `search.rs:846/892` uses `defending_player == ai_player`. Verify here at
    /// the `determine_block_objective` layer by passing a pre-filtered (empty)
    /// attacker list — objective should not be Stabilize.
    #[test]
    fn multiplayer_attackers_targeting_others_dont_panic_ai() {
        let mut state = setup_multiplayer(3);
        // PlayerId(0) attacks PlayerId(2) with lethal; AI is PlayerId(1).
        add_creature(&mut state, PlayerId(0), "Threat", 30, 30, vec![]);
        add_creature(&mut state, PlayerId(1), "Sentinel", 1, 1, vec![]);
        state.players[1].life = 5;

        // Simulating the search.rs filter: AI sees an empty attacker list because
        // no attacker targets PlayerId(1).
        let assignments = choose_blockers(&state, PlayerId(1), &[]);

        assert!(
            assignments.is_empty(),
            "With no attackers targeting the AI, no blockers should be assigned"
        );
    }

    /// Bug 2 / B-R1 regression: a 12/12 trample commander with only 3 cmd-damage
    /// headroom defeats a 1/1 chump (12 - 1 = 11 trample-through ≥ 3 headroom).
    /// `commander_chump_unsafe` returns true; the per-commander chump pass skips
    /// the assignment rather than wasting the creature for zero defensive value.
    #[test]
    fn trample_commander_skips_unsafe_chump() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        state.players[1].life = 30;

        let commander = add_creature(
            &mut state,
            PlayerId(0),
            "TrampleCmd",
            12,
            12,
            vec![Keyword::Trample],
        );
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander,
            damage: 18,
        });
        let chump = add_creature(&mut state, PlayerId(1), "Token", 1, 1, vec![]);

        let assignments = choose_blockers(&state, PlayerId(1), &[commander]);

        assert!(
            !assignments.contains(&(chump, commander)),
            "AI must NOT chump 1/1 in front of 12/12 trample commander with 3 headroom \
             — trample-through (11) still crosses lethal cmd damage. Got: {:?}",
            assignments
        );
    }

    /// CR 702.2c + CR 702.19b: Deathtouch+trample needs only 1 damage assigned to a blocker
    /// before tramping. A 4/4 deathtouch+trample commander with 3 headroom defeats a 3/3 chump
    /// (trample-through = 4 - 1 = 3 ≥ headroom 3), even though without deathtouch the chump
    /// would absorb everything (4 - 3 = 1, safe).
    #[test]
    fn deathtouch_trample_commander_skips_chump_that_would_be_safe_without_deathtouch() {
        use engine::types::format::FormatConfig;
        use engine::types::game_state::CommanderDamageEntry;

        let mut state = setup();
        state.format_config = FormatConfig::commander();
        state.players[1].life = 30;

        let commander = add_creature(
            &mut state,
            PlayerId(0),
            "DTTrampleCmd",
            4,
            4,
            vec![Keyword::Trample, Keyword::Deathtouch],
        );
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander,
            damage: 18,
        });
        let chump = add_creature(&mut state, PlayerId(1), "Bear", 3, 3, vec![]);

        let assignments = choose_blockers(&state, PlayerId(1), &[commander]);

        assert!(
            !assignments.contains(&(chump, commander)),
            "AI must NOT chump 3/3 in front of 4/4 deathtouch+trample commander with 3 headroom \
             — trample-through (3) crosses lethal cmd damage because deathtouch makes 1 damage \
             lethal to the blocker. Got: {:?}",
            assignments
        );
    }

    #[test]
    fn two_player_backward_compat() {
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(!attacks.is_empty());
        // In 2-player, all attacks target player 1
        for (_, target) in &attacks {
            assert_eq!(*target, AttackTarget::Player(PlayerId(1)));
        }
    }

    // --- Gang-blocking tests (CR 509.1a) ---

    #[test]
    fn gang_block_kills_large_attacker() {
        let mut state = setup();
        // 6/6 attacker, two 3/3 blockers can combine to kill it
        let big = add_creature(&mut state, PlayerId(0), "Wurm", 6, 6, vec![]);
        let b1 = add_creature(&mut state, PlayerId(1), "Knight1", 3, 3, vec![]);
        let b2 = add_creature(&mut state, PlayerId(1), "Knight2", 3, 3, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[big]);

        // Both 3/3s should gang-block the 6/6 (combined power 6 >= toughness 6)
        let blocking_big: Vec<_> = blockers.iter().filter(|&&(_, a)| a == big).collect();
        assert_eq!(
            blocking_big.len(),
            2,
            "Two 3/3s should gang-block the 6/6, got {:?}",
            blockers
        );
        assert!(
            blockers.iter().any(|&(b, _)| b == b1),
            "Knight1 should participate in gang-block"
        );
        assert!(
            blockers.iter().any(|&(b, _)| b == b2),
            "Knight2 should participate in gang-block"
        );
    }

    #[test]
    fn gang_block_skipped_when_value_not_worth_it() {
        let mut state = setup();
        // 2/2 attacker, two 3/3 blockers — don't waste two big creatures on a small one
        let small = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let _b1 = add_creature(&mut state, PlayerId(1), "Knight1", 3, 3, vec![]);
        let _b2 = add_creature(&mut state, PlayerId(1), "Knight2", 3, 3, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[small]);

        // A single 3/3 already kills the 2/2 — second pass handles it, no gang needed.
        // But either way, should NOT have 2 blockers on a 2/2.
        let blocking_small: Vec<_> = blockers.iter().filter(|&&(_, a)| a == small).collect();
        assert!(
            blocking_small.len() <= 1,
            "Should not gang-block a small attacker with multiple large blockers"
        );
    }

    #[test]
    fn gang_block_skipped_against_deathtouch() {
        let mut state = setup();
        // 4/4 deathtouch attacker — gang-blocking loses multiple creatures
        let dt_attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Basilisk",
            4,
            4,
            vec![Keyword::Deathtouch],
        );
        let _b1 = add_creature(&mut state, PlayerId(1), "Knight1", 3, 3, vec![]);
        let _b2 = add_creature(&mut state, PlayerId(1), "Knight2", 3, 3, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[dt_attacker]);

        // Should not gang-block a deathtouch creature — all blockers die
        let blocking: Vec<_> = blockers
            .iter()
            .filter(|&&(_, a)| a == dt_attacker)
            .collect();
        assert!(
            blocking.len() <= 1,
            "Should not gang-block a deathtouch attacker, got {:?}",
            blockers
        );
    }

    // --- First-strike awareness tests (CR 702.7) ---

    #[test]
    fn first_strike_attacker_kills_before_blocker_deals_damage() {
        let mut state = setup();
        // 3/3 first striker attacks, 2/2 blocker would normally trade but
        // first strike kills the blocker before it deals damage
        let fs_attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Knight",
            3,
            3,
            vec![Keyword::FirstStrike],
        );
        let blocker = add_creature(&mut state, PlayerId(1), "Bear", 2, 2, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[fs_attacker]);

        // The 2/2 should NOT block because it dies to first strike before dealing damage
        // (priority = 0: doesn't kill, doesn't survive), and at 20 life no chump needed
        assert!(
            !blockers.iter().any(|&(b, _)| b == blocker),
            "2/2 should not block a 3/3 first-striker at high life (dies for nothing)"
        );
    }

    #[test]
    fn blocker_with_first_strike_survives_against_normal_attacker() {
        let mut state = setup();
        // 2/2 first-strike blocker vs 3/3 normal attacker
        // Blocker deals damage first, but 2 < 3 so attacker survives,
        // then attacker hits back for 3 which kills the 2/2.
        // However, a 3/3 first-striker blocking a 3/3 should kill it
        // before taking damage.
        let attacker = add_creature(&mut state, PlayerId(0), "Ogre", 3, 3, vec![]);
        let fs_blocker = add_creature(
            &mut state,
            PlayerId(1),
            "Elite",
            3,
            3,
            vec![Keyword::FirstStrike],
        );
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        // 3/3 first-striker kills the 3/3 before it deals damage — survives and kills
        assert!(
            blockers.contains(&(fs_blocker, attacker)),
            "3/3 first-striker should block 3/3 (kills before taking damage)"
        );
    }

    #[test]
    fn double_strike_attacker_deals_double_damage() {
        let mut state = setup();
        // 2/2 double-striker attacks, 3/3 blocker: double strike deals 2+2=4 total,
        // which kills the 3/3. The 3/3 deals 3 back, killing the 2/2 in the normal
        // damage step. But in first-strike step: 2 damage < 3 toughness, so the 3/3
        // survives first strike, then in normal step both deal lethal. It's a trade.
        // The 3/3 DOES kill the 2/2, so kills=true. But survives=false (takes 4 total).
        let ds_attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Berserker",
            2,
            2,
            vec![Keyword::DoubleStrike],
        );
        let big_blocker = add_creature(&mut state, PlayerId(1), "Ogre", 3, 3, vec![]);
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[ds_attacker]);

        // The 3/3 should block the 2/2 double-striker — it kills the attacker
        // (even though the blocker also dies, it's a favorable trade: 3/3 > 2/2)
        assert!(
            blockers.contains(&(big_blocker, ds_attacker)),
            "3/3 should block 2/2 double-striker (kills it, favorable trade)"
        );
    }

    // --- Deathtouch + flying legality tests ---

    #[test]
    fn deathtouch_without_flying_cannot_block_flyer() {
        let mut state = setup();
        let flyer = add_creature(
            &mut state,
            PlayerId(0),
            "Dragon",
            4,
            4,
            vec![Keyword::Flying],
        );
        let _dt_ground = add_creature(
            &mut state,
            PlayerId(1),
            "Snake",
            1,
            1,
            vec![Keyword::Deathtouch],
        );
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[flyer]);

        // Ground deathtouch creature cannot block a flyer
        assert!(
            blockers.is_empty(),
            "Ground deathtouch creature should not block a flying attacker"
        );
    }

    #[test]
    fn deathtouch_with_reach_can_block_flyer() {
        let mut state = setup();
        let flyer = add_creature(
            &mut state,
            PlayerId(0),
            "Dragon",
            4,
            4,
            vec![Keyword::Flying],
        );
        let dt_reach = add_creature(
            &mut state,
            PlayerId(1),
            "Spider",
            1,
            1,
            vec![Keyword::Deathtouch, Keyword::Reach],
        );
        state.players[1].life = 20;

        let blockers = choose_blockers(&state, PlayerId(1), &[flyer]);

        // Deathtouch + reach can block and kill the flyer
        assert!(
            blockers.contains(&(dt_reach, flyer)),
            "Deathtouch creature with reach should block the flyer"
        );
    }

    #[test]
    fn skips_damage_reflection_blocker_at_low_life() {
        use engine::types::ability::{
            AbilityDefinition, AbilityKind, Effect, QuantityExpr, QuantityRef, TargetFilter,
            TriggerDefinition,
        };
        use engine::types::triggers::TriggerMode;

        let mut state = setup();
        state.players[1].life = 4; // P1 at low life

        // P0 attacks with a 4/4
        let attacker = add_creature(&mut state, PlayerId(0), "Rhino", 4, 4, vec![]);

        // P1 has a Jackal Pup (2/1 with damage-reflection trigger)
        let pup = add_creature(&mut state, PlayerId(1), "Jackal Pup", 2, 1, vec![]);
        let pup_trigger = TriggerDefinition::new(TriggerMode::DamageReceived)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    target: TargetFilter::Controller,
                    damage_source: None,
                    excess: None,
                },
            ))
            .valid_card(TargetFilter::SelfRef)
            .trigger_zones(vec![Zone::Battlefield]);
        state
            .objects
            .get_mut(&pup)
            .unwrap()
            .trigger_definitions
            .push(pup_trigger);

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        // Jackal Pup should NOT block the 4/4: taking 4 damage from the trigger
        // at 4 life would be lethal.
        assert!(
            !blockers.iter().any(|&(b, _)| b == pup),
            "Damage-reflection creature should not block when reflected damage is lethal"
        );
    }

    #[test]
    fn allows_damage_reflection_blocker_at_high_life() {
        use engine::types::ability::{
            AbilityDefinition, AbilityKind, Effect, QuantityExpr, QuantityRef, TargetFilter,
            TriggerDefinition,
        };
        use engine::types::triggers::TriggerMode;

        let mut state = setup();
        state.players[1].life = 20; // P1 at high life

        // P0 attacks with a 2/2
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);

        // P1 has a Jackal Pup (2/1 with damage-reflection)
        let pup = add_creature(&mut state, PlayerId(1), "Jackal Pup", 2, 1, vec![]);
        let pup_trigger = TriggerDefinition::new(TriggerMode::DamageReceived)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    target: TargetFilter::Controller,
                    damage_source: None,
                    excess: None,
                },
            ))
            .valid_card(TargetFilter::SelfRef)
            .trigger_zones(vec![Zone::Battlefield]);
        state
            .objects
            .get_mut(&pup)
            .unwrap()
            .trigger_definitions
            .push(pup_trigger);

        // P1 also has a normal 3/3 that can block favorably
        add_creature(&mut state, PlayerId(1), "Centaur", 3, 3, vec![]);

        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);

        // At high life, the Jackal Pup CAN kill the 2/2 attacker — priority > 0
        // (kills=true). But the Centaur is a better blocker (survives and kills).
        // The key point: the pup is NOT excluded from consideration at high life.
        assert!(
            !blockers.is_empty(),
            "Should have at least one blocker assigned"
        );
    }

    // ===== Hopeless-block fast-path (CR 509.1 + CR 704.5a) =====
    //
    // These tests verify `block_is_futile` correctly identifies positions
    // where no assignment saves the player, AND that futile boards return
    // before the per-blocker block search.

    #[test]
    fn futile_one_huge_trampler_vs_thousand_tokens_bails_before_block_search() {
        let mut state = setup();
        state.players[1].life = 20;

        // 1000 1/1 tokens — the Scute Swarm pathological board.
        for i in 0..1000 {
            add_creature(
                &mut state,
                PlayerId(1),
                &format!("Scute Token {i}"),
                1,
                1,
                vec![],
            );
        }
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Huge Trampler",
            1200,
            1200,
            vec![Keyword::Trample],
        );

        BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0));
        let blockers = choose_blockers(&state, PlayerId(1), &[trampler]);
        assert_eq!(
            BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0)),
            0,
            "futile board must return before the per-blocker block search"
        );
        // Trample residual = 1200 - 1000 = 200 >= 20 life → futile, must bail.
        assert!(
            blockers.is_empty(),
            "Must bail with empty assignment when trample-residual exceeds life; got {} assignments",
            blockers.len()
        );
    }

    #[test]
    fn futile_thousand_normal_attackers_vs_five_blockers_bails_before_block_search() {
        let mut state = setup();
        state.players[1].life = 20;

        // 5 blockers (1/1) — best case absorbs 5 chumps.
        for i in 0..5 {
            add_creature(
                &mut state,
                PlayerId(1),
                &format!("Blocker {i}"),
                1,
                1,
                vec![],
            );
        }
        // 1000 attackers (3/3 normal, no trample). Best chump absorbs 5*3 = 15
        // damage; residual = 1000*3 - 15 = 2985, which is >= 20 life → futile.
        let mut attacker_ids = Vec::with_capacity(1000);
        for i in 0..1000 {
            attacker_ids.push(add_creature(
                &mut state,
                PlayerId(0),
                &format!("Goblin {i}"),
                3,
                3,
                vec![],
            ));
        }

        BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0));
        let blockers = choose_blockers(&state, PlayerId(1), &attacker_ids);
        assert_eq!(
            BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0)),
            0,
            "futile board must return before the per-blocker block search"
        );
        assert!(
            blockers.is_empty(),
            "Must bail when chumping every blocker still leaves lethal residual; got {} assignments",
            blockers.len()
        );
    }

    /// CR 702.19b: lethal damage goes to the blocker first, so Wall of Roots
    /// soaks 5 of Colossal Dreadmaw's 6 and 1 tramples over a life total of 4.
    #[test]
    fn stabilize_survivable_trample_block_passes_futility_gate() {
        let mut state = setup();
        state.players[1].life = 4;
        let wall = add_creature(
            &mut state,
            PlayerId(1),
            "Wall of Roots",
            0,
            5,
            vec![Keyword::Defender],
        );
        let dreadmaw = add_creature(
            &mut state,
            PlayerId(0),
            "Colossal Dreadmaw",
            6,
            6,
            vec![Keyword::Trample],
        );

        assert_eq!(
            determine_block_objective(&state, PlayerId(1), &[dreadmaw], &AiProfile::default()),
            CombatObjective::Stabilize
        );
        BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0));
        let blockers = choose_blockers(&state, PlayerId(1), &[dreadmaw]);
        assert_eq!(blockers, vec![(wall, dreadmaw)]);
        assert_eq!(BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0)), 2);
    }

    #[test]
    fn block_is_futile_does_not_fire_when_normal_attacker_fully_absorbed() {
        let mut state = setup();
        state.players[1].life = 5;

        // life=5 vs 3 incoming is a non-futile Stabilize board, so the block search runs.
        add_creature(&mut state, PlayerId(1), "Wall", 0, 5, vec![]);
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);

        BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0));
        let blockers = choose_blockers(&state, PlayerId(1), &[attacker]);
        assert!(
            !blockers.is_empty(),
            "5/5 wall must block 3/3 bear; got empty assignment"
        );
        assert_eq!(
            BLOCK_SEARCH_EVALUATIONS.with(|c| c.replace(0)),
            2,
            "a Stabilize board that is not futile must reach the block search"
        );
    }

    /// CR 509.1 + CR 510.1c: `block_is_futile` must reserve the LARGEST-toughness
    /// blockers to soak tramplers and chump with the smallest, since chumping a
    /// non-trample attacker absorbs its full power regardless of the blocker's
    /// toughness. A survivable assignment here (chump the 1/1 with the 1/1, block
    /// the 5/5 trampler with the 10-toughness wall → 0 trample-through) must NOT
    /// be reported as futile. The bug reserved the SMALLEST blockers for trample,
    /// under-counting absorption and conceding survivable boards to lethal.
    #[test]
    fn block_is_futile_reserves_largest_blockers_for_trample() {
        let mut state = setup();
        state.players[1].life = 2;
        let wall = add_creature(&mut state, PlayerId(1), "Wall", 0, 10, vec![]);
        let small = add_creature(&mut state, PlayerId(1), "Small", 1, 1, vec![]);
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Trampler",
            5,
            5,
            vec![Keyword::Trample],
        );
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 1, 1, vec![]);
        assert!(
            !block_is_futile(&state, PlayerId(1), &[trampler, bear], &[wall, small]),
            "Wall absorbs the trampler and Small chumps the Bear (residual 0 < life 2); not futile"
        );
    }

    /// CR 509.1 + CR 510.1c: `block_is_futile` must not assume chumping every
    /// possible attacker maximizes absorption. Chumping a low-power attacker
    /// consumes a blocker that could have soaked more trample damage. Here the
    /// optimum is to gang-block the 6/6 trampler with BOTH 0/3 walls (absorb 6 →
    /// 0 tramples through) and take 1 from the unblocked 1/1: residual 1 == life,
    /// not > life, so the board is survivable and must NOT be reported futile.
    /// The bug forced `chump_count = min(chumpables, blockers)` (always chump the
    /// 1/1), leaving only one wall (toughness 3) for trample → 3 tramples through,
    /// wrongly conceding the game.
    #[test]
    fn block_is_futile_skips_chump_to_soak_more_trample() {
        let mut state = setup();
        state.players[1].life = 1;
        let wall_a = add_creature(&mut state, PlayerId(1), "WallA", 0, 3, vec![]);
        let wall_b = add_creature(&mut state, PlayerId(1), "WallB", 0, 3, vec![]);
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Trampler",
            6,
            6,
            vec![Keyword::Trample],
        );
        let goblin = add_creature(&mut state, PlayerId(0), "Goblin", 1, 1, vec![]);
        assert!(
            !block_is_futile(&state, PlayerId(1), &[trampler, goblin], &[wall_a, wall_b]),
            "both walls should soak the trampler (residual 1 == life) instead of chumping the 1/1"
        );
    }

    // ───────────────────────── #8 lifelink block correctness ─────────────────

    /// #8: a lifelinker must NOT attack into a pure loss (it dies, the blocker
    /// lives, no kill) just for the life swing. Discriminating: reverting the
    /// `(free_damage || favorable_trade || attacker_survives)` gate in
    /// `should_attack_given_objective` flips this — the old code attacked.
    #[test]
    fn lifelink_does_not_attack_into_pure_loss() {
        let mut state = setup();
        let lifelinker = add_creature(
            &mut state,
            PlayerId(0),
            "Vamp",
            2,
            2,
            vec![Keyword::Lifelink],
        );
        // 3/4 wall: kills the 2/2, survives (2 < 4). Pure loss.
        add_creature(&mut state, PlayerId(1), "Wall", 3, 4, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            !attacks.iter().any(|(id, _)| *id == lifelinker),
            "lifelinker must not be thrown into a pure-loss block for life gain"
        );
    }

    /// #8 guard (don't over-correct): a lifelinker that SURVIVES the block (2/5
    /// into a 3/3 — survives, deals 2, gains 2) should still attack. Confirms
    /// the gate only suppresses pure losses, not all lifelink swings.
    #[test]
    fn lifelink_still_attacks_when_surviving() {
        let mut state = setup();
        let lifelinker = add_creature(
            &mut state,
            PlayerId(0),
            "Vamp",
            2,
            5,
            vec![Keyword::Lifelink],
        );
        add_creature(&mut state, PlayerId(1), "Bear", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            attacks.iter().any(|(id, _)| *id == lifelinker),
            "a surviving lifelinker should still attack"
        );
    }

    // ───────────────────────── #6 commander trade avoidance ──────────────────

    /// #6: the AI must not trade its commander into an even block (both die),
    /// forcing commander tax — while a vanilla creature in the same spot SHOULD
    /// trade. Discriminating: removing the commander gate makes the commander
    /// attack (the 3/3-vs-3/3 is a `favorable_trade`).
    #[test]
    fn commander_does_not_trade_into_equal_block() {
        let mut state = setup();
        let commander = add_creature(&mut state, PlayerId(0), "General", 3, 3, vec![]);
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(1), "Blocker", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            !attacks.iter().any(|(id, _)| *id == commander),
            "commander must not trade into an equal block"
        );
        assert!(
            attacks.iter().any(|(id, _)| *id == bear),
            "a vanilla creature in the same spot should still trade"
        );
    }

    /// B1 regression: the commander must also be excluded from the desperation
    /// ALPHA-STRIKE fallback (which re-adds the whole candidate set). A swarm of
    /// bears still alpha-strikes; the commander stays home. Discriminating:
    /// reverting to `attacking_ids = candidates.clone()` re-adds the commander.
    #[test]
    fn commander_excluded_from_alpha_strike() {
        let mut state = setup();
        let commander = add_creature(&mut state, PlayerId(0), "General", 2, 2, vec![]);
        state.objects.get_mut(&commander).unwrap().is_commander = true;
        // Five 3/3 bears: enough excess unblocked power to justify the
        // alpha-strike even after the single 0/4 wall "blocks" one body.
        let mut bears = Vec::new();
        for _ in 0..5 {
            bears.push(add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]));
        }
        add_creature(&mut state, PlayerId(1), "Wall", 0, 4, vec![]);
        state.players[PlayerId(1).0 as usize].life = 10;
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            !attacks.iter().any(|(id, _)| *id == commander),
            "commander must be excluded from the alpha-strike swing"
        );
        assert!(
            bears.iter().any(|b| attacks.iter().any(|(id, _)| id == b)),
            "the bear swarm should still alpha-strike (the swing fires without the commander)"
        );
    }

    /// Production-path guard: the policy must promote a reducer-certified lethal
    /// alpha strike when the attacker count equals the defender's creature count,
    /// but only one defender can block the flyers. The engine-built
    /// `DeclareAttackers` payload is essential here: the witness replays this
    /// actual declaration and the chosen action is then accepted by the same
    /// reducer.
    ///
    /// CR 508.1 / CR 509.1 / CR 510.1b-c: three 1/1 flyers into one reach
    /// creature and two ground creatures at two life leave two unblocked damage.
    /// The equal raw counts must not reject this legal, lethal declaration before
    /// the witness checks actual block legality.
    #[test]
    fn reducer_certified_equal_count_flying_swarm_promotes_alpha() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let flyers: Vec<_> = (0..3)
            .map(|_| {
                scenario
                    .add_creature(PlayerId(0), "Flyer", 1, 1)
                    .flying()
                    .id()
            })
            .collect();
        scenario.add_creature(PlayerId(1), "Reach", 0, 2).reach();
        for _ in 0..2 {
            scenario.add_creature(PlayerId(1), "Ground", 0, 2);
        }
        scenario.with_life(PlayerId(1), 2);
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                (valid_attacker_ids.clone(), valid_attack_targets.clone())
            }
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let alpha_attacks: Vec<_> = flyers
            .iter()
            .copied()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        let result = adversarial_swarm_witness(
            runner.state(),
            PlayerId(0),
            &alpha_attacks,
            Deadline::none(),
        );
        let SwarmWitnessResult::Certified(witness) = result else {
            panic!("equal-count flying alpha must certify: {result:?}");
        };
        assert!(witness.is_lethal);
        assert_eq!(witness.resulting_life_loss, 2);
        assert!(witness.binds_declaration(runner.state(), &alpha_attacks));

        let attacks = choose_attackers_with_targets_with_profile(
            runner.state(),
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            Some(&valid_attacker_ids),
            Some(&valid_attack_targets),
            None,
        );
        assert_eq!(
            attacks, alpha_attacks,
            "only the engine Certified(lethal) witness may promote this hostile alpha strike"
        );
        runner
            .declare_attackers(&attacks)
            .expect("the policy's witness-backed DeclareAttackers action must be reducer-legal");
    }

    /// Phase 5 production-path guard: the policy must promote a reducer-certified
    /// lethal alpha strike even when the legacy creature-value comparison would
    /// reject it. The engine-built `DeclareAttackers` payload is essential here:
    /// the witness replays this actual declaration and the chosen action is then
    /// accepted by the same reducer.
    ///
    /// CR 508.1 / CR 509.1 / CR 510.1b-c: three 3/3s into one 5/5 at five
    /// life leave six life loss after the defender's best legal block. Each
    /// individual bear is a pure loss, and the old fallback's `6 > 7.5` gate
    /// would incorrectly decline the lethal attack.
    #[test]
    fn reducer_certified_swarm_lethal_overrides_legacy_trade_value_veto() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let bears: Vec<_> = (0..3)
            .map(|_| scenario.add_creature(PlayerId(0), "Bear", 3, 3).id())
            .collect();
        scenario.add_creature(PlayerId(1), "Giant", 5, 5);
        scenario.with_life(PlayerId(1), 5);
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                (valid_attacker_ids.clone(), valid_attack_targets.clone())
            }
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let alpha_attacks: Vec<_> = bears
            .iter()
            .copied()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        assert!(matches!(
            adversarial_swarm_witness(runner.state(), PlayerId(0), &alpha_attacks, Deadline::none()),
            SwarmWitnessResult::Certified(witness) if witness.is_lethal
        ));
        assert!(
            6.0 <= evaluate_creature(runner.state(), bears[0]),
            "fixture must defeat the retired unblocked-power-versus-sacrifice-value gate"
        );

        let attacks = choose_attackers_with_targets_with_profile(
            runner.state(),
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            Some(&valid_attacker_ids),
            Some(&valid_attack_targets),
            None,
        );
        assert_eq!(
            attacks, alpha_attacks,
            "only the engine Certified(lethal) witness may promote this hostile alpha strike"
        );
        runner
            .declare_attackers(&attacks)
            .expect("the policy's witness-backed DeclareAttackers action must be reducer-legal");
    }

    /// Issue #12273 production-path guard: the policy must promote a
    /// reducer-certified lethal alpha strike when two untapped first-strike
    /// creatures could block the same attacker.
    ///
    /// CR 509.1a / CR 510.1c / CR 510.4: Benalish Marshal ("Other creatures you
    /// control get +1/+1."), Elite Vanguard, Soldier of the Pantheon, Glorious
    /// Anthem ("Creatures you control get +1/+1.") and two textless 1/1 white
    /// Soldier token bodies attack for 18 into Archetype of Courage
    /// ("Creatures you control have first strike. …") and Mikaeus, the Lunarch
    /// with three +1/+1 counters, under Blind Obedience, at 3 life. Every legal
    /// block, including a double block that kills Benalish Marshal with first
    /// strike, leaves at least 10 damage.
    #[test]
    fn reducer_certified_swarm_lethal_through_two_first_strike_blockers() {
        let (mut runner, [marshal, vanguard, pantheon, token_a, token_b]) =
            crate::test_support::issue_12273_board();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                (valid_attacker_ids.clone(), valid_attack_targets.clone())
            }
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let alpha_attacks: Vec<_> = [marshal, vanguard, pantheon, token_a, token_b]
            .into_iter()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        let result = adversarial_swarm_witness(
            runner.state(),
            PlayerId(0),
            &alpha_attacks,
            Deadline::none(),
        );
        let SwarmWitnessResult::Certified(witness) = result else {
            panic!("the issue #12273 alpha strike must certify: {result:?}");
        };
        assert!(witness.is_lethal);
        assert!(witness.binds_declaration(runner.state(), &alpha_attacks));

        let attacks = choose_attackers_with_targets_with_profile(
            runner.state(),
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            Some(&valid_attacker_ids),
            Some(&valid_attack_targets),
            None,
        );
        assert_eq!(
            attacks, alpha_attacks,
            "only the engine Certified(lethal) witness may promote this hostile alpha strike"
        );
        runner
            .declare_attackers(&attacks)
            .expect("the policy's witness-backed DeclareAttackers action must be reducer-legal");
    }

    /// A mandatory commander must be part of the declaration before it is
    /// certified. This hostile commander has trample, so the complete action is
    /// indeterminate and the policy must not promote the optional bears.
    #[test]
    fn swarm_certificate_is_revoked_when_mandatory_union_changes_the_action() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let commander = scenario
            .add_creature(PlayerId(0), "Goaded Commander", 3, 3)
            .trample()
            .id();
        let bears: Vec<_> = (0..3)
            .map(|_| scenario.add_creature(PlayerId(0), "Bear", 3, 3).id())
            .collect();
        scenario.add_creature(PlayerId(1), "Giant", 5, 5);
        scenario.with_life(PlayerId(1), 5);
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&commander)
            .expect("fixture commander")
            .is_commander = true;
        runner
            .state_mut()
            .objects
            .get_mut(&commander)
            .expect("fixture commander")
            .goaded_by
            .insert(PlayerId(1));
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let complete_action: Vec<_> =
            std::iter::once((commander, AttackTarget::Player(PlayerId(1))))
                .chain(
                    bears
                        .iter()
                        .copied()
                        .map(|id| (id, AttackTarget::Player(PlayerId(1)))),
                )
                .collect();
        assert!(matches!(
            adversarial_swarm_witness(
                runner.state(),
                PlayerId(0),
                &complete_action,
                Deadline::none()
            ),
            SwarmWitnessResult::Indeterminate(
                engine::ai_support::SwarmWitnessIndeterminate::DamageChoice
            )
        ));

        assert_eq!(
            choose_attackers_with_targets_with_profile(
                runner.state(),
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                Some(&valid_attacker_ids),
                Some(&valid_attack_targets),
                None,
            ),
            vec![(commander, AttackTarget::Player(PlayerId(1)))],
            "the mandatory attacker remains legal, but an indeterminate complete declaration must not promote optional bears"
        );
    }

    /// A lethal certificate must bypass crackback pruning. Holding back one
    /// bear would make the future swing survivable, but it would no longer be
    /// the exact declaration that the engine replayed.
    #[test]
    fn swarm_certificate_is_not_pruned_for_crackback() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let bears: Vec<_> = (0..3)
            .map(|_| scenario.add_creature(PlayerId(0), "Bear", 3, 3).id())
            .collect();
        scenario.add_creature(PlayerId(1), "Giant", 5, 5);
        scenario.with_life(PlayerId(0), 5);
        scenario.with_life(PlayerId(1), 5);
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let certified_attacks: Vec<_> = bears
            .iter()
            .copied()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        assert!(matches!(
            adversarial_swarm_witness(runner.state(), PlayerId(0), &certified_attacks, Deadline::none()),
            SwarmWitnessResult::Certified(witness) if witness.is_lethal
        ));
        assert!(
            crackback_damage(runner.state(), PlayerId(0), &[PlayerId(1)], &bears, None) >= 5,
            "fixture must activate the crackback-pruning branch"
        );

        assert_eq!(
            choose_attackers_with_targets_with_profile(
                runner.state(),
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                Some(&valid_attacker_ids),
                Some(&valid_attack_targets),
                None,
            ),
            certified_attacks,
            "crackback must not remove an attacker from a certified declaration"
        );
    }

    /// Player-target binding is part of the certificate. Double strike makes
    /// this exact declaration reducer-lethal even though its raw power is below
    /// the opponent's life, so the redirect helper would otherwise divert it to
    /// a planeswalker. The certified player attack must be returned unchanged.
    #[test]
    fn swarm_certificate_keeps_its_player_targets_despite_planeswalker_redirect() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let bears: Vec<_> = (0..3)
            .map(|_| {
                scenario
                    .add_creature(PlayerId(0), "Double-strike Bear", 3, 3)
                    .double_strike()
                    .id()
            })
            .collect();
        scenario.add_creature(PlayerId(1), "Giant", 7, 7);
        scenario.with_life(PlayerId(1), 10);
        let mut runner = scenario.build();
        let planeswalker = add_planeswalker(runner.state_mut(), PlayerId(1), 3);
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        assert!(valid_attack_targets.contains(&AttackTarget::Planeswalker(planeswalker)));
        let certified_attacks: Vec<_> = bears
            .iter()
            .copied()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        assert!(matches!(
            adversarial_swarm_witness(runner.state(), PlayerId(0), &certified_attacks, Deadline::none()),
            SwarmWitnessResult::Certified(witness)
                if witness.is_lethal && witness.resulting_life_loss == 12
        ));
        assert!(
            bears
                .iter()
                .filter_map(|id| runner.state().objects.get(id)?.power(Reader::Outside))
                .sum::<i32>()
                < runner.state().players[PlayerId(1).0 as usize].life,
            "the redirect path must remain live for this exact certified declaration"
        );
        let redirected = redirect_attackers_to_planeswalker(
            runner.state(),
            &bears,
            Some(&valid_attack_targets),
            CombatObjective::PreserveAdvantage,
            PlayerId(1),
            runner.state().players[PlayerId(1).0 as usize].life,
            &HashMap::new(),
        );
        assert!(
            redirected
                .iter()
                .any(|(_, target)| *target == AttackTarget::Planeswalker(planeswalker)),
            "the redirect transform must mutate this exact certified declaration"
        );
        assert_ne!(
            redirected, certified_attacks,
            "revert guard: post-certificate redirection would invalidate the certificate"
        );

        assert_eq!(
            choose_attackers_with_targets_with_profile(
                runner.state(),
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                Some(&valid_attacker_ids),
                Some(&valid_attack_targets),
                None,
            ),
            certified_attacks,
            "planeswalker redirection must not mutate the certified player-target declaration"
        );
    }

    /// Companion fail-closed guard: the same hostile board must not attack when
    /// a trample attacker makes the witness indeterminate due to damage-assignment
    /// choice. This proves the policy consumes the typed engine fact rather than
    /// independently treating raw excess power as forced lethal.
    #[test]
    fn swarm_alpha_abstains_when_engine_witness_is_indeterminate() {
        let mut scenario = engine::game::scenario::GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let trampler = scenario
            .add_creature(PlayerId(0), "Trampling Bear", 3, 3)
            .trample()
            .id();
        let bears = [
            trampler,
            scenario.add_creature(PlayerId(0), "Bear", 3, 3).id(),
            scenario.add_creature(PlayerId(0), "Bear", 3, 3).id(),
        ];
        scenario.add_creature(PlayerId(1), "Giant", 5, 5);
        scenario.with_life(PlayerId(1), 5);
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let alpha_attacks: Vec<_> = bears
            .iter()
            .copied()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        assert!(matches!(
            adversarial_swarm_witness(
                runner.state(),
                PlayerId(0),
                &alpha_attacks,
                Deadline::none()
            ),
            SwarmWitnessResult::Indeterminate(
                engine::ai_support::SwarmWitnessIndeterminate::DamageChoice
            )
        ));

        assert!(
            choose_attackers_with_targets_with_profile(
                runner.state(),
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                Some(&valid_attacker_ids),
                Some(&valid_attack_targets),
                None,
            )
            .is_empty(),
            "without a Certified(lethal) engine witness, the hostile alpha strike must abstain"
        );
    }

    /// CR 101.2 + CR 104.2a + CR 704.5a: the policy never promotes an alpha strike
    /// on an engine witness that an effect keeping the defending player in the game
    /// makes non-lethal.
    ///
    /// Two Boggart Brutes ("Menace (This creature can't be blocked except by two
    /// or more creatures.)") into P1 at 3 life, who controls Platinum Angel
    /// ("Flying / You can't lose the game and your opponents can't win the
    /// game.") with and without Grizzly Bears. Every legal declaration (CR 702.111b)
    /// leaves P1 at 0 or less life, but the Angel survives each one, so P1 is
    /// still in the game. With the Bears, the Angel and the Bears can double-block
    /// one Brute, which makes this alpha strike hostile, so without a lethal
    /// witness the policy abstains. Without the Bears no legal block exists, so
    /// attacking with both Brutes is a sound non-lethal play the cards do not
    /// decide; only the witness is asserted there. Paired positive: Hill Giant in
    /// place of the Angel, where every declaration ends the game.
    #[test]
    fn swarm_alpha_abstains_when_platinum_angel_keeps_the_defending_player_in_the_game() {
        use engine::types::zones::Zone;

        let db = crate::test_support::shared_integration_card_db();
        for (defender, with_bears) in [
            ("Platinum Angel", true),
            ("Platinum Angel", false),
            ("Hill Giant", true),
        ] {
            let mut scenario = engine::game::scenario::GameScenario::new();
            scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
            let first = scenario.add_real_card(PlayerId(0), "Boggart Brute", Zone::Battlefield, db);
            let second =
                scenario.add_real_card(PlayerId(0), "Boggart Brute", Zone::Battlefield, db);
            scenario.add_real_card(PlayerId(1), defender, Zone::Battlefield, db);
            if with_bears {
                scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Battlefield, db);
            }
            scenario.with_life(PlayerId(1), 3);
            let mut runner = scenario.build();
            runner.advance_to_combat();

            let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
                WaitingFor::DeclareAttackers {
                    valid_attacker_ids,
                    valid_attack_targets,
                    ..
                } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
                other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
            };
            let alpha_attacks: Vec<_> = [first, second]
                .into_iter()
                .map(|id| (id, AttackTarget::Player(PlayerId(1))))
                .collect();
            let witness = adversarial_swarm_witness(
                runner.state(),
                PlayerId(0),
                &alpha_attacks,
                Deadline::none(),
            );
            let lethal = matches!(witness, SwarmWitnessResult::Certified(ref w) if w.is_lethal);
            let chosen = || {
                choose_attackers_with_targets_with_profile(
                    runner.state(),
                    PlayerId(0),
                    &AiProfile::default(),
                    CombatLookahead::Disabled,
                    Some(&valid_attacker_ids),
                    Some(&valid_attack_targets),
                    None,
                )
            };
            if defender == "Platinum Angel" {
                assert!(
                    !lethal,
                    "Platinum Angel keeps P1 in the game (with Grizzly Bears: {with_bears}): \
                     {witness:?}"
                );
                if with_bears {
                    assert!(
                        chosen().is_empty(),
                        "without a Certified(lethal) engine witness, the hostile alpha strike \
                         into Platinum Angel must abstain"
                    );
                }
            } else {
                assert!(lethal, "every declaration ends the game: {witness:?}");
                assert_eq!(
                    chosen(),
                    alpha_attacks,
                    "the engine Certified(lethal) witness promotes the alpha strike"
                );
            }
        }
    }

    /// The policy hands its search deadline to the engine swarm witness, and
    /// `deterministic_choice_with_deadline`'s `DeclareAttackers` arm hands its own
    /// to the policy: an expired deadline stops the witness, so the issue #12273
    /// alpha strike is not promoted, while no deadline still promotes it.
    ///
    /// Issue #12273's board (`test_support::issue_12273_board`): Benalish Marshal
    /// ("Other creatures you control get +1/+1."), Glorious Anthem ("Creatures you
    /// control get +1/+1.") and three more attackers into Archetype of Courage
    /// ("Creatures you control have first strike. …") and Mikaeus, the Lunarch at 3
    /// life; every legal block leaves at least 10 damage.
    #[test]
    fn swarm_witness_honors_the_search_deadline_on_the_attack_paths() {
        let (runner, [marshal, vanguard, pantheon, token_a, token_b]) =
            crate::test_support::issue_12273_board();
        let alpha_attacks: Vec<_> = [marshal, vanguard, pantheon, token_a, token_b]
            .into_iter()
            .map(|id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let choose = |search_deadline: Deadline| {
            choose_attackers_with_targets_with_profile_and_deadline(
                runner.state(),
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                None,
                AttackTargetingContext {
                    valid_attacker_ids: Some(&valid_attacker_ids),
                    valid_attack_targets: Some(&valid_attack_targets),
                    valid_attack_targets_by_attacker: None,
                    comparison_deadline: Some(Deadline::none()),
                    search_deadline,
                },
            )
        };
        assert_eq!(
            choose(Deadline::none()),
            alpha_attacks,
            "reach guard: with no deadline the witness certifies the alpha strike"
        );
        assert_ne!(
            choose(Deadline::after(0)),
            alpha_attacks,
            "an expired search deadline must stop the witness before it certifies"
        );

        let config = crate::config::AiConfig::default();
        let alpha_action = Some(GameAction::DeclareAttackers {
            attacks: alpha_attacks.clone(),
            bands: vec![],
        });
        assert_eq!(
            crate::search::deterministic_choice(runner.state(), PlayerId(0), &config, &[], None),
            alpha_action,
            "reach guard: with no context the arm runs the witness with no deadline"
        );
        assert_ne!(
            crate::search::deterministic_choice_with_deadline(
                runner.state(),
                PlayerId(0),
                &config,
                &[],
                None,
                Deadline::after(0),
            ),
            alpha_action,
            "the arm must hand its expired search deadline to the witness"
        );
    }

    // ───────────────────────── #5 attacking planeswalkers ────────────────────

    /// #5: with no lethal/near-lethal at the face, redirect the FEWEST large
    /// attackers needed to kill the opp planeswalker (largest-power-first),
    /// leaving the rest on the player. PW + targets derived from the engine.
    #[test]
    fn redirects_fewest_bodies_to_planeswalker() {
        let mut state = setup();
        let big = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
        let small_a = add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        let small_b = add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 3);
        let targets = valid_targets(&state);

        let attacks = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            Some(&targets),
            None,
        );

        // The lone 5/5 (>= loyalty 3) goes at the planeswalker; the 2/2s at the player.
        assert_eq!(
            attacks.iter().find(|(id, _)| *id == big).map(|(_, t)| *t),
            Some(AttackTarget::Planeswalker(pw)),
            "the fewest-bodies killing subset (the 5/5) should hit the planeswalker"
        );
        for cub in [small_a, small_b] {
            assert_eq!(
                attacks.iter().find(|(id, _)| *id == cub).map(|(_, t)| *t),
                Some(AttackTarget::Player(PlayerId(1))),
                "spare attackers stay on the player"
            );
        }
    }

    /// #5 guard: if the swing can't KILL the planeswalker, don't dribble — send
    /// everyone at the player.
    #[test]
    fn does_not_redirect_when_cannot_kill_pw() {
        let mut state = setup();
        add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 6); // 4 total power < 6 loyalty
        let targets = valid_targets(&state);

        let attacks = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            Some(&targets),
            None,
        );
        assert!(
            attacks
                .iter()
                .all(|(_, t)| matches!(t, AttackTarget::Player(_))),
            "can't-kill planeswalker → no dribble, all at player"
        );
    }

    /// Gives `pw` a loyalty ability with cost `amount` (draw a card effect).
    fn add_loyalty_ability(state: &mut GameState, pw: ObjectId, amount: i32) {
        use engine::types::ability::{AbilityCost, AbilityDefinition, AbilityKind, QuantityExpr};
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        ability.cost = Some(AbilityCost::Loyalty { amount });
        Arc::make_mut(&mut state.objects.get_mut(&pw).unwrap().abilities).push(ability);
    }

    fn attack_target_of(
        attacks: &[(ObjectId, AttackTarget)],
        id: ObjectId,
    ) -> Option<AttackTarget> {
        attacks.iter().find(|(a, _)| *a == id).map(|(_, t)| *t)
    }

    fn declare_attacks(state: &GameState) -> Vec<(ObjectId, AttackTarget)> {
        let targets = valid_targets(state);
        choose_attackers_with_targets_with_profile(
            state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            Some(&targets),
            None,
        )
    }

    /// The reported bug: a lone 2/2 that kills a 2-loyalty planeswalker attacks
    /// it rather than the face when there is no race and no blocker.
    #[test]
    fn lone_attacker_kills_planeswalker_when_no_race() {
        let mut state = setup();
        let cub = add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 2);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, cub),
            Some(AttackTarget::Planeswalker(pw))
        );
    }

    /// A lone attacker that cannot kill the planeswalker still goes face (no dribble).
    #[test]
    fn lone_attacker_that_cannot_kill_planeswalker_goes_face() {
        let mut state = setup();
        let cub = add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 4);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, cub),
            Some(AttackTarget::Player(PlayerId(1)))
        );
    }

    /// F3 reach: AI P0 attacks with Flying Men while P1 controls the printed
    /// Jace Beleren at 1 loyalty. With a P1-owned Sanctum Lurker, Jace is
    /// exempt from CR 704.5i's zero-loyalty SBA (controller scope per CR 109.5,
    /// CR 704.3), so 1 damage only removes its last loyalty counter (CR 120.3c)
    /// and it survives at 0: sending attackers at it for a kill wastes the
    /// swing, so the redirect must leave every attacker on the player. With no
    /// Lurker or a P0-owned Lurker, P1's Jace is not exempt and is chosen as
    /// the kill (CR 508.1b).
    ///
    /// Printed Jace Beleren parsed from verbatim Oracle text models the
    /// reach's 1-loyalty Jace planeswalker; the Jace token created by Lurker's
    /// "empower Jace 1" draws its abilities from the engine registry
    /// `jace_token_abilities`, not printed Oracle text. Grizzly Bears is a real
    /// printed vanilla creature with no Oracle text, used tapped as board-power
    /// context so the objective stays `PreserveAdvantage` rather than `Race`:
    /// without it the Race guard would suppress the one-attacker redirect even
    /// at base head, masking the revert. Revert guard: at base head the
    /// P1-owned-Lurker leg sends Flying Men at Jace because `loyalty 1 <=
    /// damage 1` and the objective is `PreserveAdvantage`.
    #[test]
    fn protected_planeswalker_is_not_picked_as_a_kill_target() {
        const SANCTUM_LURKER_ORACLE: &str = "When this creature enters, empower Jace 1.\n\
Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.\n\
Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to each opponent and you gain 1 life.\"";
        const JACE_BELEREN_ORACLE: &str = "[+2]: Each player draws a card.\n\
[\u{2212}1]: Target player draws a card.\n\
[\u{2212}10]: Target player mills twenty cards.";

        for lurker_owner in [None, Some(PlayerId(1)), Some(PlayerId(0))] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
            let flying_men = scenario
                .add_creature_from_oracle(PlayerId(0), "Flying Men", 1, 1, "Flying")
                .id();
            let bear = scenario
                .add_creature(PlayerId(0), "Grizzly Bears", 2, 2)
                .id();
            let jace = scenario
                .add_planeswalker_from_oracle(
                    PlayerId(1),
                    "Jace Beleren",
                    "Jace",
                    1,
                    JACE_BELEREN_ORACLE,
                )
                .id();
            let lurker = lurker_owner.map(|owner| {
                scenario
                    .add_creature_from_oracle(owner, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
                    .id()
            });
            let mut runner = scenario.build();
            runner.state_mut().objects.get_mut(&bear).unwrap().tapped = true;
            if lurker_owner == Some(PlayerId(0)) {
                runner
                    .state_mut()
                    .objects
                    .get_mut(&lurker.expect("P0 Lurker exists when requested"))
                    .unwrap()
                    .tapped = true;
            }
            engine::game::layers::evaluate_layers(runner.state_mut());

            let state = runner.state();
            let targets = valid_targets(state);
            assert!(
                targets.contains(&AttackTarget::Planeswalker(jace)),
                "CR 508.1b: the engine still offers the protected planeswalker as a legal attack target"
            );
            let attacks = choose_attackers_with_targets_with_profile(
                state,
                PlayerId(0),
                &AiProfile::default(),
                CombatLookahead::Disabled,
                None,
                Some(&targets),
                None,
            );
            let expected = if lurker_owner == Some(PlayerId(1)) {
                AttackTarget::Player(PlayerId(1))
            } else {
                AttackTarget::Planeswalker(jace)
            };
            assert_eq!(
                attack_target_of(&attacks, flying_men),
                Some(expected),
                "lurker_owner={lurker_owner:?}: Flying Men must be declared and target {expected:?}"
            );
            if lurker_owner == Some(PlayerId(1)) {
                assert!(
                    attacks
                        .iter()
                        .all(|(_, target)| *target == AttackTarget::Player(PlayerId(1))),
                    "protected Jace must not be picked as a kill target by any attacker: {attacks:?}"
                );
            }
        }
    }

    /// Emptying the face is still refused while racing: the opponent has a board
    /// that outpaces ours, so the objective is `Race`.
    #[test]
    fn lone_attacker_stays_on_face_during_race() {
        let mut state = setup();
        let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 3);
        let targets = valid_targets(&state);
        let redirected = redirect_attackers_to_planeswalker(
            &state,
            &[ogre],
            Some(&targets),
            CombatObjective::Race,
            PlayerId(1),
            20,
            &HashMap::from([(ogre, Some(5))]),
        );
        assert_eq!(
            redirected,
            vec![(ogre, AttackTarget::Player(PlayerId(1)))],
            "a real race keeps every attacker on the face"
        );
    }

    /// A fully blocked attacker deals no connecting damage, so it is not part of
    /// the race: when every *damaging* attacker would be needed for the kill, the
    /// Race guard still keeps the swing on the face.
    #[test]
    fn race_guard_ignores_fully_blocked_attackers() {
        let mut state = setup();
        let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
        let walled = add_creature(&mut state, PlayerId(0), "Walled", 2, 2, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 3);
        let targets = valid_targets(&state);
        let redirected = redirect_attackers_to_planeswalker(
            &state,
            &[ogre, walled],
            Some(&targets),
            CombatObjective::Race,
            PlayerId(1),
            20,
            &HashMap::from([(ogre, Some(5)), (walled, Some(0))]),
        );
        assert_eq!(
            redirected,
            vec![
                (ogre, AttackTarget::Player(PlayerId(1))),
                (walled, AttackTarget::Player(PlayerId(1)))
            ],
            "the only damaging attacker stays on the face while racing"
        );
    }

    /// PushLethal never redirects, even when the attacker could kill the planeswalker.
    #[test]
    fn push_lethal_never_redirects_to_planeswalker() {
        let mut state = setup();
        let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 3);
        let targets = valid_targets(&state);
        let redirected = redirect_attackers_to_planeswalker(
            &state,
            &[ogre],
            Some(&targets),
            CombatObjective::PushLethal,
            PlayerId(1),
            20,
            &HashMap::from([(ogre, Some(5))]),
        );
        assert_eq!(redirected, vec![(ogre, AttackTarget::Player(PlayerId(1)))]);
    }

    /// With two equal-loyalty killable planeswalkers, the one with live abilities
    /// is chosen over a bare one in either insertion order, so neither the
    /// positional nor the tie-break order can stand in for the threat score.
    #[test]
    fn picks_more_threatening_planeswalker_over_higher_loyalty() {
        for engine_first in [true, false] {
            let mut state = setup();
            let ogre = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
            let (engine_pw, _bare) = if engine_first {
                let e = add_planeswalker(&mut state, PlayerId(1), 3);
                (e, add_planeswalker(&mut state, PlayerId(1), 3))
            } else {
                let b = add_planeswalker(&mut state, PlayerId(1), 3);
                (add_planeswalker(&mut state, PlayerId(1), 3), b)
            };
            add_loyalty_ability(&mut state, engine_pw, 1);
            add_loyalty_ability(&mut state, engine_pw, -2);
            let attacks = declare_attacks(&state);
            assert_eq!(
                attack_target_of(&attacks, ogre),
                Some(AttackTarget::Planeswalker(engine_pw)),
                "engine_first={engine_first}"
            );
        }
    }

    /// Race guard counts damaging attackers: a fully blocked attacker deals no
    /// damage, so redirecting the only connecting attacker would leave the face
    /// with zero expected damage and must be refused while racing.
    #[test]
    fn race_keeps_only_connecting_attacker_on_face_despite_blocked_attacker() {
        let mut state = setup();
        let ground = add_creature(&mut state, PlayerId(0), "Ground", 4, 4, vec![]);
        let flyer = add_creature(&mut state, PlayerId(0), "Flyer", 2, 2, vec![]);
        add_planeswalker(&mut state, PlayerId(1), 2);
        let targets = valid_targets(&state);
        let redirected = redirect_attackers_to_planeswalker(
            &state,
            &[ground, flyer],
            Some(&targets),
            CombatObjective::Race,
            PlayerId(1),
            20,
            &HashMap::from([(ground, Some(0)), (flyer, Some(2))]),
        );
        assert_eq!(
            redirected,
            vec![
                (ground, AttackTarget::Player(PlayerId(1))),
                (flyer, AttackTarget::Player(PlayerId(1)))
            ]
        );
    }

    /// While racing, a kill that would empty the face is dropped before
    /// planeswalkers are ranked, so a cheaper kill of another planeswalker wins
    /// even when the face-emptying one is more threatening (either order).
    #[test]
    fn race_prefers_cheaper_kill_over_more_threatening_face_emptying_kill() {
        for threatening_first in [true, false] {
            let mut state = setup();
            let big = add_creature(&mut state, PlayerId(0), "Big", 3, 3, vec![]);
            let small = add_creature(&mut state, PlayerId(0), "Small", 2, 2, vec![]);
            let (threatening, cheap) = if threatening_first {
                let t = add_planeswalker(&mut state, PlayerId(1), 5);
                (t, add_planeswalker(&mut state, PlayerId(1), 3))
            } else {
                let c = add_planeswalker(&mut state, PlayerId(1), 3);
                (add_planeswalker(&mut state, PlayerId(1), 5), c)
            };
            add_loyalty_ability(&mut state, threatening, 1);
            add_loyalty_ability(&mut state, threatening, -2);
            let targets = valid_targets(&state);
            let redirected = redirect_attackers_to_planeswalker(
                &state,
                &[big, small],
                Some(&targets),
                CombatObjective::Race,
                PlayerId(1),
                20,
                &HashMap::from([(big, Some(3)), (small, Some(2))]),
            );
            assert_eq!(
                redirected,
                vec![
                    (big, AttackTarget::Planeswalker(cheap)),
                    (small, AttackTarget::Player(PlayerId(1)))
                ],
                "threatening_first={threatening_first}"
            );
        }
    }

    /// CR 509.1b + CR 702.19b: the defender chooses the blocker group within a
    /// "can't be blocked by more than one creature" cap, so the high-toughness
    /// blocker (not the first eligible one) bounds the trample damage through.
    #[test]
    fn capped_trampler_assumes_defenders_best_single_blocker() {
        use engine::types::ability::StaticDefinition;
        let mut state = setup();
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Rhino",
            5,
            5,
            vec![Keyword::Trample],
        );
        state
            .objects
            .get_mut(&trampler)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
                max: 1,
            }));
        add_creature(&mut state, PlayerId(1), "Chump", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Wall", 0, 5, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 4);
        let attacks = declare_attacks(&state);
        assert_ne!(
            attack_target_of(&attacks, trampler),
            Some(AttackTarget::Planeswalker(pw)),
            "a 0/5 wall absorbs all 5 trample damage, so the kill is not assured"
        );
    }

    /// CR 702.19b: damage already marked on a blocker lowers what it absorbs, so
    /// the defender's best single blocker is the undamaged 0/5, not the 0/6 with
    /// 5 damage marked.
    #[test]
    fn capped_trampler_ranks_blockers_by_remaining_lethal_damage() {
        use engine::types::ability::StaticDefinition;
        let mut state = setup();
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Rhino",
            5,
            5,
            vec![Keyword::Trample],
        );
        state
            .objects
            .get_mut(&trampler)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
                max: 1,
            }));
        let damaged = add_creature(&mut state, PlayerId(1), "Damaged Wall", 0, 6, vec![]);
        state
            .objects
            .get_mut(&damaged)
            .unwrap()
            .set_damage_marked(5);
        add_creature(&mut state, PlayerId(1), "Wall", 0, 5, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 4);
        let attacks = declare_attacks(&state);
        assert_ne!(
            attack_target_of(&attacks, trampler),
            Some(AttackTarget::Planeswalker(pw)),
            "the undamaged 0/5 absorbs all 5 trample damage, so the kill is not assured"
        );
    }

    /// CR 509.1b: "can't be blocked by more than one creature" on a menace
    /// attacker leaves no legal block, so its damage connects and kills the
    /// planeswalker even against two potential blockers.
    #[test]
    fn contradictory_block_bounds_leave_attacker_unblocked() {
        use engine::types::ability::StaticDefinition;
        let mut state = setup();
        let brute = add_creature(
            &mut state,
            PlayerId(0),
            "Brute",
            3,
            3,
            vec![Keyword::Menace],
        );
        state
            .objects
            .get_mut(&brute)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
                max: 1,
            }));
        add_creature(&mut state, PlayerId(1), "Chump A", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Chump B", 1, 1, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 3);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, brute),
            Some(AttackTarget::Planeswalker(pw))
        );
    }

    /// A planeswalker the swing cannot kill is never chosen over one it can.
    #[test]
    fn skips_unkillable_planeswalker_for_killable_one() {
        let mut state = setup();
        let cub = add_creature(&mut state, PlayerId(0), "Cub", 2, 2, vec![]);
        let big = add_planeswalker(&mut state, PlayerId(1), 6);
        add_loyalty_ability(&mut state, big, 1);
        let small = add_planeswalker(&mut state, PlayerId(1), 2);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, cub),
            Some(AttackTarget::Planeswalker(small))
        );
    }

    /// A blocker that stops the lone, profitable attacker removes its damage
    /// from the kill budget, so the planeswalker is not targeted.
    #[test]
    fn blocked_attacker_does_not_count_toward_planeswalker_kill() {
        let mut state = setup();
        let brute = add_creature(&mut state, PlayerId(0), "Brute", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Chump", 1, 1, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 4);
        let attacks = declare_attacks(&state);
        let target = attack_target_of(&attacks, brute);
        assert!(target.is_some(), "the attacker must be declared");
        assert_ne!(target, Some(AttackTarget::Planeswalker(pw)));
    }

    /// CR 702.111b: a single blocker cannot block a menace attacker, so its
    /// damage still connects and kills the planeswalker.
    #[test]
    fn menace_attacker_unblockable_by_lone_blocker_kills_planeswalker() {
        let mut state = setup();
        let menace = add_creature(
            &mut state,
            PlayerId(0),
            "Raider",
            3,
            3,
            vec![Keyword::Menace],
        );
        add_creature(&mut state, PlayerId(1), "Chump", 1, 1, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 3);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, menace),
            Some(AttackTarget::Planeswalker(pw))
        );
    }

    /// CR 702.19b: trample excess over a chump blocker still reaches the
    /// planeswalker, so the trampler's connecting damage counts toward the kill.
    #[test]
    fn trample_excess_counts_toward_planeswalker_kill() {
        let mut state = setup();
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Rhino",
            5,
            5,
            vec![Keyword::Trample],
        );
        add_creature(&mut state, PlayerId(1), "Chump", 0, 1, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 4);
        let attacks = declare_attacks(&state);
        assert_eq!(
            attack_target_of(&attacks, trampler),
            Some(AttackTarget::Planeswalker(pw))
        );
    }

    /// CR 702.19b + CR 702.2c: the planeswalker forecast ranks blockers by the engine's combat
    /// assignment minimum, which deathtouch caps at 1 without raising it. War Mammoth
    /// ("Trample") with deathtouch from Archetype of Finality can't be blocked by more than one
    /// creature (Familiar Ground). Under the defender's Zilortha, Strength Incarnate, an
    /// undamaged Yoked Ox (0/4) is owed nothing, while Zilortha is owed 1. The defender blocks
    /// with Zilortha and holds the Mammoth to 2, short of the 3-loyalty planeswalker, so the
    /// Mammoth goes face. The CR 120.4a excess reading (`lethal_damage_needed`) is 1 for both
    /// from a deathtouch source; ranking by it tied them, forecast the Ox block, 3 through, and
    /// a kill.
    #[test]
    fn deathtouch_trample_forecast_ranks_a_zero_power_blocker_last() {
        const ZILORTHA: &str = "Trample\nLethal damage dealt to creatures you control is \
             determined by their power rather than their toughness.";
        const ARCHETYPE_OF_FINALITY: &str = "Creatures you control have deathtouch.\nCreatures \
             your opponents control lose deathtouch and can't have or gain deathtouch.";
        const FAMILIAR_GROUND: &str =
            "Each creature you control can't be blocked by more than one creature.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        scenario
            .add_creature(PlayerId(0), "Archetype of Finality", 2, 3)
            .from_oracle_text(ARCHETYPE_OF_FINALITY);
        scenario.add_enchantment_from_oracle(PlayerId(0), "Familiar Ground", FAMILIAR_GROUND);
        let mammoth = scenario
            .add_creature(PlayerId(0), "War Mammoth", 3, 3)
            .from_oracle_text_with_keywords(&["Trample"], "Trample")
            .id();
        // Craw Wurm, a textless 6/4, puts P0 ahead on board, so the objective is not a race (a
        // race would refuse a kill that takes every connecting attacker).
        scenario.add_creature(PlayerId(0), "Craw Wurm", 6, 4);
        let ox = scenario.add_creature(PlayerId(1), "Yoked Ox", 0, 4).id();
        let zilortha = scenario
            .add_creature(PlayerId(1), "Zilortha, Strength Incarnate", 7, 3)
            .as_legendary()
            .from_oracle_text_with_keywords(&["Trample"], ZILORTHA)
            .id();
        let mut runner = scenario.build();
        let pw = add_planeswalker(runner.state_mut(), PlayerId(1), 3);
        runner.advance_to_combat();

        let (valid_attacker_ids, valid_attack_targets) = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                ..
            } => (valid_attacker_ids.clone(), valid_attack_targets.clone()),
            other => panic!("fixture must reach DeclareAttackers, got {other:?}"),
        };
        let state = runner.state();
        assert!(valid_attack_targets.contains(&AttackTarget::Planeswalker(pw)));
        // Reach guards: the Mammoth has deathtouch and trample, one blocker at most, and the
        // engine's lethal minimum is 0 for the Ox and 1 for Zilortha.
        let mammoth_obj = &state.objects[&mammoth];
        assert!(mammoth_obj.has_keyword(&Keyword::Deathtouch));
        assert!(mammoth_obj.has_keyword(&Keyword::Trample));
        assert_eq!(
            engine::game::combat::max_blockers_allowed(state, mammoth),
            Some(1)
        );
        let minimum = |blocker| {
            engine::game::lethal_damage::combat_lethal_damage_remaining(
                state,
                blocker,
                true,
                engine::game::lethal_damage::AssignedThisStep::default(),
            )
        };
        assert_eq!((minimum(ox), minimum(zilortha)), (0, 1));
        // The excess reading ties them, so only the assignment minimum orders them.
        assert_eq!(
            (
                engine::game::combat_damage::lethal_damage_needed(state, ox, true),
                engine::game::combat_damage::lethal_damage_needed(state, zilortha, true),
            ),
            (1, 1)
        );
        assert_eq!(
            engine::game::combat_damage::combat_damage_to_defender(state, mammoth, &[zilortha]),
            Some(2)
        );

        let attacks = choose_attackers_with_targets_with_profile(
            state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            Some(&valid_attacker_ids),
            Some(&valid_attack_targets),
            None,
        );
        assert_eq!(
            attack_target_of(&attacks, mammoth),
            Some(AttackTarget::Player(PlayerId(1))),
            "a Zilortha block holds the Mammoth to 2, short of the planeswalker: {attacks:?}"
        );
    }

    /// CR 606.2: a `[−X]` loyalty ability (a `RemoveCounter` cost) is a loyalty
    /// ability and must contribute to the threat score like a fixed minus.
    #[test]
    fn minus_x_loyalty_ability_contributes_to_threat() {
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, CounterCostSelection, QuantityExpr,
            REMOVE_COUNTER_COST_X,
        };
        use engine::types::counter::{CounterMatch, CounterType};
        let mut state = setup();
        let pw = add_planeswalker(&mut state, PlayerId(1), 4);
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        ability.cost = Some(AbilityCost::RemoveCounter {
            count: REMOVE_COUNTER_COST_X,
            counter_type: CounterMatch::OfType(CounterType::Loyalty),
            target: None,
            selection: CounterCostSelection::default(),
        });
        Arc::make_mut(&mut state.objects.get_mut(&pw).unwrap().abilities).push(ability);
        assert_eq!(planeswalker_threat(&state, pw), 1.0);
    }

    /// #5 guard: don't dilute a near-lethal swing (raw power >= opp life) into a
    /// planeswalker, even when not formally PushLethal (a blocker is present).
    #[test]
    fn does_not_redirect_when_near_lethal() {
        let mut state = setup();
        state.players[1].life = 6;
        add_creature(&mut state, PlayerId(0), "Brute", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(0), "Brute", 4, 4, vec![]);
        add_creature(&mut state, PlayerId(1), "Chump", 0, 1, vec![]); // blocker → not PushLethal
        add_planeswalker(&mut state, PlayerId(1), 3);
        let targets = valid_targets(&state);

        let attacks = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            Some(&targets),
            None,
        );
        assert!(
            attacks
                .iter()
                .any(|(_, t)| matches!(t, AttackTarget::Player(PlayerId(1)))),
            "near-lethal swing should pressure the player, not the planeswalker"
        );
        assert!(
            !attacks
                .iter()
                .any(|(_, t)| matches!(t, AttackTarget::Planeswalker(_))),
            "no attacker should be diverted to the planeswalker when near-lethal"
        );
    }

    /// #5 regression: no planeswalker present → targeting is unchanged (player).
    #[test]
    fn no_pw_target_single_opponent_unchanged() {
        let mut state = setup();
        let bear = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        let targets = valid_targets(&state);

        let attacks = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            Some(&targets),
            None,
        );
        assert_eq!(
            attacks.iter().find(|(id, _)| *id == bear).map(|(_, t)| *t),
            Some(AttackTarget::Player(PlayerId(1))),
        );
    }

    // --- Session projection routing (perf pipeline 3) ---

    /// Deterministic "already-at-horizon" fixture: the opponent (P1) is the
    /// active player, sitting at priority with an attacker already declared and
    /// an empty stack, so `project_to`'s already-at-horizon short-circuit
    /// returns `Confidence::Exact` with no simulation and no wall-clock
    /// dependence. P0 has a lone 2-power attacker (etb turn 1 ⇒ can_attack) and
    /// P1 has no untapped blockers, so the entry point reaches the crackback
    /// projection block (opponent_blockers empty ⇒ attacker pushed ⇒ objective
    /// is not PushLethal).
    fn session_projection_fixture() -> GameState {
        let mut state = setup();
        state.active_player = PlayerId(1);
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        // creatures_attacked_this_turn is a HashSet — reached_horizon only
        // checks it is non-empty, so any ObjectId satisfies the predicate.
        state.creatures_attacked_this_turn.insert(attacker);
        state.stack.clear();
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        state.players[1].life = 20;
        state
    }

    /// Test A (revert-failing): with `combat_lookahead` on and a session
    /// present, the combat projection is routed through `get_or_project`, which
    /// populates the per-game cache under the exact turn-scoped key. Reverting
    /// to the free `project_to` leaves the cache empty and flips both asserts.
    #[test]
    fn session_projection_populates_cache_with_exact_key() {
        let state = session_projection_fixture();
        let session = AiSession::empty();
        let profile = AiProfile::default();

        let _ = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &profile,
            /* lookahead = */
            CombatLookahead::Enabled {
                execution_mode: ExecutionMode::Interactive,
            },
            None,
            None,
            Some(&session),
        );

        let expected = ProjectionKey {
            state_hash: cached_position_hash(&state),
            turn_number: state.turn_number,
            active_player: state.active_player,
            ai_player: PlayerId(0),
            target_opponent: PlayerId(1),
            horizon: ProjectionHorizon::OpponentAttackersDeclared,
        };
        let cache = session.projection_cache.read().unwrap();
        assert_eq!(
            cache.len(),
            1,
            "combat_lookahead projection must populate exactly one cache entry \
             (revert-failing: free project_to caches nothing)"
        );
        assert!(
            cache.contains_key(&expected),
            "the cached projection must be keyed by the exact turn-scoped ProjectionKey"
        );
    }

    /// Test A2 (positive reach-guard for Test A): the session is consulted
    /// only when `combat_lookahead` is on. With it off, the same fixture leaves
    /// the cache empty — proving Test A's non-empty cache is caused by the
    /// lookahead routing, not by any incidental fixture side effect.
    #[test]
    fn session_projection_skipped_when_lookahead_off() {
        let state = session_projection_fixture();
        let session = AiSession::empty();
        let profile = AiProfile::default();

        let _ = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &profile,
            /* lookahead = */ CombatLookahead::Disabled,
            None,
            None,
            Some(&session),
        );

        assert!(
            session.projection_cache.read().unwrap().is_empty(),
            "with combat_lookahead off, no projection is taken and the cache stays empty"
        );
    }

    /// Test B (behavior-neutral): routing the combat projection through the
    /// session cache produces the identical attacker decision as the free
    /// `project_to` path. This passes on reverted code too — by design — and
    /// guards against a semantic drift in the caching refactor.
    #[test]
    fn session_projection_decision_neutral_vs_free() {
        let state = session_projection_fixture();
        let profile = AiProfile::default();

        let with_session = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &profile,
            /* lookahead = */
            CombatLookahead::Enabled {
                execution_mode: ExecutionMode::Interactive,
            },
            None,
            None,
            Some(&AiSession::empty()),
        );
        let without_session = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &profile,
            /* lookahead = */
            CombatLookahead::Enabled {
                execution_mode: ExecutionMode::Interactive,
            },
            None,
            None,
            None,
        );

        assert_eq!(
            with_session, without_session,
            "session-cached projection must yield the identical attacker decision as the free path"
        );
    }

    /// T5a + T5b — `CombatLookahead::from_config` binds two authorities into one
    /// value, and each must survive the binding.
    ///
    /// T5a (regime survives): the CEDH preset is the only one enabling combat
    /// lookahead, so it is the only config that can carry a regime here. Its
    /// measurement variant must arrive as `Enabled { execution_mode }` with the
    /// measurement regime intact — `from_config` hardcoding
    /// `ExecutionMode::Interactive` turns this red, and that is exactly the bug
    /// that would leave the gate reading the wall clock at `--difficulty cedh`.
    ///
    /// T5b (permission dominates): with `combat_lookahead == false` the result
    /// is `Disabled` in BOTH regimes, so measurement mode cannot smuggle a
    /// projection into a tier that never takes one.
    #[test]
    fn combat_lookahead_from_config_carries_execution_mode() {
        use crate::config::{create_config, AiDifficulty, Platform};

        // T5a.
        let cedh = create_config(AiDifficulty::CEDH, Platform::Native);
        assert!(
            cedh.combat_lookahead,
            "T5a precondition: CEDH must be the tier that enables combat lookahead — if this \
             preset changes, this test is measuring the wrong config"
        );
        let measured = CombatLookahead::from_config(&cedh.clone().into_measurement(1));
        assert!(
            matches!(
                measured,
                CombatLookahead::Enabled { execution_mode } if execution_mode.is_measurement()
            ),
            "a measurement CEDH config must produce Enabled carrying the measurement regime; \
             got {measured:?}"
        );
        let interactive = CombatLookahead::from_config(&cedh);
        assert!(
            matches!(
                interactive,
                CombatLookahead::Enabled { execution_mode } if !execution_mode.is_measurement()
            ),
            "an interactive CEDH config must produce Enabled carrying the interactive regime; \
             got {interactive:?}"
        );

        // T5b — the permission axis dominates in both regimes.
        let medium = create_config(AiDifficulty::Medium, Platform::Native);
        assert!(
            !medium.combat_lookahead,
            "T5b precondition: Medium must NOT enable combat lookahead — a future preset flip \
             must fail loudly here rather than pass silently"
        );
        assert!(
            matches!(
                CombatLookahead::from_config(&medium),
                CombatLookahead::Disabled
            ),
            "combat_lookahead == false must map to Disabled in interactive mode"
        );
        assert!(
            matches!(
                CombatLookahead::from_config(&medium.into_measurement(1)),
                CombatLookahead::Disabled
            ),
            "combat_lookahead == false must map to Disabled in measurement mode too — \
             measurement must not enable a projection the tier never takes"
        );
    }

    // ── CR 509.1b minimum-blocker floors (issue #7183) ────────────────────────
    //
    // These exercise the *class* — any attacker whose minimum-blocker floor
    // exceeds 1 — through both of its sources: the Menace keyword (CR 702.111b,
    // floor 2) and a `CantBeBlockedExceptBy { MinBlockers { min } }` static
    // (CR 509.1b, arbitrary floor). Before the fix the AI keyed on the Menace
    // keyword alone, so a `MinBlockers` attacker was routed through the
    // single-blocker passes, produced an illegal lone block, and had it rewritten
    // to the empty declaration by `complete_blocker_proposal` — the AI never
    // blocked Pathrazer of Ulamog even at lethal.

    /// Give `attacker` a "can't be blocked except by `min` or more creatures"
    /// restriction — the static half of the CR 509.1b floor, as parsed from
    /// Pathrazer of Ulamog's second line.
    fn add_min_blockers_restriction(state: &mut GameState, attacker: ObjectId, min: u32) {
        use engine::types::ability::StaticDefinition;
        use engine::types::statics::BlockExceptionKind;

        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeBlockedExceptBy {
                kind: BlockExceptionKind::MinBlockers { min },
            }));
    }

    /// Board where `blockers` 4/4s face one lethal attacker at `life`.
    fn lethal_attacker_board(life: i32, blockers: usize) -> (GameState, ObjectId, Vec<ObjectId>) {
        lethal_attacker_board_with(life, blockers, vec![])
    }

    /// Same board, with `keywords` on the 11/11 attacker. Parameterized rather than
    /// duplicated so each floor source (Menace / `MinBlockers`) can be crossed with
    /// each combat-damage keyword class (deathtouch, first strike, trample).
    fn lethal_attacker_board_with(
        life: i32,
        blockers: usize,
        keywords: Vec<Keyword>,
    ) -> (GameState, ObjectId, Vec<ObjectId>) {
        let mut state = setup();
        state.players[1].life = life;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 11, 11, keywords);
        let blocker_ids = (0..blockers)
            .map(|i| {
                add_creature(
                    &mut state,
                    PlayerId(1),
                    &format!("Blocker {i}"),
                    4,
                    4,
                    vec![],
                )
            })
            .collect();
        (state, attacker, blocker_ids)
    }

    /// CR 509.1b: an attacker with a `MinBlockers { min: 3 }` restriction must be
    /// gang-blocked by at least three creatures. The AI is at 6 life facing 11
    /// power, so declining loses the game outright while a legal three-creature
    /// block is available.
    #[test]
    fn min_blockers_three_attacker_is_gang_blocked_at_lethal() {
        let (mut state, attacker, _) = lethal_attacker_board(6, 10);
        add_min_blockers_restriction(&mut state, attacker, 3);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 3,
            "a 'can't be blocked except by three or more creatures' attacker must be \
             gang-blocked by at least 3 at lethal, got {assignments:?}"
        );
        // The declaration the engine would actually accept — proves the proposal is
        // legal rather than silently rewritten to the empty witness.
        assert_eq!(
            engine::game::combat::complete_blocker_proposal(
                &state,
                PlayerId(1),
                &assignments,
                engine::game::combat::CombatTaxPosture::Refuse,
            ),
            engine::types::actions::GameAction::DeclareBlockers {
                assignments: assignments.clone()
            },
            "the AI's declaration must survive the CR 509.1c completion authority"
        );
    }

    /// CR 702.111b: the Menace floor of 2 is the same class and must behave
    /// identically — the fix must not be specific to the static form.
    #[test]
    fn menace_attacker_is_gang_blocked_at_lethal() {
        let (mut state, attacker, _) = lethal_attacker_board(6, 10);
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .keywords
            .push(Keyword::Menace);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 2,
            "a menace attacker must be gang-blocked by at least 2 at lethal, got {assignments:?}"
        );
    }

    /// A floor above 1 must never produce a *short* declaration. With only two
    /// creatures available against a `MinBlockers { min: 3 }` attacker no legal
    /// block exists, so the AI must decline rather than offer an illegal pair
    /// (which the completion authority would rewrite to empty anyway).
    #[test]
    fn min_blockers_floor_is_never_under_filled() {
        let (mut state, attacker, _) = lethal_attacker_board(6, 2);
        add_min_blockers_restriction(&mut state, attacker, 3);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker == 0 || on_attacker >= 3,
            "a declaration against a min-3 attacker is either absent or at least 3 \
             creatures — never a short, illegal set. Got {assignments:?}"
        );
    }

    /// The survival override is scoped to lethal pressure: at a comfortable life
    /// total the AI must still decline an unprofitable gang block rather than
    /// throwing three 4/4s at a 5/5. Guards against the fix over-blocking.
    #[test]
    fn min_blockers_attacker_is_not_gang_blocked_when_not_under_pressure() {
        let mut state = setup();
        state.players[1].life = 40;
        let attacker = add_creature(&mut state, PlayerId(0), "Attacker", 5, 5, vec![]);
        add_min_blockers_restriction(&mut state, attacker, 3);
        for i in 0..10 {
            add_creature(
                &mut state,
                PlayerId(1),
                &format!("Blocker {i}"),
                4,
                4,
                vec![],
            );
        }

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        assert!(
            assignments.is_empty(),
            "at 40 life a 5/5 is not worth three 4/4s — the survival override must not \
             fire outside Stabilize. Got {assignments:?}"
        );
    }

    // ── CR 510.1c doomed-but-saving floor blocks (issue #7183 review) ─────────
    //
    // A floored attacker reaches the battlefield-clearing gang pass as its ONLY
    // blocking route. Two value heuristics live on that route — the CR 702.7b
    // first-strike filter and the CR 702.2c deathtouch skip — and both used to
    // fire before the survival override, so a menace/min-3 attacker with either
    // keyword walked past a full board for lethal even though CR 510.1c makes the
    // block a complete save: a blocked nontrampling attacker assigns its damage to
    // its blockers, and none to the player even when every blocker is already dead.
    //
    // Each test below is discriminating: reverting its half of the fix (the
    // `!doomed_block_still_saves` guard on the deathtouch skip, or the doomed
    // top-up pool behind the first-strike filter) drops the block to zero.

    /// Nothing the gang does can save the blockers from an 11/11 deathtouch
    /// attacker, but CR 510.1c means the block still prevents all 11 damage.
    /// At 6 life that is the difference between living and losing.
    #[test]
    fn min_blockers_three_deathtouch_attacker_is_gang_blocked_at_lethal() {
        let (mut state, attacker, _) = lethal_attacker_board_with(6, 10, vec![Keyword::Deathtouch]);
        add_min_blockers_restriction(&mut state, attacker, 3);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 3,
            "CR 510.1c: a min-3 deathtouch attacker must still be gang-blocked at \
             lethal — the blockers all die, but the player takes 0. Got {assignments:?}"
        );
        assert_eq!(
            engine::game::combat::complete_blocker_proposal(
                &state,
                PlayerId(1),
                &assignments,
                engine::game::combat::CombatTaxPosture::Refuse,
            ),
            engine::types::actions::GameAction::DeclareBlockers {
                assignments: assignments.clone()
            },
            "the AI's declaration must survive the CR 509.1c completion authority"
        );
    }

    /// Same class through the Menace floor of 2 (CR 702.111b).
    #[test]
    fn menace_deathtouch_attacker_is_gang_blocked_at_lethal() {
        let (state, attacker, _) =
            lethal_attacker_board_with(6, 10, vec![Keyword::Menace, Keyword::Deathtouch]);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 2,
            "CR 510.1c: a menace deathtouch attacker must still be gang-blocked at \
             lethal. Got {assignments:?}"
        );
    }

    /// CR 702.7b: every 4/4 blocker dies in the first-strike step before dealing
    /// damage, so the first-strike filter empties the candidate set. CR 510.1c
    /// still makes the block a full save — the attacker has no blockers left to
    /// assign to, and no trample to push damage through to the player.
    #[test]
    fn min_blockers_three_first_strike_attacker_is_gang_blocked_at_lethal() {
        let (mut state, attacker, _) =
            lethal_attacker_board_with(6, 10, vec![Keyword::FirstStrike]);
        add_min_blockers_restriction(&mut state, attacker, 3);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 3,
            "CR 510.1c: a min-3 first-striker must still be gang-blocked at lethal \
             even though no blocker survives to deal damage. Got {assignments:?}"
        );
        assert_eq!(
            engine::game::combat::complete_blocker_proposal(
                &state,
                PlayerId(1),
                &assignments,
                engine::game::combat::CombatTaxPosture::Refuse,
            ),
            engine::types::actions::GameAction::DeclareBlockers {
                assignments: assignments.clone()
            },
            "the AI's declaration must survive the CR 509.1c completion authority"
        );
    }

    /// Double strike takes the same route (CR 702.4b): the blockers die in the
    /// first-strike step, and CR 510.1c leaves the attacker with nothing to assign
    /// to in the regular step.
    #[test]
    fn menace_double_strike_attacker_is_gang_blocked_at_lethal() {
        let (state, attacker, _) =
            lethal_attacker_board_with(6, 10, vec![Keyword::Menace, Keyword::DoubleStrike]);

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert!(
            on_attacker >= 2,
            "CR 510.1c: a menace double-striker must still be gang-blocked at lethal. \
             Got {assignments:?}"
        );
    }

    /// CR 702.19b + CR 702.2c: a deathtouch trampler assigns only 1 damage per
    /// blocker as "lethal", so each blocker absorbs 1 and the rest tramples through.
    /// With ten 4/4s available against an 11/11 at 6 life the AI must still block —
    /// six blockers absorb 6 and leave 5, surviving at 1 — and must spend exactly
    /// the six that achieve it rather than the whole board.
    ///
    /// The absorption is what decides, not the trample keyword: an earlier revision
    /// refused every deathtouch trampler outright, which declines a block that
    /// saves the game.
    #[test]
    fn menace_deathtouch_trampler_is_ganged_only_as_far_as_survival_needs() {
        let (state, attacker, _) = lethal_attacker_board_with(
            6,
            10,
            vec![Keyword::Menace, Keyword::Deathtouch, Keyword::Trample],
        );

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 6,
            "CR 702.2c: deathtouch makes 1 damage lethal, so N blockers absorb N. \
             At 6 life facing 11 power the AI needs 6 (residual 5) and must not \
             spend more. Got {assignments:?}"
        );
    }

    /// The other side of that boundary: when absorption cannot get under the life
    /// total the block is a pure loss and must be declined. Three 4/4s absorb only
    /// 3 against a deathtouch trampler, leaving 8 against 6 life.
    ///
    /// Note `block_is_futile` does not catch this — it bounds absorption by raw
    /// toughness (12 here) and so believes the board survives. The gang gate's
    /// `lethal_damage_needed` accounting is what declines it.
    #[test]
    fn menace_deathtouch_trampler_is_declined_when_absorption_cannot_save() {
        let (state, attacker, _) = lethal_attacker_board_with(
            6,
            3,
            vec![Keyword::Menace, Keyword::Deathtouch, Keyword::Trample],
        );

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 0,
            "three blockers absorb 3 under deathtouch, leaving 8 against 6 life — \
             the gang dies and the player still dies. Got {assignments:?}"
        );
    }

    /// CR 702.7b + CR 702.19b: a first-striker kills these blockers before their
    /// damage step, so they are excluded from the *kill* estimate — but trample must
    /// still assign each of them its lethal damage before any excess reaches the
    /// player. An 11/11 menace first-strike trampler against two 4/4s at 4 life
    /// assigns 4+4 and tramples 3, leaving the player alive at 1.
    ///
    /// Regression for deriving the survival gang from `effective_candidates`: that
    /// filter emptied the pool, so this legal, life-saving block could not be formed
    /// at all.
    #[test]
    fn menace_first_strike_trampler_is_gang_blocked_by_doomed_absorbers() {
        let (state, attacker, _) = lethal_attacker_board_with(
            4,
            2,
            vec![Keyword::Menace, Keyword::FirstStrike, Keyword::Trample],
        );

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 2,
            "CR 702.19b: blockers that die in the first-strike step still absorb \
             their lethal damage — 4+4 of 11 leaves 3 against 4 life. Got \
             {assignments:?}"
        );
    }

    /// CR 702.4b + CR 702.19d: a double striker assigns damage in BOTH steps. The
    /// first step kills these blockers and tramples 3; the second finds no blockers
    /// and, per CR 702.19d, assigns its full 11 to the player "as though all
    /// blocking creatures have been assigned lethal damage". 14 total against 4
    /// life, so the block does not save and must be declined.
    ///
    /// Discriminating for the single-step model: counting one step reads this as
    /// 3 through and approves a block that loses the game.
    #[test]
    fn menace_double_strike_trampler_is_declined_when_the_second_strike_still_kills() {
        let (state, attacker, _) = lethal_attacker_board_with(
            4,
            2,
            vec![Keyword::Menace, Keyword::DoubleStrike, Keyword::Trample],
        );

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 0,
            "CR 702.4b + CR 702.19d: the second strike finds an empty block and \
             tramples 11 more into a player already down to 1. Got {assignments:?}"
        );
    }

    /// The survival test must compare like with like. `combat_damage_to_defender`
    /// reports the WHOLE combat phase, so for a double striker it counts both steps
    /// (CR 702.4b) while `attacker_power` is one step's worth — and the block that
    /// saves the game is exactly where the two disagree.
    ///
    /// A 5/5 menace double-strike trampler is 10 damage unblocked (5 through the
    /// first step's excess plus 5 more into the empty block, CR 702.19d), lethal at
    /// 7 life. Two 2/2s absorb 2+2 in the first step, so 1 tramples then, and 5 in
    /// the regular step: 6 total, and the player lives at 1.
    ///
    /// Comparing against raw `attacker_power` gives `5 - 6 = -1`, fails the
    /// prevented-damage floor, and declines a block that saves the game — so
    /// reverting the baseline to `attacker_power` fails this test.
    #[test]
    fn double_strike_trample_gang_is_taken_when_it_is_the_difference_between_living_and_dying() {
        let mut state = setup();
        state.players[1].life = 7;
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Attacker",
            5,
            5,
            vec![Keyword::Menace, Keyword::DoubleStrike, Keyword::Trample],
        );
        for i in 0..2 {
            add_creature(
                &mut state,
                PlayerId(1),
                &format!("Blocker {i}"),
                1,
                2,
                vec![],
            );
        }

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 2,
            "10 unblocked at 7 life is lethal; the legal pair cuts it to 6 and the \
             player lives. Got {assignments:?}"
        );
    }

    /// A blocker can contribute something absorption cannot express: a first-strike
    /// deathtouch body kills the attacker in the first damage step (CR 702.7b +
    /// CR 702.2c), cancelling its regular-step damage outright.
    ///
    /// 10/10 menace double-strike trampler at 4 life, against two 0/6 walls and a
    /// 1/1 first-strike deathtoucher. By absorption the walls come first, and they
    /// still let 8 through, so the walk then adds the 1/1 — three creatures. But one
    /// wall plus the 1/1 holds it to 3: the attacker takes lethal deathtouch damage
    /// in the first step and never reaches the second. Two creatures, same result.
    ///
    /// Guards the shrink pass; without it the AI sacrifices a blocker it did not need.
    #[test]
    fn survival_gang_drops_blockers_the_rest_of_the_gang_makes_redundant() {
        let mut state = setup();
        state.players[1].life = 4;
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Attacker",
            10,
            10,
            vec![Keyword::Menace, Keyword::DoubleStrike, Keyword::Trample],
        );
        add_creature(&mut state, PlayerId(1), "Wall 1", 0, 6, vec![]);
        add_creature(&mut state, PlayerId(1), "Wall 2", 0, 6, vec![]);
        add_creature(
            &mut state,
            PlayerId(1),
            "Deathtouch Skirmisher",
            1,
            1,
            vec![Keyword::FirstStrike, Keyword::Deathtouch],
        );

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker: Vec<_> = assignments
            .iter()
            .filter(|&&(_, a)| a == attacker)
            .map(|&(b, _)| b)
            .collect();
        assert_eq!(
            on_attacker.len(),
            2,
            "one wall plus the first-strike deathtoucher already holds this to 3 \
             against 4 life — the third blocker is spent for nothing. Got \
             {assignments:?}"
        );
        // Still a legal declaration against the CR 702.111b menace floor.
        assert_eq!(
            engine::game::combat::complete_blocker_proposal(
                &state,
                PlayerId(1),
                &assignments,
                engine::game::combat::CombatTaxPosture::Refuse,
            ),
            engine::types::actions::GameAction::DeclareBlockers {
                assignments: assignments.clone()
            },
            "the shrunk declaration must still survive the CR 509.1c completion \
             authority"
        );
    }

    /// Ordering: against a trampler a blocker contributes absorption, not cheapness.
    /// One 6/6 absorbs the whole gap that three 1/1s cannot, so the AI must reach for
    /// it rather than walking the value order and spending bodies that do not save.
    ///
    /// 8/8 menace trampler at 3 life: 1/1s absorb 1 each (three of them leave 5), the
    /// 6/6 absorbs 6 and leaves 2. The floor is 2, so the answer is the 6/6 plus one
    /// 1/1 — absorbing 7, leaving 1.
    #[test]
    fn trample_survival_gang_prefers_absorbers_over_cheap_bodies() {
        let mut state = setup();
        state.players[1].life = 3;
        let attacker = add_creature(
            &mut state,
            PlayerId(0),
            "Attacker",
            8,
            8,
            vec![Keyword::Menace, Keyword::Trample],
        );
        let big = add_creature(&mut state, PlayerId(1), "Big", 1, 6, vec![]);
        for i in 0..3 {
            add_creature(&mut state, PlayerId(1), &format!("Small {i}"), 1, 1, vec![]);
        }

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker: Vec<_> = assignments
            .iter()
            .filter(|&&(_, a)| a == attacker)
            .map(|&(b, _)| b)
            .collect();
        assert!(
            on_attacker.contains(&big),
            "CR 702.19b: the 6-toughness blocker absorbs 6 of the 8 — a value-ordered \
             walk spends 1/1s that cannot close the gap. Got {assignments:?}"
        );
        assert_eq!(
            on_attacker.len(),
            2,
            "the floor is 2 and the 6/6 plus one 1/1 already leaves 1 damage — no \
             further creatures should be spent. Got {assignments:?}"
        );
    }

    /// CR 702.19b: "take into account damage already marked on the creature" — a
    /// 4/4 with 3 damage marked needs only 1 more to be lethal, so it absorbs 1, not
    /// 4. Two of them absorb 2 against an 11/11 menace trampler, leaving 9 against
    /// 4 life, and the block must be declined.
    ///
    /// Summing raw toughness reads this board as absorbing 8 and approves a gang
    /// that leaves the player dead — the reason absorption goes through the
    /// resolver's own `lethal_damage_needed` rather than the toughness field.
    #[test]
    fn marked_damage_lowers_absorption_below_the_survival_threshold() {
        let (mut state, attacker, blockers) =
            lethal_attacker_board_with(4, 2, vec![Keyword::Menace, Keyword::Trample]);
        for &bid in &blockers {
            state.objects.get_mut(&bid).unwrap().set_damage_marked(3);
        }

        let assignments = choose_blockers(&state, PlayerId(1), &[attacker]);

        let on_attacker = assignments.iter().filter(|&&(_, a)| a == attacker).count();
        assert_eq!(
            on_attacker, 0,
            "CR 702.19b: damage already marked lowers each blocker's lethal minimum \
             to 1, so the gang absorbs 2 of 11 and the player still dies. Got \
             {assignments:?}"
        );
    }

    /// CR 702.19b: the same boundary without deathtouch, which reaches the
    /// `gang_stabilize` gate rather than exiting at the deathtouch skip. Needs two
    /// attackers to be reachable: `block_is_futile` bounds absorption optimistically
    /// over the whole board, so a lone trampler whose gang cannot absorb is caught
    /// there — but a gang built from what earlier passes left over is not.
    ///
    /// The 6/6 is consumed blocking the 5/5, leaving the menace trampler a
    /// floor-sized gang of two 1/1s. That gang absorbs 2 of 11, so the player takes
    /// 9 at 6 life and dies either way: the block is a pure loss of both creatures.
    #[test]
    fn floored_trampler_is_not_chump_ganged_when_the_gang_cannot_absorb_lethal() {
        let mut state = setup();
        state.players[1].life = 6;
        let plain = add_creature(&mut state, PlayerId(0), "Plain", 5, 5, vec![]);
        let trampler = add_creature(
            &mut state,
            PlayerId(0),
            "Trampler",
            11,
            11,
            vec![Keyword::Menace, Keyword::Trample],
        );
        add_creature(&mut state, PlayerId(1), "Big", 6, 6, vec![]);
        add_creature(&mut state, PlayerId(1), "Small 0", 1, 1, vec![]);
        add_creature(&mut state, PlayerId(1), "Small 1", 1, 1, vec![]);

        let assignments = choose_blockers(&state, PlayerId(1), &[plain, trampler]);

        let on_trampler = assignments.iter().filter(|&&(_, a)| a == trampler).count();
        assert_eq!(
            on_trampler, 0,
            "CR 702.19b: a floor-sized gang absorbing 2 of 11 leaves a lethal residual \
             at 6 life, so the trampler must not be chump-ganged — the creatures are \
             spent and the player dies anyway. Got {assignments:?}"
        );
    }

    // ─────────── DownsideWeighted EV gate + latent man-land blockers ──────────

    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification as CMod,
        ManaProduction, StaticDefinition,
    };
    use engine::types::mana::{ManaColor, ManaCost};
    use engine::types::statics::StaticMode;

    fn dw_profile() -> AiProfile {
        AiProfile {
            combat_ev_model: CombatEvModel::DownsideWeighted,
            ..AiProfile::default()
        }
    }

    /// A land that taps for one generic mana — a real payable source for the
    /// engine's cost solver (unlike a bare `create_object` land).
    fn add_mana_land(state: &mut GameState, owner: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Wastes".to_string(),
            Zone::Battlefield,
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: Default::default(),
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        );
        ability.cost = Some(AbilityCost::Tap);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.entered_battlefield_turn = Some(1);
        *std::sync::Arc::make_mut(&mut obj.abilities) = vec![ability];
        id
    }

    /// A man-land: a land whose `{generic}` activated ability grants it the
    /// Creature type plus a `power`/`toughness` body until end of turn.
    fn add_manland(
        state: &mut GameState,
        owner: PlayerId,
        generic_cost: u32,
        power: i32,
        toughness: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Manland".to_string(),
            Zone::Battlefield,
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::new(StaticMode::Continuous)
                    .modifications(vec![
                        CMod::SetPower { value: power },
                        CMod::SetToughness { value: toughness },
                        CMod::AddType {
                            core_type: CoreType::Creature,
                        },
                    ])],
                duration: Some(engine::types::ability::Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
        );
        ability.cost = Some(AbilityCost::Mana {
            cost: ManaCost::generic(generic_cost),
        });
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.entered_battlefield_turn = Some(1);
        *std::sync::Arc::make_mut(&mut obj.abilities) = vec![ability];
        id
    }

    #[test]
    fn latent_blockers_detects_open_manland() {
        let mut state = setup();
        add_manland(&mut state, PlayerId(1), 1, 3, 3);
        add_mana_land(&mut state, PlayerId(1)); // pays the {1} without tapping the manland

        let bodies = latent_blockers(&state, PlayerId(1));
        assert_eq!(
            bodies.len(),
            1,
            "an open, payable man-land is a latent blocker"
        );
        assert_eq!(
            (
                bodies[0].power(Reader::Outside),
                bodies[0].toughness(Reader::Outside)
            ),
            (Some(3), Some(3))
        );
    }

    #[test]
    fn latent_blockers_empty_when_defender_tapped_out() {
        let mut state = setup();
        add_manland(&mut state, PlayerId(1), 1, 3, 3);
        let land = add_mana_land(&mut state, PlayerId(1));
        state.objects.get_mut(&land).unwrap().tapped = true;

        assert!(
            latent_blockers(&state, PlayerId(1)).is_empty(),
            "no open mana to pay the animation cost without tapping the manland itself"
        );
    }

    #[test]
    fn downside_model_holds_marginal_attacker_into_open_manland() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        add_manland(&mut state, PlayerId(1), 1, 3, 3); // Treetop-sized: eats a 2/2
        add_mana_land(&mut state, PlayerId(1));

        let dw = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &dw_profile(),
            CombatLookahead::Disabled,
            None,
            None,
            None,
        );
        assert!(
            !dw.iter().any(|(id, _)| *id == attacker),
            "a 2/2 into an animatable 3/3 land the defender has open mana for — \
             it dies for a downgrade; the EV is negative, hold it back"
        );

        // Basic model has no latent-blocker sight, so it swings.
        let basic = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            None,
            None,
        );
        assert!(
            basic.iter().any(|(id, _)| *id == attacker),
            "Basic model ignores the un-animated man-land and attacks"
        );
    }

    #[test]
    fn downside_model_attacks_when_defender_cannot_animate() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        add_manland(&mut state, PlayerId(1), 1, 3, 3);
        let land = add_mana_land(&mut state, PlayerId(1));
        state.objects.get_mut(&land).unwrap().tapped = true;

        let dw = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &dw_profile(),
            CombatLookahead::Disabled,
            None,
            None,
            None,
        );
        assert!(
            dw.iter().any(|(id, _)| *id == attacker),
            "defender is tapped out — the man-land is not a live blocker, so the \
             unblocked 2/2 attacks"
        );
    }

    #[test]
    fn downside_model_takes_favorable_real_trade_while_ahead() {
        // Regression: a favorable/even real trade must not be modelled as a
        // taken block (expected damage 0, EV <= 0 → held). Our 1/1 deathtouch
        // into a lone 4/4, ahead on board and off-clock. `defender_gain` for
        // that block is negative — no defender makes it — so we are modelled as
        // connecting, and the attack clears the floor.
        let mut state = setup();
        let dt = add_creature(
            &mut state,
            PlayerId(0),
            "Snake",
            1,
            1,
            vec![Keyword::Deathtouch],
        );
        add_creature(&mut state, PlayerId(0), "Bull", 5, 5, vec![]); // board lead → PreserveAdvantage
        add_creature(&mut state, PlayerId(1), "Ogre", 4, 4, vec![]);

        for (label, profile) in [("basic", AiProfile::default()), ("downside", dw_profile())] {
            let attacks = choose_attackers_with_targets_with_profile(
                &state,
                PlayerId(0),
                &profile,
                CombatLookahead::Disabled,
                None,
                None,
                None,
            );
            assert!(
                attacks.iter().any(|(id, _)| *id == dt),
                "{label}: a 1/1 deathtouch that trades up into a 4/4 should attack while ahead"
            );
        }
    }

    #[test]
    fn downside_model_attacks_marginal_creature_when_racing() {
        // 2/2 into two 2/2 blockers: `defender_gain` for either block is 0, so
        // the defender is modelled as declining and we connect — and the Race
        // upside carries a marginal attack that PreserveAdvantage would hold.
        let mut state = setup();
        let racer = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        add_creature(&mut state, PlayerId(1), "Blocker", 2, 2, vec![]);
        add_creature(&mut state, PlayerId(1), "Clock", 2, 2, vec![]);
        state.players[0].life = 10;

        let raced = choose_attackers_with_targets_with_profile(
            &state,
            PlayerId(0),
            &dw_profile(),
            CombatLookahead::Disabled,
            None,
            None,
            None,
        );
        assert!(
            raced.iter().any(|(id, _)| *id == racer),
            "racing: forcing damage through is worth the race upside — attack"
        );
    }

    /// A generic response probability (`combat_trick` / `targeted_removal` /
    /// `direct_damage`) is NOT a connection veto: a truly unblocked attacker
    /// connects regardless of how much the defender's open mana "could" be.
    /// (Applying a 0.1–0.3 archetype base rate to every attack as a "won't
    /// connect" discount previously failed `ai-gate` `enchantress-mirror`.)
    #[test]
    fn downside_model_threat_profile_does_not_veto_an_unblocked_attack() {
        use crate::deck_profile::DeckArchetype;
        use crate::threat_profile::{ThreatProbabilities, ThreatProfile};

        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        add_mana_land(&mut state, PlayerId(1)); // untapped mana, but no creature

        let threat = ThreatProfile {
            probabilities: ThreatProbabilities {
                combat_trick: 0.9,
                targeted_removal: 0.9,
                direct_damage: 0.9,
                ..Default::default()
            },
            opponent_archetype: DeckArchetype::Midrange,
            category_pools: Default::default(),
            pool_size: 0,
            hand_size: 7,
        };

        let dw = choose_attackers_with_targets_with_profile_and_threat(
            &state,
            PlayerId(0),
            &dw_profile(),
            CombatLookahead::Disabled,
            None,
            None,
            None,
            Some(&threat),
        );
        assert!(
            dw.iter().any(|(id, _)| *id == attacker),
            "an unblocked 2/2 connects — the threat profile must not veto it"
        );
    }

    #[test]
    fn block_exchange_double_striker_that_dies_in_first_step_only_hits_once() {
        // CR 702.4b: a 3/3 first striker kills a 2/2 double striker in the first
        // combat damage step. The double striker deals its first 2 (it strikes
        // in step 1) but not a second 2 — it is dead. Blocker survives.
        let mut state = setup();
        let atk = add_creature(
            &mut state,
            PlayerId(0),
            "Doubler",
            2,
            2,
            vec![Keyword::DoubleStrike],
        );
        let blk = add_creature(
            &mut state,
            PlayerId(1),
            "Striker",
            3,
            3,
            vec![Keyword::FirstStrike],
        );
        let attacker = state.objects.get(&atk).unwrap();
        let blocker = state.objects.get(&blk).unwrap();

        let (blocker_kills_attacker, blocker_survives) =
            evaluate_block_outcome(&mut CombatDamageForecast::new(&state), blocker, attacker)
                .unwrap();
        assert!(
            blocker_kills_attacker,
            "the 3/3 first striker kills the 2/2 double striker in the first step"
        );
        assert!(
            blocker_survives,
            "the double striker's doubled damage must not land after it dies in the first step"
        );
    }

    #[test]
    fn block_exchange_counts_marked_damage_toward_lethal() {
        // CR 704.5g: a 3/3 that already has 2 damage marked dies to 2 more.
        let mut state = setup();
        let atk = add_creature(&mut state, PlayerId(0), "Bear", 2, 2, vec![]);
        let blk = add_creature(&mut state, PlayerId(1), "Wounded", 3, 3, vec![]);
        state.objects.get_mut(&blk).unwrap().set_damage_marked(2);

        let (_, blocker_survives) = evaluate_block_outcome(
            &mut CombatDamageForecast::new(&state),
            state.objects.get(&blk).unwrap(),
            state.objects.get(&atk).unwrap(),
        )
        .unwrap();
        assert!(
            !blocker_survives,
            "2 marked + 2 combat = 4 >= 3 toughness — the blocker must not be reported as surviving"
        );
    }

    #[test]
    fn torment_block_exchange_lets_white_knight_survive_hill_giant() {
        use engine::game::scenario::{GameScenario, P0, P1};

        for torment in [false, true] {
            let mut scenario = GameScenario::new();
            let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
            let knight = scenario
                .add_creature(P1, "White Knight", 2, 2)
                .from_oracle_text_with_keywords(
                    &["First strike", "Protection"],
                    "First strike (This creature deals combat damage before creatures without first strike.)\nProtection from black (This creature can't be blocked, targeted, dealt damage, or enchanted by anything black.)",
                )
                .id();
            if torment {
                scenario.add_enchantment_from_oracle(
                    P0,
                    "Everlasting Torment",
                    "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
                );
            }
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            let state = runner.state();
            assert!(state.objects[&knight].has_keyword(&Keyword::FirstStrike));
            // CR 702.7b + CR 120.3d: the Knight hits first, shrinking the Giant's return hit.
            assert_eq!(
                evaluate_block_outcome(
                    &mut CombatDamageForecast::new(state),
                    &state.objects[&knight],
                    &state.objects[&giant]
                ),
                Some((false, torment)),
                "White Knight survival with Torment = {torment}",
            );
        }
    }

    #[test]
    fn block_exchange_indestructible_blocker_survives_lethal_combat() {
        // CR 702.12b: damage never destroys an indestructible creature.
        let mut state = setup();
        let atk = add_creature(&mut state, PlayerId(0), "Ogre", 5, 5, vec![]);
        let blk = add_creature(
            &mut state,
            PlayerId(1),
            "Rock",
            3,
            3,
            vec![Keyword::Indestructible],
        );

        let (blocker_kills_attacker, blocker_survives) = evaluate_block_outcome(
            &mut CombatDamageForecast::new(&state),
            state.objects.get(&blk).unwrap(),
            state.objects.get(&atk).unwrap(),
        )
        .unwrap();
        assert!(
            blocker_survives,
            "an indestructible blocker survives 5 combat damage"
        );
        assert!(
            !blocker_kills_attacker,
            "the 3/3 does not kill the 5/5 attacker"
        );
    }

    #[test]
    fn block_exchange_infect_kills_indestructible_blocker() {
        // CR 702.90c + CR 704.5f: infect damage is -1/-1 counters; three of them
        // make a 3/3 indestructible blocker 0/0, which dies regardless of
        // indestructible.
        let mut state = setup();
        let atk = add_creature(
            &mut state,
            PlayerId(0),
            "Plague",
            3,
            3,
            vec![Keyword::Infect],
        );
        let blk = add_creature(
            &mut state,
            PlayerId(1),
            "Rock",
            3,
            3,
            vec![Keyword::Indestructible],
        );

        let (_, blocker_survives) = evaluate_block_outcome(
            &mut CombatDamageForecast::new(&state),
            state.objects.get(&blk).unwrap(),
            state.objects.get(&atk).unwrap(),
        )
        .unwrap();
        assert!(
            !blocker_survives,
            "three -1/-1 counters take the indestructible 3/3 to 0 toughness — it dies"
        );
    }

    #[test]
    fn block_exchange_first_strike_wither_shrinks_pt_before_the_second_step() {
        // A 2/2 first-strike wither attacker puts 2 -1/-1 counters on a 3/3
        // blocker in step 1, making it a 1/1; in step 2 that 1/1 deals only 1,
        // not 3 — the 2/2 attacker survives.
        let mut state = setup();
        let atk = add_creature(
            &mut state,
            PlayerId(0),
            "Corroder",
            2,
            2,
            vec![Keyword::FirstStrike, Keyword::Wither],
        );
        let blk = add_creature(&mut state, PlayerId(1), "Bear", 3, 3, vec![]);

        let (blocker_kills_attacker, blocker_survives) = evaluate_block_outcome(
            &mut CombatDamageForecast::new(&state),
            state.objects.get(&blk).unwrap(),
            state.objects.get(&atk).unwrap(),
        )
        .unwrap();
        assert!(
            !blocker_kills_attacker,
            "the counter-reduced 1/1 deals 1 in step 2, not lethal to the 2/2"
        );
        assert!(
            blocker_survives,
            "the 1/1 blocker is not dealt lethal damage"
        );
    }

    /// Grant `player` protection from everything until end of turn — the shape
    /// The One Ring's cast trigger and Teferi's Protection install (CR 702.16j).
    fn grant_protection_from_everything(state: &mut GameState, player: PlayerId) {
        let source = create_object(
            state,
            CardId(state.next_object_id),
            player,
            "The One Ring".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            source,
            player,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: player },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );
        assert!(
            engine::game::static_abilities::player_has_protection_from_everything(state, player),
            "fixture must grant protection from everything"
        );
    }

    /// Give `player` a Runed Halo that named `card_name`: "You have protection
    /// from the chosen card name." (CR 702.16a), the engine's
    /// `PlayerProtection(ChosenCardName)` static.
    fn add_runed_halo(state: &mut GameState, player: PlayerId, card_name: &str) {
        let card_id = CardId(state.next_object_id);
        let halo = create_object(
            state,
            card_id,
            player,
            "Runed Halo".to_string(),
            Zone::Battlefield,
        );
        let halo = state.objects.get_mut(&halo).unwrap();
        halo.chosen_attributes
            .push(engine::types::ability::ChosenAttribute::CardName(
                card_name.to_string(),
            ));
        halo.static_definitions.push(
            StaticDefinition::new(engine::types::statics::StaticMode::PlayerProtection(
                ProtectionTarget::ChosenCardName,
            ))
            .affected(TargetFilter::Typed(
                engine::types::ability::TypedFilter::default()
                    .controller(engine::types::ability::ControllerRef::You),
            )),
        );
    }

    /// Run a chosen declaration through production: AI tax planning
    /// (`plan_attack_tax`), then engine completion — `search.rs`'s
    /// `validated_declare_attackers`.
    fn complete_through_tax_planning(
        state: &GameState,
        attacks: &[(ObjectId, AttackTarget)],
    ) -> Vec<(ObjectId, AttackTarget)> {
        let (planned, posture) = crate::combat_tax::plan_attack_tax(
            state,
            PlayerId(0),
            &crate::features::DeckFeatures::default(),
            attacks,
        );
        match engine::game::combat::complete_attacker_proposal(state, &planned, &[], posture) {
            engine::types::actions::GameAction::DeclareAttackers { attacks, .. } => attacks,
            other => panic!("completion must declare attackers, got {other:?}"),
        }
    }

    /// Declare `attacks` and run combat to its end with no blocks, resolving
    /// what triggers — so a test can observe an "isn't blocked" payoff.
    fn declare_and_resolve_unblocked(
        state: GameState,
        attacks: &[(ObjectId, AttackTarget)],
    ) -> GameState {
        let action = engine::game::combat::complete_attacker_proposal(
            &state,
            attacks,
            &[],
            engine::game::combat::CombatTaxPosture::Refuse,
        );
        let mut runner = engine::game::scenario::GameRunner::from_state(state);
        runner.act(action).expect("the declaration is legal");
        for _ in 0..32 {
            if matches!(
                runner.state().phase,
                engine::types::phase::Phase::EndCombat
                    | engine::types::phase::Phase::PostCombatMain
            ) {
                break;
            }
            match &runner.state().waiting_for {
                WaitingFor::DeclareBlockers { .. } => {
                    runner.declare_blockers(&[]).expect("no blocks is legal");
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(engine::types::actions::GameAction::PassPriority)
                        .expect("priority passes");
                }
                other => panic!("unexpected prompt during combat: {other:?}"),
            }
        }
        assert!(
            matches!(
                runner.state().phase,
                engine::types::phase::Phase::EndCombat
                    | engine::types::phase::Phase::PostCombatMain
            ),
            "combat must run to its end, stopped in {:?}",
            runner.state().phase
        );
        runner.advance_until_stack_empty();
        runner.state().clone()
    }

    /// Choose attacks from the engine's own declare-attackers prompt — the
    /// attacker list, aggregate targets, and per-attacker target map production
    /// passes (`search.rs`), with the unbounded comparison allowance.
    fn choose_from_engine_prompt(state: &mut GameState) -> Vec<(ObjectId, AttackTarget)> {
        choose_from_engine_prompt_with(state, Some(Deadline::none()))
    }

    /// `comparison_deadline: None` is the rollout/quiescence path
    /// (`search.rs` passes `context.map(|c| c.deadline)`).
    fn choose_from_engine_prompt_with(
        state: &mut GameState,
        comparison_deadline: Option<Deadline>,
    ) -> Vec<(ObjectId, AttackTarget)> {
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        let WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &state.waiting_for
        else {
            panic!("engine must offer the declare-attackers prompt")
        };
        assert!(
            valid_attack_targets_by_attacker.is_some(),
            "the prompt must carry the per-attacker target map"
        );
        choose_attackers_with_targets_with_profile_and_deadline(
            state,
            PlayerId(0),
            &AiProfile::default(),
            CombatLookahead::Disabled,
            None,
            AttackTargetingContext {
                valid_attacker_ids: Some(valid_attacker_ids),
                valid_attack_targets: Some(valid_attack_targets),
                valid_attack_targets_by_attacker: valid_attack_targets_by_attacker.as_ref(),
                comparison_deadline,
                search_deadline: Deadline::none(),
            },
        )
    }

    /// A two-player state with `card` (from the real card data) on P0's
    /// battlefield, able to attack this turn.
    fn state_with_real_attacker(card: &str) -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new();
        let id = scenario.add_real_card(
            P0,
            card,
            Zone::Battlefield,
            crate::test_support::shared_integration_card_db(),
        );
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.summoning_sick = false;
        obj.entered_battlefield_turn = Some(1);
        (state, id)
    }

    /// CR 702.16e + CR 702.16j: the engine lets a protected player be attacked
    /// (#10315), but all the damage is prevented, so the AI declines an attack
    /// that would otherwise be free.
    #[test]
    fn declines_attack_into_player_whose_damage_is_prevented() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);

        // Control: open board, unprotected opponent — the free attack is taken.
        let attacks = choose_from_engine_prompt(&mut state.clone());
        assert_eq!(attacks, vec![(attacker, AttackTarget::Player(PlayerId(1)))]);

        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(
            valid_targets(&state).contains(&AttackTarget::Player(PlayerId(1))),
            "the protected player must still be a legal attack target"
        );
        let attacks = choose_from_engine_prompt(&mut state);
        assert!(
            attacks.is_empty(),
            "no attack into a player who prevents all of it, got {attacks:?}"
        );
    }

    /// The protected player's planeswalker has no protection of its own, so the
    /// attack goes there instead of being wasted on the player.
    #[test]
    fn redirects_attack_from_protected_player_to_their_planeswalker() {
        let mut state = setup();
        let attacker = add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        let pw = add_planeswalker(&mut state, PlayerId(1), 6);
        grant_protection_from_everything(&mut state, PlayerId(1));

        let attacks = choose_from_engine_prompt(&mut state);
        assert_eq!(attacks, vec![(attacker, AttackTarget::Planeswalker(pw))]);
        engine::game::combat::declare_attackers(&mut state, &attacks, &mut vec![])
            .expect("engine must accept the redirected declaration");
    }

    /// CR 508.3a: an attack trigger pays off on the declaration, so the creature
    /// still attacks a protected player — for the plain "attacks" mode
    /// (Aclazotz, Deepest Betrayal: each opponent discards, no target) and the
    /// combined "enters or attacks" mode (Inferno Titan, aimed at the protected
    /// player's tapped creature, since the player can't be targeted).
    #[test]
    fn self_attack_trigger_still_attacks_protected_player() {
        for card in ["Aclazotz, Deepest Betrayal", "Inferno Titan"] {
            let (mut state, attacker) = state_with_real_attacker(card);
            assert!(
                attack_trigger_payoff(&state, attacker, AttackTarget::Player(PlayerId(1))),
                "{card}'s parsed attack trigger must be recognized"
            );
            let target = add_creature(&mut state, PlayerId(1), "Bear", 2, 2, vec![]);
            state.objects.get_mut(&target).unwrap().tapped = true;
            grant_protection_from_everything(&mut state, PlayerId(1));

            let attacks = choose_from_engine_prompt(&mut state);
            assert_eq!(
                attacks,
                vec![(attacker, AttackTarget::Player(PlayerId(1)))],
                "{card} must still attack for its trigger"
            );
        }
    }

    #[test]
    fn voluntary_self_trigger_retarget_stays_in_the_per_attacker_legal_set() {
        for protect_old_target in [false, true] {
            let mut scenario = GameScenario::new_with_format(
                engine::types::format::FormatConfig::free_for_all(),
                3,
                42,
            );
            scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
            let attacker = scenario.add_real_card(
                P0,
                "Aclazotz, Deepest Betrayal",
                Zone::Battlefield,
                crate::test_support::shared_integration_card_db(),
            );
            let mut state = scenario.build().state().clone();
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
            assert!(attack_trigger_payoff(
                &state,
                attacker,
                AttackTarget::Player(PlayerId(1))
            ));

            let old_target = AttackTarget::Player(PlayerId(1));
            let legal_target = AttackTarget::Player(PlayerId(2));
            grant_protection_from_everything(&mut state, PlayerId(2));
            if protect_old_target {
                grant_protection_from_everything(&mut state, PlayerId(1));
            }
            assert_eq!(
                target_takes_damage_from(&state, old_target, attacker),
                !protect_old_target,
            );
            assert!(!target_takes_damage_from(&state, legal_target, attacker));

            // Scoped helper fixture: the issued per-attacker map, not damageability or the
            // aggregate pool, is authoritative. This is not a new printed attack restriction.
            let attackable = [old_target, legal_target];
            let targets_by_attacker = HashMap::from([(attacker, vec![legal_target])]);
            let targeting = AttackTargetingContext {
                valid_attacker_ids: Some(std::slice::from_ref(&attacker)),
                valid_attack_targets: Some(&attackable),
                valid_attack_targets_by_attacker: Some(&targets_by_attacker),
                comparison_deadline: Some(Deadline::none()),
                search_deadline: Deadline::none(),
            };
            // The legal target stays. The illegal one is dropped, not moved onto
            // P2: that is a different defending player (CR 508.5), whose blocks
            // were never weighed for this attack.
            for (target, expected) in [
                (old_target, vec![]),
                (legal_target, vec![(attacker, legal_target)]),
            ] {
                assert_eq!(
                    retarget_prevented_player_attacks(
                        &state,
                        &targeting,
                        &attackable,
                        &[],
                        vec![(attacker, target)],
                    ),
                    expected,
                    "protect_old_target={protect_old_target}, target={target:?}",
                );
            }
        }
    }

    /// CR 508.1d + CR 701.15b: a goaded creature must still attack even when the
    /// only player it can attack prevents all its damage.
    #[test]
    fn goaded_creature_still_attacks_protected_player() {
        let mut state = setup();
        let goaded = add_creature(&mut state, PlayerId(0), "Omo", 3, 3, vec![]);
        state
            .objects
            .get_mut(&goaded)
            .unwrap()
            .goaded_by
            .insert(PlayerId(1));
        grant_protection_from_everything(&mut state, PlayerId(1));

        let attacks = choose_from_engine_prompt(&mut state);
        assert_eq!(attacks, vec![(goaded, AttackTarget::Player(PlayerId(1)))]);
        engine::game::combat::declare_attackers(&mut state, &attacks, &mut vec![])
            .expect("engine must accept the goad-compliant declaration");
    }

    /// CR 508.1c + CR 508.1d: Xantcha must attack a legal nonowner even when
    /// protection prevents its damage, without losing a voluntary attack on
    /// the owner. Cover both the three-player legacy assignment and the
    /// four-player selected-defender assignment before engine completion.
    #[test]
    fn mandatory_legal_target_repair_preserves_the_voluntary_attack() {
        for player_count in [3, 4] {
            let mut scenario = GameScenario::new_with_format(
                engine::types::format::FormatConfig::free_for_all(),
                player_count,
                42,
            );
            scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
            // Verbatim local MTGJSON Oracle; owner and controller intentionally differ.
            let xantcha = scenario
                .add_creature_from_oracle(
                    PlayerId(1),
                    "Xantcha, Sleeper Agent",
                    5,
                    5,
                    "Xantcha enters under the control of an opponent of your choice.\nXantcha attacks each combat if able and can't attack its owner or planeswalkers its owner controls.\n{3}: Xantcha's controller loses 2 life and you draw a card. Any player may activate this ability.",
                )
                .controlled_by(P0)
                .id();
            let voluntary = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
            let mut state = scenario.build().state().clone();
            state.turn_number = 2;
            for player in &mut state.players {
                player.life = 100;
            }
            for attacker in [xantcha, voluntary] {
                let object = state.objects.get_mut(&attacker).unwrap();
                object.summoning_sick = false;
                object.entered_battlefield_turn = Some(1);
            }
            if player_count == 4 {
                // P3 keeps a second damageable defender in the comparison, but
                // its two walls leave P1 as the profitable voluntary defender.
                for _ in 0..2 {
                    add_creature(
                        &mut state,
                        PlayerId(3),
                        "Wall",
                        0,
                        8,
                        vec![Keyword::Defender],
                    );
                }
            }
            grant_protection_from_everything(&mut state, PlayerId(2));
            let attackable = engine::game::combat::attackable_defender_targets(&state);
            assert!(
                engine::game::combat::creature_must_attack_with_attackable_targets(
                    &state,
                    xantcha,
                    &attackable,
                )
            );

            reset_expanded_comparison_counters();
            let attacks = choose_from_engine_prompt(&mut state);
            let WaitingFor::DeclareAttackers {
                valid_attack_targets_by_attacker: Some(targets_by_attacker),
                ..
            } = &state.waiting_for
            else {
                panic!("the production prompt must issue per-attacker legal targets")
            };
            let legal = &targets_by_attacker[&xantcha];
            assert_eq!(legal.first(), Some(&AttackTarget::Player(PlayerId(2))));
            assert!(!legal.contains(&AttackTarget::Player(PlayerId(1))));
            assert!(targets_by_attacker[&voluntary].contains(&AttackTarget::Player(PlayerId(1))));
            assert_eq!(
                expanded_comparison_counters().0,
                usize::from(player_count == 4)
            );
            assert_eq!(
                attacks.len(),
                2,
                "both attacks must survive for {player_count} players"
            );
            assert!(attacks.contains(&(xantcha, AttackTarget::Player(PlayerId(2)))));
            assert!(attacks.contains(&(voluntary, AttackTarget::Player(PlayerId(1)))));

            let action = engine::game::combat::complete_attacker_proposal(
                &state,
                &attacks,
                &[],
                engine::game::combat::CombatTaxPosture::Refuse,
            );
            assert!(
                matches!(
                    &action,
                    engine::types::actions::GameAction::DeclareAttackers { attacks: completed, .. }
                        if completed == &attacks
                ),
                "engine completion must preserve the legal voluntary proposal"
            );
            engine::game::engine::apply_as_current(&mut state, action)
                .expect("the completed mandatory-plus-voluntary declaration is legal");
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    /// CR 508.1d + CR 508.1h: a must-attack creature whose assignment is
    /// illegal is repaired onto a target that costs nothing to attack. Xantcha
    /// can't attack its owner, P1; the protected P2 (Ghostly Prison) and P3 are
    /// its legal targets. Repairing onto taxed P2 would have tax planning strip
    /// Xantcha, and completion would then swap the whole declaration for its
    /// smallest free one, losing the lethal Bears attack on P1.
    #[test]
    fn mandatory_repair_prefers_an_untaxed_target_through_tax_planning() {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::free_for_all(),
            4,
            42,
        );
        scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
        // Verbatim local MTGJSON Oracle; owner and controller intentionally differ.
        let xantcha = scenario
            .add_creature_from_oracle(
                PlayerId(1),
                "Xantcha, Sleeper Agent",
                5,
                5,
                "Xantcha enters under the control of an opponent of your choice.\nXantcha attacks each combat if able and can't attack its owner or planeswalkers its owner controls.\n{3}: Xantcha's controller loses 2 life and you draw a card. Any player may activate this ability.",
            )
            .controlled_by(P0)
            .id();
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        scenario.add_real_card(
            PlayerId(2),
            "Ghostly Prison",
            Zone::Battlefield,
            crate::test_support::shared_integration_card_db(),
        );
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for player in &mut state.players {
            player.life = 100;
        }
        state.players[1].life = 2;
        for attacker in [xantcha, bears] {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        grant_protection_from_everything(&mut state, PlayerId(2));
        grant_protection_from_everything(&mut state, PlayerId(3));
        assert!(
            engine::game::combat::compute_attack_tax(
                &state,
                &[(xantcha, AttackTarget::Player(PlayerId(2)))]
            )
            .is_some(),
            "Ghostly Prison must tax an attack on P2"
        );
        assert!(engine::game::combat::compute_attack_tax(
            &state,
            &[(xantcha, AttackTarget::Player(PlayerId(3)))]
        )
        .is_none());

        // P1 is the only opponent an attack can do anything to, so the
        // free-for-all comparison doesn't run: this is the per-attacker path.
        let attacks = choose_from_engine_prompt(&mut state);
        let WaitingFor::DeclareAttackers {
            valid_attack_targets_by_attacker: Some(targets_by_attacker),
            ..
        } = &state.waiting_for
        else {
            panic!("the production prompt must issue per-attacker legal targets")
        };
        assert_eq!(
            targets_by_attacker[&xantcha].first(),
            Some(&AttackTarget::Player(PlayerId(2))),
            "the taxed target must be issued first, or the test proves nothing"
        );
        let mut completed = complete_through_tax_planning(&state, &attacks);
        completed.sort();
        let mut expected = vec![
            (xantcha, AttackTarget::Player(PlayerId(3))),
            (bears, AttackTarget::Player(PlayerId(1))),
        ];
        expected.sort();
        assert_eq!(
            completed, expected,
            "both attacks must survive tax planning and completion"
        );
    }

    /// CR 508.3f + CR 509.3g + CR 702.16j: an "attacks and isn't blocked"
    /// payoff isn't damage, so a player whose protection prevents the damage
    /// still suffers it. The AI attacks that player with Abyssal Nightstalker,
    /// and the defending player's discard resolves.
    ///
    /// Master of Cruelties is the control: its "that player's life total
    /// becomes 1" parses with "that player" bound to `ParentTarget`, which the
    /// engine doesn't resolve to the defending player, so the AI credits it
    /// nothing and declines.
    #[test]
    fn unblocked_attack_payoff_still_attacks_a_protected_player() {
        let (mut state, attacker) = state_with_real_attacker("Abyssal Nightstalker");
        assert!(
            attack_trigger_payoff(&state, attacker, AttackTarget::Player(PlayerId(1))),
            "Nightstalker's parsed unblocked trigger must be recognized"
        );
        let card_id = CardId(state.next_object_id);
        let in_hand = create_object(
            &mut state,
            card_id,
            PlayerId(1),
            "Card in hand".to_string(),
            Zone::Hand,
        );
        grant_protection_from_everything(&mut state, PlayerId(1));

        let attacks = choose_from_engine_prompt(&mut state);
        assert_eq!(attacks, vec![(attacker, AttackTarget::Player(PlayerId(1)))]);
        let after = declare_and_resolve_unblocked(state, &attacks);
        assert!(
            !after.players[1].hand.contains(&in_hand),
            "Abyssal Nightstalker's discard must resolve"
        );

        let (mut state, master) = state_with_real_attacker("Master of Cruelties");
        assert!(!attack_trigger_payoff(
            &state,
            master,
            AttackTarget::Player(PlayerId(1))
        ));
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(choose_from_engine_prompt(&mut state).is_empty());
    }

    /// CR 508.5 + CR 702.16e: a voluntary attack is never moved to a
    /// different defending player after its blocks were weighed against the
    /// first. P1 (4 life) has a Runed Halo naming Craw Wurm, so the Wurm
    /// can't damage P1; P2 has a deathtouch blocker that would trade with it.
    /// Bears still attack P1; the Wurm stays home rather than walking into P2's
    /// unweighed deathtouch block. Covers the comparison and rollout paths.
    #[test]
    fn prevented_attack_is_not_moved_onto_another_defender() {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::free_for_all(),
            3,
            42,
        );
        scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
        let wurm = scenario.add_real_card(
            P0,
            "Craw Wurm",
            Zone::Battlefield,
            crate::test_support::shared_integration_card_db(),
        );
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for player in &mut state.players {
            player.life = 100;
        }
        state.players[1].life = 4;
        for attacker in [wurm, bears] {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        add_creature(
            &mut state,
            PlayerId(2),
            "Typhoid Rats",
            1,
            1,
            vec![Keyword::Deathtouch],
        );
        add_runed_halo(&mut state, PlayerId(1), "Craw Wurm");
        assert!(player_damage_prevented(&state, PlayerId(1), wurm));
        assert!(!player_damage_prevented(&state, PlayerId(1), bears));

        for comparison_deadline in [Some(Deadline::none()), None] {
            let mut state = state.clone();
            let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
            let comparison = comparison_deadline.is_some();
            assert!(
                !attacks.iter().any(|&(id, _)| id == wurm),
                "the Wurm must not attack, got {attacks:?} (comparison={comparison})"
            );
            assert!(
                attacks.iter().any(|&(id, _)| id == bears),
                "the Bears still attack (comparison={comparison})"
            );
            assert_eq!(complete_through_tax_planning(&state, &attacks), attacks);

            // At the retarget seam itself: both attacks aimed at P1, the
            // Wurm's damage prevented. It is dropped, not moved onto P2.
            let WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets,
                valid_attack_targets_by_attacker,
                ..
            } = &state.waiting_for
            else {
                panic!("engine must offer the declare-attackers prompt")
            };
            let attackable = engine::game::combat::attackable_defender_targets(&state);
            let targeting = AttackTargetingContext {
                valid_attacker_ids: Some(valid_attacker_ids),
                valid_attack_targets: Some(valid_attack_targets),
                valid_attack_targets_by_attacker: valid_attack_targets_by_attacker.as_ref(),
                comparison_deadline,
                search_deadline: Deadline::none(),
            };
            assert_eq!(
                retarget_prevented_player_attacks(
                    &state,
                    &targeting,
                    &attackable,
                    &[],
                    vec![
                        (wurm, AttackTarget::Player(PlayerId(1))),
                        (bears, AttackTarget::Player(PlayerId(1))),
                    ],
                ),
                vec![(bears, AttackTarget::Player(PlayerId(1)))],
            );
        }
    }

    /// CR 508.3f + CR 509.3g + CR 702.16j: in a free-for-all, Abyssal
    /// Nightstalker still attacks a protected opponent for its discard, and the
    /// discard resolves. With every opponent protected, on both the comparison
    /// and rollout paths. With one protected and the other holding a 5/5 that
    /// would block and kill it, the comparison weighs each defender and picks
    /// the protected one, in either seat.
    #[test]
    fn unblocked_attack_payoff_attacks_in_a_protected_free_for_all() {
        for (comparison_deadline, protected_only) in [
            (Some(Deadline::none()), None),
            (None, None),
            (Some(Deadline::none()), Some(PlayerId(1))),
            (Some(Deadline::none()), Some(PlayerId(2))),
        ] {
            let mut scenario = GameScenario::new_with_format(
                engine::types::format::FormatConfig::free_for_all(),
                3,
                42,
            );
            scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
            let attacker = scenario.add_real_card(
                P0,
                "Abyssal Nightstalker",
                Zone::Battlefield,
                crate::test_support::shared_integration_card_db(),
            );
            let mut state = scenario.build().state().clone();
            state.turn_number = 2;
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
            let mut in_hand = Vec::new();
            for opponent in [PlayerId(1), PlayerId(2)] {
                let card_id = CardId(state.next_object_id);
                in_hand.push(create_object(
                    &mut state,
                    card_id,
                    opponent,
                    "Card in hand".to_string(),
                    Zone::Hand,
                ));
                if protected_only.is_none_or(|protected| protected == opponent) {
                    grant_protection_from_everything(&mut state, opponent);
                } else {
                    add_creature(&mut state, opponent, "Blocker", 5, 5, vec![]);
                }
            }

            let comparison = comparison_deadline.is_some();
            let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
            let [(id, AttackTarget::Player(defender))] = attacks[..] else {
                panic!(
                    "Nightstalker must attack a player, got {attacks:?}                      (comparison={comparison}, protected_only={protected_only:?})"
                )
            };
            assert_eq!(id, attacker);
            if let Some(protected) = protected_only {
                assert_eq!(defender, protected, "comparison={comparison}");
            }

            let after = declare_and_resolve_unblocked(state, &attacks);
            let card = in_hand[usize::from(defender == PlayerId(2))];
            assert!(
                !after.players[defender.0 as usize].hand.contains(&card),
                "the defending player must discard (comparison={comparison})"
            );
        }
    }

    /// CR 508.3a + CR 702.16j: one creature with an attack-trigger payoff
    /// doesn't pull the plain attackers onto a protected player. P1 (next seat)
    /// has The One Ring's protection; P2 is open. Aclazotz may attack either,
    /// but both Grizzly Bears attack P2, on the comparison and rollout paths.
    #[test]
    fn attack_trigger_creature_does_not_redirect_plain_attackers() {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::free_for_all(),
            3,
            42,
        );
        scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
        let guide = scenario.add_real_card(
            P0,
            "Aclazotz, Deepest Betrayal",
            Zone::Battlefield,
            crate::test_support::shared_integration_card_db(),
        );
        let bears = [
            scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
            scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        ];
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for attacker in std::iter::once(guide).chain(bears) {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        assert!(attack_trigger_payoff(
            &state,
            guide,
            AttackTarget::Player(PlayerId(1))
        ));
        grant_protection_from_everything(&mut state, PlayerId(1));

        for comparison_deadline in [Some(Deadline::none()), None] {
            let mut state = state.clone();
            let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
            for bear in bears {
                assert!(
                    attacks.contains(&(bear, AttackTarget::Player(PlayerId(2)))),
                    "both Bears attack the open P2, got {attacks:?} (comparison={})",
                    comparison_deadline.is_some()
                );
            }
        }
    }

    /// CR 508.3a + CR 702.16j: a payoff-only proposal against a protected
    /// opponent never outscores a proposal that deals damage, however much more
    /// threatening the protected opponent is. P1 has The One Ring's protection,
    /// a full grip and a tapped army; P2 is open and quiet. Inferno Titan and
    /// Grizzly Bears both attack P2.
    #[test]
    fn protected_high_threat_opponent_does_not_draw_the_attack() {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::free_for_all(),
            3,
            42,
        );
        scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
        let titan = scenario.add_real_card(
            P0,
            "Inferno Titan",
            Zone::Battlefield,
            crate::test_support::shared_integration_card_db(),
        );
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for player in &mut state.players {
            player.life = 40;
        }
        state.players[2].life = 20;
        for attacker in [titan, bears] {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        for _ in 0..4 {
            let threat = add_creature(&mut state, PlayerId(1), "Dragon", 6, 6, vec![]);
            state.objects.get_mut(&threat).unwrap().tapped = true;
        }
        for _ in 0..7 {
            let card_id = CardId(state.next_object_id);
            create_object(
                &mut state,
                card_id,
                PlayerId(1),
                "Card in hand".to_string(),
                Zone::Hand,
            );
        }
        grant_protection_from_everything(&mut state, PlayerId(1));
        let threat = |target| threat_level(&state, PlayerId(0), target);
        assert!(
            (0.5 + threat(PlayerId(1))) / (0.5 + threat(PlayerId(2))) > 4.0 / 3.0,
            "P1 must be threatening enough that a damage stand-in would pull the attack"
        );

        let attacks = choose_from_engine_prompt(&mut state);
        let mut sorted = attacks.clone();
        sorted.sort();
        let mut expected = vec![
            (titan, AttackTarget::Player(PlayerId(2))),
            (bears, AttackTarget::Player(PlayerId(2))),
        ];
        expected.sort();
        assert_eq!(sorted, expected, "got {attacks:?}");
    }

    /// A two-player state at P0's declare-attackers step, with P0's creatures
    /// ready to attack.
    fn ready_two_player_state(scenario: GameScenario, attackers: &[ObjectId]) -> GameState {
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        for attacker in attackers {
            let object = state.objects.get_mut(attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        state
    }

    /// CR 508.3a + CR 702.16j + CR 704.5a: a self attack trigger that harms
    /// its controller, or helps only the defending player, is no reason to
    /// attack a player who prevents the damage. Ebonblade Reaper's "you lose
    /// half your life" at 1 life would lose the game; Goblin Guide's trigger
    /// can give the defender a land. Both stay home. Reaper's harm also vetoes
    /// a friendly Druids' Repository's charge counter.
    #[test]
    fn harmful_or_defender_only_attack_trigger_is_no_reason_to_attack() {
        // Verbatim local MTGJSON Oracle.
        let mut scenario = GameScenario::new();
        let reaper = scenario
            .add_creature_from_oracle(P0, "Ebonblade Reaper", 1, 1, "Whenever this creature attacks, you lose half your life, rounded up.\nWhenever this creature deals combat damage to a player, that player loses half their life, rounded up.")
            .id();
        let mut state = ready_two_player_state(scenario, &[reaper]);
        state.players[0].life = 1;
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(!attack_trigger_payoff(
            &state,
            reaper,
            AttackTarget::Player(PlayerId(1))
        ));
        assert!(choose_from_engine_prompt(&mut state.clone()).is_empty());

        let mut scenario = GameScenario::new();
        let reaper = scenario
            .add_creature_from_oracle(P0, "Ebonblade Reaper", 1, 1, "Whenever this creature attacks, you lose half your life, rounded up.\nWhenever this creature deals combat damage to a player, that player loses half their life, rounded up.")
            .id();
        scenario.add_enchantment_from_oracle(P0, "Druids' Repository", "Whenever a creature you control attacks, put a charge counter on this enchantment.\nRemove a charge counter from this enchantment: Add one mana of any color.");
        let mut state = ready_two_player_state(scenario, &[reaper]);
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(
            !attack_trigger_payoff(&state, reaper, AttackTarget::Player(PlayerId(1))),
            "the controller's life loss vetoes the charge counter"
        );
        assert!(choose_from_engine_prompt(&mut state).is_empty());

        let (mut state, guide) = state_with_real_attacker("Goblin Guide");
        assert!(!attack_trigger_payoff(
            &state,
            guide,
            AttackTarget::Player(PlayerId(1))
        ));
        assert_eq!(
            choose_from_engine_prompt(&mut state.clone()),
            vec![(guide, AttackTarget::Player(PlayerId(1)))],
            "control: an unprotected defender takes the damage"
        );
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(choose_from_engine_prompt(&mut state).is_empty());
    }

    /// CR 107.14 + CR 508.3a + CR 702.16j: Aethergeode Miner's attack gives
    /// its controller two energy even when protection prevents combat damage.
    #[test]
    fn energy_attack_payoff_attacks_a_protected_player_and_resolves() {
        let mut scenario = GameScenario::new();
        let miner = scenario
            .add_creature_from_oracle(
                P0,
                "Aethergeode Miner",
                3,
                1,
                "Whenever this creature attacks, you get {E}{E} (two energy counters).\nPay {E}{E}: Exile this creature, then return it to the battlefield under its owner's control.",
            )
            .id();
        let mut state = ready_two_player_state(scenario, &[miner]);
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert_eq!(state.players[0].energy, 0);

        for comparison_deadline in [Some(Deadline::none()), None] {
            let mut state = state.clone();
            let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
            let WaitingFor::DeclareAttackers {
                valid_attacker_ids,
                valid_attack_targets_by_attacker: Some(targets),
                ..
            } = &state.waiting_for
            else {
                panic!("the engine must issue the attacker's legal targets")
            };
            assert!(valid_attacker_ids.contains(&miner));
            assert!(targets[&miner].contains(&AttackTarget::Player(PlayerId(1))));
            assert_eq!(attacks, vec![(miner, AttackTarget::Player(PlayerId(1)))]);

            let after = declare_and_resolve_unblocked(state, &attacks);
            assert_eq!(after.players[0].energy, 2);
            assert_eq!(after.players[1].energy, 0);
            assert_eq!(after.players[1].life, 20);
            assert!(after.stack.is_empty());
            assert!(after.resolution_stack.is_empty());
            assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    /// CR 508.3a + CR 603.2 + CR 702.16j: a friendly permanent's "whenever a
    /// creature you control attacks" pays off even when the defender prevents
    /// the damage. A vanilla Grizzly Bears attacks a protected player for
    /// Druids' Repository's charge counter and for Mardu Ascendancy's Goblin
    /// token, and each resolves; Beastmaster Ascension's quest counter is
    /// recognized too. Without such a permanent the Bears stay home.
    #[test]
    fn friendly_attack_trigger_payoff_attacks_a_protected_player() {
        // Control: no observer, so the attack does nothing.
        let mut scenario = GameScenario::new();
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut state = ready_two_player_state(scenario, &[bears]);
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(!attack_trigger_payoff(
            &state,
            bears,
            AttackTarget::Player(PlayerId(1))
        ));
        assert!(choose_from_engine_prompt(&mut state).is_empty());

        // Verbatim local MTGJSON Oracle.
        for (name, oracle) in [
            ("Druids' Repository", "Whenever a creature you control attacks, put a charge counter on this enchantment.\nRemove a charge counter from this enchantment: Add one mana of any color."),
            ("Mardu Ascendancy", "Whenever a nontoken creature you control attacks, create a 1/1 red Goblin creature token that's tapped and attacking.\nSacrifice this enchantment: Creatures you control get +0/+3 until end of turn."),
            ("Beastmaster Ascension", "Whenever a creature you control attacks, you may put a quest counter on this enchantment.\nAs long as this enchantment has seven or more quest counters on it, creatures you control get +5/+5."),
        ] {
            let mut scenario = GameScenario::new();
            let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
            let observer = scenario.add_enchantment_from_oracle(P0, name, oracle).id();
            let mut state = ready_two_player_state(scenario, &[bears]);
            grant_protection_from_everything(&mut state, PlayerId(1));
            assert!(attack_trigger_payoff(&state, bears, AttackTarget::Player(PlayerId(1))), "{name} pays off");

            let attacks = choose_from_engine_prompt(&mut state);
            assert_eq!(
                attacks,
                vec![(bears, AttackTarget::Player(PlayerId(1)))],
                "{name}"
            );
            match name {
                "Druids' Repository" => {
                    let after = declare_and_resolve_unblocked(state, &attacks);
                    assert_eq!(
                        after.objects[&observer]
                            .counters(Reader::Outside)
                            .get(&engine::types::counter::CounterType::Generic(
                                "charge".to_string()
                            ))
                            .copied(),
                        Some(1),
                        "the charge counter must resolve"
                    );
                }
                "Mardu Ascendancy" => {
                    let after = declare_and_resolve_unblocked(state, &attacks);
                    assert!(
                        after.battlefield.iter().any(|id| {
                            let object = &after.objects[id];
                            object.is_token && object.name == "Goblin" && object.controller == P0
                        }),
                        "the Goblin token must resolve"
                    );
                }
                // "You may put a quest counter" asks a question mid-combat;
                // recognizing the payoff is the claim here.
                _ => {}
            }
        }
    }

    /// CR 508.3a + CR 119.3 + CR 702.16j: life loss isn't damage, so "each
    /// opponent loses 1 life and you gain 1 life" lands on a protected player.
    /// Sanguine Syphoner attacks one, and both life changes resolve.
    #[test]
    fn drain_attack_trigger_attacks_a_protected_player() {
        // Verbatim local MTGJSON Oracle.
        let mut scenario = GameScenario::new();
        let syphoner = scenario
            .add_creature_from_oracle(
                P0,
                "Sanguine Syphoner",
                1,
                3,
                "Whenever this creature attacks, each opponent loses 1 life and you gain 1 life.",
            )
            .id();
        let mut state = ready_two_player_state(scenario, &[syphoner]);
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(attack_trigger_payoff(
            &state,
            syphoner,
            AttackTarget::Player(PlayerId(1))
        ));

        let attacks = choose_from_engine_prompt(&mut state);
        assert_eq!(attacks, vec![(syphoner, AttackTarget::Player(PlayerId(1)))]);
        let after = declare_and_resolve_unblocked(state, &attacks);
        assert_eq!(after.players[1].life, 19);
        assert_eq!(after.players[0].life, 21);
    }

    /// CR 508.3a + CR 701.21a + CR 702.16j: Daemogoth Titan's "sacrifice a
    /// creature" is a sacrifice of the attacker's own, so against a player
    /// who prevents its damage the Titan stays home rather than feed a
    /// creature to an attack that does nothing.
    #[test]
    fn self_sacrifice_attack_trigger_is_no_reason_to_attack() {
        // Verbatim local MTGJSON Oracle.
        let mut scenario = GameScenario::new();
        let titan = scenario
            .add_creature_from_oracle(
                P0,
                "Daemogoth Titan",
                11,
                10,
                "Whenever this creature attacks or blocks, sacrifice a creature.",
            )
            .id();
        scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        let mut state = ready_two_player_state(scenario, &[titan]);
        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(!attack_trigger_payoff(
            &state,
            titan,
            AttackTarget::Player(PlayerId(1))
        ));
        assert!(
            !choose_from_engine_prompt(&mut state)
                .iter()
                .any(|&(id, _)| id == titan),
            "the Titan stays home"
        );
    }

    /// CR 508.3a + CR 603.2: a self attack trigger restricted to whom it
    /// attacks is weighed per proposed attack. Preacher of the Schism's token
    /// trigger matches an attack on the player with the most life, and not one
    /// on a player with less.
    #[test]
    fn attack_trigger_with_a_target_restriction_matches_per_attack() {
        // Verbatim local MTGJSON Oracle.
        let mut scenario = GameScenario::new();
        let preacher = scenario
            .add_creature_from_oracle(P0, "Preacher of the Schism", 2, 4, "Deathtouch
Whenever this creature attacks the player with the most life or tied for most life, create a 1/1 white Vampire creature token with lifelink.
Whenever this creature attacks while you have the most life or are tied for most life, you draw a card and you lose 1 life.")
            .with_keyword(Keyword::Deathtouch)
            .id();
        let mut state = ready_two_player_state(scenario, &[preacher]);
        let source = state.objects[&preacher].clone();
        let restricted = source
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.definition.clone())
            .find(|trigger| trigger.valid_target.is_some())
            .expect("the most-life trigger carries a target restriction");
        let matches = |state: &GameState| {
            engine::game::triggers::attack_trigger_matches_attack(
                state,
                &source,
                &restricted,
                preacher,
                AttackTarget::Player(PlayerId(1)),
            )
        };

        state.players[1].life = 30;
        assert!(matches(&state), "P1 has the most life");
        state.players[1].life = 10;
        assert!(!matches(&state), "P1 has less life than P0");
    }

    /// CR 603.2 + CR 702.16j: in a free-for-all where every opponent is
    /// protected, the per-defender comparison and the rollout path both carry
    /// a friendly observer's payoff and a self trigger's harm. Grizzly Bears
    /// attack for Druids' Repository's counter; Ebonblade Reaper, whose life
    /// loss outweighs that counter, stays home.
    #[test]
    fn free_for_all_carries_observer_payoffs_and_harms() {
        for comparison_deadline in [Some(Deadline::none()), None] {
            let comparison = comparison_deadline.is_some();
            for harmful in [false, true] {
                let mut scenario = GameScenario::new_with_format(
                    engine::types::format::FormatConfig::free_for_all(),
                    3,
                    42,
                );
                scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
                // Verbatim local MTGJSON Oracle.
                let attacker = if harmful {
                    scenario
                        .add_creature_from_oracle(P0, "Ebonblade Reaper", 1, 1, "Whenever this creature attacks, you lose half your life, rounded up.\nWhenever this creature deals combat damage to a player, that player loses half their life, rounded up.")
                        .id()
                } else {
                    scenario.add_creature(P0, "Grizzly Bears", 2, 2).id()
                };
                scenario.add_enchantment_from_oracle(P0, "Druids' Repository", "Whenever a creature you control attacks, put a charge counter on this enchantment.\nRemove a charge counter from this enchantment: Add one mana of any color.");
                let mut state = scenario.build().state().clone();
                state.turn_number = 2;
                let object = state.objects.get_mut(&attacker).unwrap();
                object.summoning_sick = false;
                object.entered_battlefield_turn = Some(1);
                grant_protection_from_everything(&mut state, PlayerId(1));
                grant_protection_from_everything(&mut state, PlayerId(2));

                let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
                if harmful {
                    assert!(
                        attacks.is_empty(),
                        "Reaper must stay home, got {attacks:?} (comparison={comparison})"
                    );
                } else {
                    assert!(
                        matches!(attacks[..], [(id, AttackTarget::Player(_))] if id == attacker),
                        "the Bears attack for the counter, got {attacks:?} \
                         (comparison={comparison})"
                    );
                }
            }
        }
    }

    /// CR 508.5 + CR 702.16e: when the alpha strike can finish the weakest
    /// opponent, an attacker that opponent prevents is not sent on to the
    /// primary defender, whose blockers it was never weighed against. P1 (3
    /// life) has a Runed Halo naming Grizzly Bears; Hill Giant alone finishes
    /// P1. P2, the bigger threat, holds a deathtouch blocker.
    #[test]
    fn alpha_strike_split_keeps_prevented_attackers_off_other_defenders() {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::free_for_all(),
            3,
            42,
        );
        scenario.at_phase(engine::types::phase::Phase::DeclareAttackers);
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for player in &mut state.players {
            player.life = 100;
        }
        state.players[1].life = 3;
        for attacker in [bears, giant] {
            let object = state.objects.get_mut(&attacker).unwrap();
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(1);
        }
        add_creature(
            &mut state,
            PlayerId(2),
            "Typhoid Rats",
            1,
            1,
            vec![Keyword::Deathtouch],
        );
        add_creature(&mut state, PlayerId(2), "Colossus", 8, 8, vec![]);
        add_runed_halo(&mut state, PlayerId(1), "Grizzly Bears");
        assert!(player_damage_prevented(&state, PlayerId(1), bears));
        assert_eq!(
            threat_ranked_opponents(&state, PlayerId(0), &[PlayerId(1), PlayerId(2)])[0].0,
            PlayerId(2),
            "P2 must be the primary defender, or the test proves nothing"
        );
        assert_eq!(
            assign_attack_targets(
                &state,
                PlayerId(0),
                &[PlayerId(1), PlayerId(2)],
                vec![bears, giant]
            )
            .into_iter()
            .find(|&(id, _)| id == bears),
            Some((bears, AttackTarget::Player(PlayerId(1)))),
            "the prevented Bears stay aimed at P1"
        );

        for comparison_deadline in [Some(Deadline::none()), None] {
            let mut state = state.clone();
            let attacks = choose_from_engine_prompt_with(&mut state, comparison_deadline);
            assert_eq!(
                attacks,
                vec![(giant, AttackTarget::Player(PlayerId(1)))],
                "comparison={}",
                comparison_deadline.is_some()
            );
        }
    }

    /// CR 702.16e + CR 702.16j: the raw lowest-life lethal read does not hold
    /// when that opponent prevents the damage.
    #[test]
    fn lethal_read_ignores_an_opponent_who_prevents_the_damage() {
        let mut state = setup();
        let attackers = [
            add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]),
            add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]),
        ];
        state.players[1].life = 6;
        assert!(lethal_on_damageable_opponent(
            &state,
            &[PlayerId(1)],
            &attackers
        ));

        grant_protection_from_everything(&mut state, PlayerId(1));
        assert!(damageable_opponents(&state, &[PlayerId(1)], &attackers).is_empty());
        assert!(!lethal_on_damageable_opponent(
            &state,
            &[PlayerId(1)],
            &attackers
        ));
    }

    /// CR 702.16e + CR 702.16j: in a free-for-all, a protected opponent at low
    /// life is not chosen as the defender — otherwise its "lethal" pull sends the
    /// attack there and the retarget lands it on an opponent whose blocks were
    /// never evaluated (here P2's deathtouch wall). The attack goes to the
    /// open-board opponent instead.
    #[test]
    fn free_for_all_never_chooses_a_protected_defender() {
        let mut state = setup_multiplayer(4);
        add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        state.players[1].life = 3;
        grant_protection_from_everything(&mut state, PlayerId(1));
        add_creature(
            &mut state,
            PlayerId(2),
            "Wall",
            0,
            8,
            vec![Keyword::Deathtouch, Keyword::Defender],
        );

        let attacks = choose_from_engine_prompt(&mut state);
        assert!(!attacks.is_empty(), "the open board is worth attacking");
        assert!(
            attacks
                .iter()
                .all(|(_, target)| *target == AttackTarget::Player(PlayerId(3))),
            "every attack must go to the open-board opponent, got {attacks:?}"
        );
    }

    /// CR 702.16e + CR 702.16j: a protected opponent's low life is not a lethal
    /// read, so the crackback check still runs. P1 prevents all damage, so P0's
    /// 6 power can't kill it at 2; its untapped 5/5s swing back for 10 into
    /// P0's 8. Reading lethal from raw life skipped crackback pruning and sent
    /// both attackers at P2.
    #[test]
    fn protected_low_life_opponent_is_not_a_lethal_read() {
        let mut state = setup_multiplayer(3);
        state.players[0].life = 8;
        add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(0), "Bear", 3, 3, vec![]);
        state.players[1].life = 2;
        add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);
        add_creature(&mut state, PlayerId(1), "Giant", 5, 5, vec![]);
        grant_protection_from_everything(&mut state, PlayerId(1));

        let attacks = choose_from_engine_prompt_with(&mut state, None);
        assert_eq!(
            attacks.len(),
            1,
            "one Bear must stay home against the 10-power swing-back, got {attacks:?}"
        );
        assert!(attacks
            .iter()
            .all(|(_, target)| *target == AttackTarget::Player(PlayerId(2))));
    }

    #[test]
    fn torment_first_strike_shrink_saves_the_blocker_when_counters_can_land() {
        use engine::game::scenario::{GameScenario, P0, P1};

        for torment in [false, true] {
            let mut scenario = GameScenario::new();
            let attacker = scenario.add_creature(P0, "Rumbling Baloth", 4, 4).id();
            let blocker = scenario.add_creature(P1, "Rhox Pikemaster", 3, 3)
                .from_oracle_text_with_keywords(
                    &["First strike"],
                    "First strike (This creature deals combat damage before creatures without first strike.)\nOther Soldier creatures you control have first strike.",
                ).id();
            if torment {
                scenario.add_enchantment_from_oracle(
                    P0, "Everlasting Torment",
                    "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
                );
            }
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            let state = runner.state();
            assert!(state.objects[&blocker].has_keyword(&Keyword::FirstStrike));
            assert_eq!(
                evaluate_block_outcome(
                    &mut CombatDamageForecast::new(state),
                    &state.objects[&blocker],
                    &state.objects[&attacker]
                ),
                Some((false, torment)),
            );
        }
    }

    fn combat_work_board(
        count: usize,
        torment: bool,
    ) -> (engine::game::scenario::GameRunner, Vec<ObjectId>) {
        use engine::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let attackers = (0..count)
            .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
            .collect();
        for _ in 0..count {
            scenario.add_creature(P1, "Hill Giant", 3, 3);
        }
        if torment {
            scenario.add_enchantment_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ));
        (runner, attackers)
    }

    #[test]
    fn torment_combat_work_blocker_decision() {
        use engine::game::replacement::measure_replacement_work;
        use engine::game::scenario::P1;

        let measure = |count, torment| {
            let (mut runner, attackers) = combat_work_board(count, torment);
            let attacks: Vec<_> = attackers
                .iter()
                .map(|&id| (id, AttackTarget::Player(P1)))
                .collect();
            runner
                .declare_attackers(&attacks)
                .expect("declare the full attack");
            for _ in 0..4 {
                if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                    break;
                }
                runner
                    .pass_holding_team()
                    .expect("pass through attack priority");
            }
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::DeclareBlockers { player: P1, .. }
                ),
                "expected P1 to declare blocks, got {:?}",
                runner.state().waiting_for
            );
            let (blocks, work) =
                measure_replacement_work(|| choose_blockers(runner.state(), P1, &attackers));
            assert_eq!(blocks.len(), attackers.len());
            runner
                .declare_blockers(&blocks)
                .expect("the AI's blocks must be legal");
            work
        };
        for count in [8, 24, 40] {
            let baseline = measure(count, false);
            let work = measure(count, true);
            assert_eq!(work.static_walks, baseline.static_walks + 1);
            assert_eq!(work.index_rebuilds, 1);
            assert_eq!(work.legacy_object_scans, 0);
        }
    }

    #[test]
    fn torment_combat_work_attack_preview() {
        use engine::game::derived_views::derive_views;
        use engine::game::replacement::measure_replacement_work;
        use engine::game::scenario::P0;

        let measure = |count, torment| {
            let (runner, attackers) = combat_work_board(count, torment);
            let (views, work) = measure_replacement_work(|| derive_views(runner.state(), Some(P0)));
            assert_eq!(views.unblocked_attack_previews.len(), attackers.len());
            for id in attackers {
                let preview = &views.unblocked_attack_previews[&id];
                assert_eq!(preview.damage, 2);
                assert_eq!(preview.life_loss_by_target["Player-1"], 2);
            }
            work
        };
        for count in [8, 24, 40] {
            let baseline = measure(count, false);
            let work = measure(count, true);
            assert_eq!(work.static_walks, baseline.static_walks);
            assert_eq!(work.index_rebuilds, 0);
            assert_eq!(work.legacy_object_scans, 0);
        }
    }

    #[test]
    fn torment_gang_blocks_only_when_counters_can_land() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::parse_mtgjson_mana_cost;

        for forbids_counters in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.with_life(P1, 20);
            scenario.add_enchantment_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
            let attacker = if forbids_counters {
                scenario
                    .add_creature_from_oracle(
                        P0,
                        "Melira's Keepers",
                        4,
                        4,
                        "This creature can't have counters put on it.",
                    )
                    .with_mana_cost(parse_mtgjson_mana_cost("{4}{G}"))
                    .id()
            } else {
                scenario
                    .add_creature(P0, "Rumbling Baloth", 4, 4)
                    .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}{G}"))
                    .id()
            };
            let bears = [0, 1].map(|_| {
                scenario
                    .add_creature(P1, "Grizzly Bears", 2, 2)
                    .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
                    .id()
            });
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            let assignments = choose_blockers(runner.state(), P1, &[attacker]);
            if forbids_counters {
                assert!(assignments.is_empty(), "{assignments:?}");
            } else {
                assert_eq!(assignments.len(), 2, "{assignments:?}");
                assert!(bears
                    .iter()
                    .all(|&bear| assignments.contains(&(bear, attacker))));
            }
        }
    }

    #[test]
    fn torment_block_exchange_preserves_deathtouch_against_meliras_keepers() {
        use engine::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        scenario.add_enchantment_from_oracle(
            P0, "Everlasting Torment",
            "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
        );
        let keepers = scenario
            .add_creature_from_oracle(
                P0,
                "Melira's Keepers",
                4,
                4,
                "This creature can't have counters put on it.",
            )
            .id();
        let rats = scenario
            .add_creature(P1, "Typhoid Rats", 1, 1)
            .from_oracle_text_with_keywords(
                &["Deathtouch"],
                "Deathtouch (Any amount of damage this deals to a creature is enough to destroy it.)",
            )
            .id();
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        let state = runner.state();
        assert!(state.objects[&rats].has_keyword(&Keyword::Deathtouch));
        assert_eq!(
            evaluate_block_outcome(
                &mut CombatDamageForecast::new(state),
                &state.objects[&rats],
                &state.objects[&keepers]
            ),
            Some((true, false)),
        );
    }

    #[test]
    fn torment_meliras_keepers_prohibition_leaves_block_exchange_unknown() {
        assert_torment_block_exchange_unknown(true);
    }

    #[test]
    fn torment_vizier_replacement_leaves_block_exchange_unknown() {
        assert_torment_block_exchange_unknown(false);
    }

    fn assert_torment_block_exchange_unknown(prohibition: bool) {
        use engine::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        scenario.add_enchantment_from_oracle(
                P0,
                "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
        let (attacker, blocker) = if prohibition {
            let keepers = scenario
                .add_creature_from_oracle(
                    P0,
                    "Melira's Keepers",
                    4,
                    4,
                    "This creature can't have counters put on it.",
                )
                .id();
            let rhox = scenario.add_creature(P1, "Rhox Pikemaster", 3, 3)
                    .from_oracle_text_with_keywords(
                        &["First strike"],
                        "First strike (This creature deals combat damage before creatures without first strike.)\nOther Soldier creatures you control have first strike.",
                    ).id();
            (keepers, rhox)
        } else {
            let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
            scenario.add_creature_from_oracle(
                    P0, "Vizier of Remedies", 2, 1,
                    "If one or more -1/-1 counters would be put on a creature you control, that many -1/-1 counters minus one are put on it instead.",
                );
            let knight = scenario.add_creature(P1, "White Knight", 2, 2)
                    .from_oracle_text_with_keywords(
                        &["First strike", "Protection"],
                        "First strike (This creature deals combat damage before creatures without first strike.)\nProtection from black (This creature can't be blocked, targeted, dealt damage, or enchanted by anything black.)",
                    ).id();
            (giant, knight)
        };
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        let state = runner.state();
        assert!(state.objects[&blocker].has_keyword(&Keyword::FirstStrike));
        assert_eq!(
            evaluate_block_outcome(
                &mut CombatDamageForecast::new(state),
                &state.objects[&blocker],
                &state.objects[&attacker]
            ),
            None,
            "counter placement can change for {}",
            state.objects[&attacker].name,
        );
    }

    const GATE_P2: PlayerId = PlayerId(2);
    const GATE_P3: PlayerId = PlayerId(3);
    const GATE_TIGER: &str = "This creature can't be blocked by more than one creature.";
    const GATE_COURTLY: &str =
        "{T}: Target creature attacks this turn if able.\n{T}: Target creature blocks this turn if able.";

    /// Q4's board, shared by the gate pins: Tiger (max 1) attacks P3;
    /// P2 holds one Bear, P3 holds one Bear mandated by Courtly
    /// Provocateur. Returns the runner at P2's DeclareBlockers wait plus
    /// the (p2_bear, tiger) steal pair.
    fn gate_team_max_board() -> (engine::game::scenario::GameRunner, ObjectId, ObjectId) {
        use engine::game::engine as game_engine;
        use engine::game::scenario::{GameRunner, GameScenario, P0};
        use engine::types::format::FormatConfig;
        use engine::types::game_state::WaitingFor;
        use engine::types::phase::Phase;

        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        let tiger = sc
            .add_creature_from_oracle(PlayerId(0), "Stalking Tiger", 3, 3, GATE_TIGER)
            .id();
        let p2_bear = sc.add_creature(GATE_P2, "P2 Bear", 2, 2).id();
        let p3_bear = sc.add_creature(GATE_P3, "P3 Bear", 2, 2).id();
        let courtly = sc
            .add_creature_from_oracle(GATE_P3, "Courtly Provocateur", 1, 1, GATE_COURTLY)
            .id();
        let mut runner: GameRunner = sc.build();
        runner.pass_holding_team().expect("active team passes");
        game_engine::apply(runner.state_mut(), GATE_P2, GameAction::PassPriority)
            .expect("P2 passes to P3");
        runner.activate(courtly, 1).target_object(p3_bear).resolve();
        runner.advance_until_stack_empty();
        for _ in 0..40 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                break;
            }
            match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    runner
                        .pass_holding_team()
                        .expect("the holding team passes priority");
                }
                other => panic!("expected priority or declare attackers, got {other:?}"),
            }
        }
        game_engine::apply(
            runner.state_mut(),
            P0,
            GameAction::DeclareAttackers {
                attacks: vec![(tiger, AttackTarget::Player(GATE_P3))],
                bands: Vec::new(),
            },
        )
        .expect("P0 attacks P3 with Tiger");
        for _ in 0..40 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ) {
                break;
            }
            match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    runner
                        .pass_holding_team()
                        .expect("the holding team passes priority");
                }
                other => panic!("expected priority or declare blockers, got {other:?}"),
            }
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player, .. } if player == GATE_P2
            ),
            "reach: P2 declares first, got {:?}",
            runner.state().waiting_for
        );
        (runner, p2_bear, tiger)
    }

    #[test]
    fn gate_reroutes_team_max_rejected_steal_to_decline() {
        let (runner, p2_bear, tiger) = gate_team_max_board();
        let steal = GameAction::DeclareBlockers {
            assignments: vec![(p2_bear, tiger)],
        };
        let error = engine::game::combat::validate_blockers_for_player(
            runner.state(),
            GATE_P2,
            &[(p2_bear, tiger)],
        )
        .expect_err("reach: the steal fails validation");
        assert!(
            format!("{error:?}").contains("team block requirement"),
            "reach: the rejection is the team-maximum check, got {error:?}"
        );
        match gate_blocker_declaration(runner.state(), GATE_P2, steal) {
            GameAction::DeclareBlockers { assignments } => assert!(
                assignments.is_empty(),
                "the gate reroutes the rejected steal to the decline, got {assignments:?}"
            ),
            other => panic!("expected a block declaration, got {other:?}"),
        }
    }

    #[test]
    fn gate_passes_through_a_valid_declaration() {
        let (runner, _, _) = gate_team_max_board();
        let decline = GameAction::DeclareBlockers {
            assignments: Vec::new(),
        };
        match gate_blocker_declaration(runner.state(), GATE_P2, decline) {
            GameAction::DeclareBlockers { assignments } => assert!(
                assignments.is_empty(),
                "a legal decline passes through untouched, got {assignments:?}"
            ),
            other => panic!("expected a block declaration, got {other:?}"),
        }
    }

    #[test]
    fn gate_passes_through_a_legal_cross_head_block() {
        // Tiger attacks P2's own head, so no mandate binds P3's Bear
        // (blocker-side mandates are own-head-scoped) and P2's block is
        // legal: the gate must not invent a rejection.
        use engine::game::engine as game_engine;
        use engine::game::scenario::{GameScenario, P0};
        use engine::types::format::FormatConfig;
        use engine::types::game_state::WaitingFor;
        use engine::types::phase::Phase;

        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        let tiger = sc
            .add_creature_from_oracle(PlayerId(0), "Stalking Tiger", 3, 3, GATE_TIGER)
            .id();
        let p2_bear = sc.add_creature(GATE_P2, "P2 Bear", 2, 2).id();
        let p3_bear = sc.add_creature(GATE_P3, "P3 Bear", 2, 2).id();
        let courtly = sc
            .add_creature_from_oracle(GATE_P3, "Courtly Provocateur", 1, 1, GATE_COURTLY)
            .id();
        let mut runner = sc.build();
        runner.pass_holding_team().expect("active team passes");
        game_engine::apply(runner.state_mut(), GATE_P2, GameAction::PassPriority)
            .expect("P2 passes to P3");
        runner.activate(courtly, 1).target_object(p3_bear).resolve();
        runner.advance_until_stack_empty();
        for _ in 0..40 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                break;
            }
            match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    runner
                        .pass_holding_team()
                        .expect("the holding team passes priority");
                }
                other => panic!("expected priority or declare attackers, got {other:?}"),
            }
        }
        game_engine::apply(
            runner.state_mut(),
            P0,
            GameAction::DeclareAttackers {
                attacks: vec![(tiger, AttackTarget::Player(GATE_P2))],
                bands: Vec::new(),
            },
        )
        .expect("P0 attacks P2 with Tiger");
        for _ in 0..40 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ) {
                break;
            }
            match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    runner
                        .pass_holding_team()
                        .expect("the holding team passes priority");
                }
                other => panic!("expected priority or declare blockers, got {other:?}"),
            }
        }
        let steal = GameAction::DeclareBlockers {
            assignments: vec![(p2_bear, tiger)],
        };
        match gate_blocker_declaration(runner.state(), GATE_P2, steal) {
            GameAction::DeclareBlockers { assignments } => assert_eq!(
                assignments,
                vec![(p2_bear, tiger)],
                "a legal block passes through untouched"
            ),
            other => panic!("expected a block declaration, got {other:?}"),
        }
    }

    /// CR 509.1c + CR 805.10d: when no strict declaration validates, the gate
    /// falls back to the engine's last-resort offer, the AI decision contract
    /// accepts that offer, and apply moves the game on to the teammate. The
    /// first attacker must be blocked and "can't be blocked unless all
    /// creatures defending player controls block it". No printed card has
    /// both; Tromokratis has the restriction, and Predatory Impetus on it adds
    /// the requirement.
    #[test]
    fn gate_falls_back_to_last_resort_offer_when_budgets_exhaust() {
        use engine::types::format::FormatConfig;
        use engine::types::phase::Phase;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareBlockers;
        let attacker_a = add_creature(
            &mut state,
            PlayerId(0),
            "All-or-None Attacker",
            7,
            7,
            vec![],
        );
        {
            let object = state.objects.get_mut(&attacker_a).unwrap();
            object.static_definitions.push(StaticDefinition::new(
                StaticMode::CantBeBlockedUnlessAllBlock,
            ));
            object
                .static_definitions
                .push(StaticDefinition::new(StaticMode::MustBeBlocked {
                    by: None,
                }));
        }
        let attacker_b = add_creature(&mut state, PlayerId(0), "Second Attacker", 2, 2, vec![]);
        state
            .objects
            .get_mut(&attacker_b)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::MustBeBlocked {
                by: None,
            }));
        let _p2_a = add_creature(&mut state, GATE_P2, "P2 A", 2, 2, vec![]);
        let _p2_b = add_creature(&mut state, GATE_P2, "P2 B", 2, 2, vec![]);
        let _p3_c = add_creature(&mut state, GATE_P3, "P3 C", 2, 2, vec![]);
        state.combat = Some(CombatState {
            attackers: vec![
                AttackerInfo::attacking_player(attacker_a, GATE_P2),
                AttackerInfo::attacking_player(attacker_b, GATE_P2),
            ],
            ..Default::default()
        });
        state.waiting_for = WaitingFor::DeclareBlockers {
            player: GATE_P2,
            valid_blocker_ids: Vec::new(),
            valid_block_targets: Default::default(),
            block_requirements: Default::default(),
            blocker_constraints: Default::default(),
            must_be_blocked_targets: Default::default(),
            block_capacities: Default::default(),
            block_draft_rooms: Default::default(),
        };

        engine::game::combat::with_block_witness_budgets_for_test(0, 0, || {
            let contract = engine::ai_support::AiDecisionContract::issue(&state, GATE_P2);
            engine::game::perf_counters::reset();
            let action = gate_blocker_declaration(
                &state,
                GATE_P2,
                GameAction::DeclareBlockers {
                    assignments: Vec::new(),
                },
            );
            let GameAction::DeclareBlockers { assignments } = &action else {
                panic!("expected a block declaration, got {action:?}");
            };
            assert!(
                !assignments.is_empty(),
                "the gate must fall back to the non-empty last-resort offer"
            );
            // The gate must also check the matching offer itself: given the
            // offer, it returns it unchanged and records nothing.
            let regated = gate_blocker_declaration(&state, GATE_P2, action.clone());
            assert_eq!(
                regated, action,
                "the gate returns the matching last-resort offer unchanged"
            );
            assert_eq!(
                engine::game::perf_counters::snapshot().block_last_resort_offer_accepted,
                0,
                "checking the matching offer through the gate records nothing"
            );
            assert!(
                contract.contains_action(&state, &action),
                "the AI decision contract must accept the last-resort offer"
            );
            assert_eq!(
                engine::game::perf_counters::snapshot().block_last_resort_offer_accepted,
                0,
                "checking the offer through the contract records nothing"
            );
            engine::game::engine::apply(&mut state, GATE_P2, action)
                .expect("apply accepts the last-resort offer");
            assert_eq!(
                engine::game::perf_counters::snapshot().block_last_resort_offer_accepted,
                1,
                "apply records the last-resort acceptance once"
            );
            assert!(
                matches!(
                    state.waiting_for,
                    WaitingFor::DeclareBlockers { player, .. } if player == GATE_P3
                ),
                "the game moves on to the teammate, got {:?}",
                state.waiting_for
            );
        });
    }

    /// Real cards on the battlefield, able to attack, with the layer-written
    /// damage basis (CR 613.11) in place. Returns the ids in `cards` order.
    fn real_card_board(cards: &[(PlayerId, &str)]) -> (GameState, Vec<ObjectId>) {
        real_card_board_with_hand(2, cards, &[])
    }

    /// `real_card_board` for `players` players, with P0 holding `hand`, whose ids
    /// follow the board's.
    fn real_card_board_with_hand(
        players: u8,
        cards: &[(PlayerId, &str)],
        hand: &[&str],
    ) -> (GameState, Vec<ObjectId>) {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let ids: Vec<ObjectId> = cards
            .iter()
            .map(|&(player, name)| (player, name, Zone::Battlefield))
            .chain(hand.iter().map(|&name| (PlayerId(0), name, Zone::Hand)))
            .map(|(player, name, zone)| {
                scenario.add_real_card(
                    player,
                    name,
                    zone,
                    crate::test_support::shared_integration_card_db(),
                )
            })
            .collect();
        let mut state = scenario.build().state().clone();
        state.turn_number = 2;
        for id in &ids[..cards.len()] {
            state.objects.get_mut(id).unwrap().entered_battlefield_turn = Some(1);
        }
        engine::game::layers::evaluate_layers(&mut state);
        (state, ids)
    }

    /// The declaration `choose_action` submits for `player`, asserted equal
    /// across three seeds and two difficulties.
    fn stable_combat_choice(state: &GameState, player: PlayerId) -> GameAction {
        let mut choices = Vec::new();
        for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
            for seed in [1, 7, 42] {
                let config = create_config(difficulty, Platform::Native).into_measurement(seed);
                let mut rng = SmallRng::seed_from_u64(seed);
                choices.push(
                    crate::search::choose_action(state, player, &config, &mut rng)
                        .expect("a combat declaration"),
                );
            }
        }
        assert!(
            choices.iter().all(|choice| choice == &choices[0]),
            "every seed and difficulty must agree, got {choices:?}"
        );
        choices.swap_remove(0)
    }

    /// The attackers P0's `choose_action` declares from the engine's own prompt.
    fn declared_attackers(state: &mut GameState) -> Vec<ObjectId> {
        declared_attacks(state)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// The attack P0's `choose_action` declares from the engine's own prompt.
    fn declared_attacks(state: &mut GameState) -> Vec<(ObjectId, AttackTarget)> {
        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        let action = stable_combat_choice(state, PlayerId(0));
        let GameAction::DeclareAttackers { attacks, .. } = action else {
            panic!("expected an attack declaration, got {action:?}");
        };
        attacks
    }

    /// P0 attacks P1 with `attackers` through the engine; returns the blocks
    /// P1's `choose_action` declares.
    fn declared_blocks(state: GameState, attackers: &[ObjectId]) -> Vec<(ObjectId, ObjectId)> {
        let mut runner = engine::game::scenario::GameRunner::from_state(state);
        runner.pass_both_players();
        let attacks: Vec<(ObjectId, AttackTarget)> = attackers
            .iter()
            .map(|&id| (id, AttackTarget::Player(PlayerId(1))))
            .collect();
        runner
            .declare_attackers(&attacks)
            .expect("the engine accepts the attack");
        for _ in 0..4 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ) {
                break;
            }
            runner.pass_both_players();
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player, .. } if player == PlayerId(1)
            ),
            "never reached the block prompt: {:?}",
            runner.state().waiting_for
        );
        let action = stable_combat_choice(runner.state(), PlayerId(1));
        let GameAction::DeclareBlockers { assignments } = action else {
            panic!("expected a block declaration, got {action:?}");
        };
        assignments
    }

    /// CR 510.1a + CR 613.11: under Felothar the Steadfast a 0/4 Wall assigns 4,
    /// so the AI swings its Walls into an open board.
    #[test]
    fn walls_attack_when_they_assign_damage_equal_to_toughness() {
        let walls = [(PlayerId(0), "Wall of Omens"); 3];

        // Reach guard: defender keeps the same Walls home without Felothar.
        let (state, _) = real_card_board(&walls);
        assert!(engine::game::combat::get_valid_attacker_ids(&state).is_empty());

        let mut cards = vec![(PlayerId(0), "Felothar the Steadfast")];
        cards.extend(walls);
        let (mut state, ids) = real_card_board(&cards);
        state.objects.get_mut(&ids[0]).unwrap().tapped = true;
        assert_eq!(declared_attackers(&mut state), ids[1..].to_vec());
    }

    /// CR 510.1a: a Wall under its controller's Felothar kills what it blocks,
    /// so a Hill Giant stays home; against the same Wall alone (raw power 0) or
    /// with nothing to block it, the Giant's attack costs nothing.
    #[test]
    fn a_wall_that_assigns_toughness_deters_a_losing_attack() {
        let board = |felothar: bool, wall_tapped: bool| {
            let mut cards = vec![(PlayerId(0), "Hill Giant"), (PlayerId(1), "Wall of Omens")];
            if felothar {
                cards.push((PlayerId(1), "Felothar the Steadfast"));
            }
            let (mut state, ids) = real_card_board(&cards);
            state.objects.get_mut(&ids[1]).unwrap().tapped = wall_tapped;
            if felothar {
                state.objects.get_mut(&ids[2]).unwrap().tapped = true;
            }
            let giant = ids[0];
            let exchange = evaluate_block_outcome(
                &mut CombatDamageForecast::new(&state),
                &state.objects[&ids[1]],
                &state.objects[&giant],
            );
            (declared_attackers(&mut state), giant, exchange)
        };

        let (attackers, _, exchange) = board(true, false);
        assert!(attackers.is_empty(), "got {attackers:?}");
        assert_eq!(exchange, Some((true, true)), "the Wall kills the Giant");

        let (_, _, exchange) = board(false, false);
        assert_eq!(
            exchange,
            Some((false, true)),
            "a plain 0/4 Wall kills nothing"
        );

        let (attackers, giant, _) = board(true, true);
        assert_eq!(attackers, vec![giant], "nothing can block the Giant");
    }

    /// CR 510.1a: a 0/4 Wall attacking under Felothar kills a 2/2 blocker, so
    /// the AI declines a block it would call free from raw power. Birds of
    /// Paradise under the same Felothar assign 1 and are still a free kill.
    #[test]
    fn no_free_block_on_a_wall_that_assigns_toughness() {
        for (attacker, blocks) in [("Wall of Omens", false), ("Birds of Paradise", true)] {
            let (mut state, ids) = real_card_board(&[
                (PlayerId(0), "Felothar the Steadfast"),
                (PlayerId(0), attacker),
                (PlayerId(1), "Giada, Font of Hope"),
            ]);
            state.objects.get_mut(&ids[0]).unwrap().tapped = true;
            let expected = if blocks {
                vec![(ids[2], ids[1])]
            } else {
                vec![]
            };
            assert_eq!(declared_blocks(state, &ids[1..2]), expected, "{attacker}");
        }
    }

    /// The incoming damage at stake is 8 (two Walls assigning 4 each): not worth
    /// a chump at 40 life, worth one at 8.
    #[test]
    fn chumps_walls_only_when_their_assigned_damage_threatens_life() {
        for (life, chumps) in [(40, false), (8, true)] {
            let (mut state, ids) = real_card_board(&[
                (PlayerId(0), "Felothar the Steadfast"),
                (PlayerId(0), "Wall of Omens"),
                (PlayerId(0), "Wall of Omens"),
                (PlayerId(1), "Eager Cadet"),
                (PlayerId(1), "Eager Cadet"),
            ]);
            state.objects.get_mut(&ids[0]).unwrap().tapped = true;
            state.players[1].life = life;
            let blocks = declared_blocks(state, &ids[1..3]);
            assert_eq!(!blocks.is_empty(), chumps, "at {life} life: {blocks:?}");
        }
    }

    /// CR 702.3b: three Walls under Assault Formation assign 12 but defender
    /// holds them back, so they are no threat to 12 life. Felothar lets them
    /// attack, and then they are.
    #[test]
    fn attack_objective_counts_walls_only_when_they_can_attack() {
        for (enabler, stabilizes) in [
            ("Assault Formation", false),
            ("Felothar the Steadfast", true),
        ] {
            let (mut state, ids) = real_card_board(&[
                (PlayerId(0), "Grizzly Bears"),
                (PlayerId(1), enabler),
                (PlayerId(1), "Wall of Omens"),
                (PlayerId(1), "Wall of Omens"),
                (PlayerId(1), "Wall of Omens"),
            ]);
            state.players[0].life = 12;
            assert!(
                state.objects[&ids[2]].damage_assignment_basis.is_some(),
                "{enabler} must set the Walls' damage basis"
            );
            let objective = determine_attack_objective(
                &state,
                PlayerId(0),
                &[PlayerId(1)],
                &ids[..1],
                &ids[2..],
                &AiProfile::default(),
            );
            assert_eq!(
                objective == CombatObjective::Stabilize,
                stabilizes,
                "{enabler}: {objective:?}"
            );
        }
    }

    /// CR 510.1a + CR 903.10a: Felothar has power 0 but assigns 5, which is
    /// lethal commander damage at 16 already dealt and short of it at 15.
    #[test]
    fn commander_damage_threat_reads_assigned_damage() {
        for (dealt, chumps) in [(16, true), (15, false)] {
            let (mut state, ids) = real_card_board(&[
                (PlayerId(0), "Felothar the Steadfast"),
                (PlayerId(1), "Eager Cadet"),
            ]);
            state.format_config = engine::types::format::FormatConfig::commander();
            state.players[1].life = 40;
            state.objects.get_mut(&ids[0]).unwrap().is_commander = true;
            state
                .commander_damage
                .push(engine::types::game_state::CommanderDamageEntry {
                    player: PlayerId(1),
                    commander: ids[0],
                    damage: dealt,
                });
            let blocks = choose_blockers(&state, PlayerId(1), &ids[..1]);
            assert_eq!(!blocks.is_empty(), chumps, "{dealt} dealt: {blocks:?}");
        }
    }

    /// CR 510.1a: lethal and crackback reads count Felothar's 5 assigned
    /// damage, not its power 0. Grizzly Bears without Felothar still count 2.
    #[test]
    fn lethal_and_crackback_reads_use_assigned_damage() {
        for (card, damage) in [("Felothar the Steadfast", 5), ("Grizzly Bears", 2)] {
            let (mut state, _) = real_card_board(&[(PlayerId(0), card)]);
            state.players[1].life = damage;
            assert!(is_lethal_attack_available(&state, PlayerId(0)), "{card}");
            state.players[1].life = damage + 1;
            assert!(!is_lethal_attack_available(&state, PlayerId(0)), "{card}");

            let (state, _) = real_card_board(&[(PlayerId(1), card)]);
            assert_eq!(
                crackback_damage(&state, PlayerId(0), &[PlayerId(1)], &[], None),
                damage,
                "{card}"
            );
        }
    }

    /// CR 509.1a: P0's ready Hill Giant faces P1's tapped creatures at 3 life.
    fn hill_giant_against_tapped(blockers: &[(&str, i32, i32, &str)]) -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let giant = scenario.add_creature(PlayerId(0), "Hill Giant", 3, 3).id();
        let tapped: Vec<ObjectId> = blockers
            .iter()
            .map(|&(name, power, toughness, text)| {
                scenario
                    .add_creature_from_oracle(PlayerId(1), name, power, toughness, text)
                    .id()
            })
            .collect();
        let mut state = scenario.build().state().clone();
        state.players[1].life = 3;
        for id in tapped {
            state.objects.get_mut(&id).unwrap().tapped = true;
        }
        engine::game::layers::evaluate_layers(&mut state);
        (state, giant)
    }

    const MASAKO: (&str, i32, i32, &str) = (
        "Masako the Humorless",
        2,
        1,
        "Flash\nTapped creatures you control can block as though they were untapped.",
    );

    /// CR 509.1a + CR 609.4: a tapped Masako can block, so the attack isn't a
    /// sure kill; tapped Grizzly Bears can't.
    #[test]
    fn lethal_attack_counts_blockers_that_can_block_while_tapped() {
        for (blocker, lethal) in [(MASAKO, false), (("Grizzly Bears", 2, 2, ""), true)] {
            let (state, _) = hill_giant_against_tapped(&[blocker]);
            assert_eq!(
                is_lethal_attack_available(&state, PlayerId(0)),
                lethal,
                "{}",
                blocker.0
            );
        }
    }

    /// CR 509.1a + CR 609.4: facing lethal, the AI blocks with tapped creatures
    /// only when Masako permits it.
    #[test]
    fn choose_blockers_uses_creatures_that_can_block_while_tapped() {
        let wurm = ("Craw Wurm", 6, 4, "");
        for (blockers, blocks) in [(&[MASAKO, wurm][..], true), (&[wurm][..], false)] {
            let (state, giant) = hill_giant_against_tapped(blockers);
            let chosen = choose_blockers(&state, PlayerId(1), &[giant]);
            assert_eq!(!chosen.is_empty(), blocks, "{chosen:?}");
        }
    }

    /// P0's `enabler` and five ready Walls of Omens against an empty board at
    /// 20 life, with two Forests, and Pacifism and Grizzly Bears in hand (the
    /// last two ids). The enabler is tapped, so only the Walls can attack.
    fn five_walls_board(enabler: &str) -> (GameState, Vec<ObjectId>) {
        let mut cards = vec![(PlayerId(0), enabler)];
        cards.extend([(PlayerId(0), "Wall of Omens"); 5]);
        cards.extend([(PlayerId(0), "Forest"); 2]);
        let (mut state, ids) = real_card_board_with_hand(2, &cards, &["Pacifism", "Grizzly Bears"]);
        state.objects.get_mut(&ids[0]).unwrap().tapped = true;
        (state, ids)
    }

    /// CR 702.3b + CR 510.1a: five Walls under Felothar assign 20, lethal only
    /// if all five can attack. Felothar lifts defender alone: a tapped,
    /// summoning-sick (CR 302.6) or pacified (CR 508.1c) Wall stays out. Under
    /// Assault Formation the Walls assign 20 too, but defender holds them.
    #[test]
    fn lethal_attack_counts_walls_only_when_they_can_attack() {
        let lethal = |enabler: &str, hinder: &dyn Fn(&mut GameState, &[ObjectId])| {
            let (mut state, ids) = five_walls_board(enabler);
            hinder(&mut state, &ids);
            engine::game::layers::evaluate_layers(&mut state);
            let walls: Vec<ObjectId> = ids[1..6].to_vec();
            assert_eq!(sum_power(&state, &walls), 20, "{enabler}");
            is_lethal_attack_available(&state, PlayerId(0))
        };
        let felothar = "Felothar the Steadfast";

        assert!(lethal(felothar, &|_, _| {}), "five ready Walls");
        assert!(!lethal("Assault Formation", &|_, _| {}), "held by defender");
        assert!(
            !lethal(felothar, &|state, ids| {
                state.objects.get_mut(&ids[1]).unwrap().tapped = true;
            }),
            "one Wall tapped"
        );
        assert!(
            !lethal(felothar, &|state, ids| {
                let wall = state.objects.get_mut(&ids[1]).unwrap();
                wall.summoning_sick = true;
                wall.entered_battlefield_turn = Some(state.turn_number);
            }),
            "one Wall summoning sick"
        );
        assert!(
            !lethal(felothar, &|state, ids| {
                engine::game::zones::move_to_zone(
                    state,
                    ids[8],
                    Zone::Battlefield,
                    &mut Vec::new(),
                );
                engine::game::effects::attach::attach_to(state, ids[8], ids[1]);
            }),
            "one Wall pacified"
        );

        // Without Felothar the same Walls assign their power, 0.
        let (state, _) = five_walls_board("Grizzly Bears");
        assert!(!is_lethal_attack_available(&state, PlayerId(0)));
    }

    /// The lethal Walls attack comes before a precombat Grizzly Bears; with one
    /// Wall tapped the attack isn't lethal and the Bears are cast.
    #[test]
    fn holds_a_precombat_spell_when_walls_have_lethal() {
        for (wall_tapped, casts) in [(false, false), (true, true)] {
            let (mut state, ids) = five_walls_board("Felothar the Steadfast");
            state.objects.get_mut(&ids[1]).unwrap().tapped = wall_tapped;
            let action = stable_combat_choice(&state, PlayerId(0));
            assert_eq!(
                matches!(action, GameAction::CastSpell { object_id, .. } if object_id == ids[9]),
                casts,
                "one Wall tapped: {wall_tapped}, got {action:?}"
            );
        }
    }

    /// P0's ready Weathered Sentinels (2 damage) and two Forests, with Grizzly
    /// Bears (the returned id) in hand, against opponents at `lives`. During its
    /// last turn `attacked_by` attacked P0.
    fn sentinels_board(lives: &[i32], attacked_by: Option<PlayerId>) -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new_n_player(lives.len() as u8 + 1, 42);
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let sentinels = scenario
            .add_creature_from_oracle(
                PlayerId(0),
                "Weathered Sentinels",
                2,
                5,
                "Defender, reach, vigilance, trample\nThis creature can attack players who attacked you during their last turn as though it didn't have defender.\nWhenever this creature attacks, it gets +3/+3 and gains indestructible until end of turn.",
            )
            .id();
        let db = crate::test_support::shared_integration_card_db();
        for _ in 0..2 {
            scenario.add_real_card(PlayerId(0), "Forest", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Hand, db);
        let mut state = scenario.build().state().clone();
        for (player, &life) in state.players.iter_mut().skip(1).zip(lives) {
            player.life = life;
        }
        if let Some(attacker) = attacked_by {
            state
                .attacked_defenders_last_turn
                .entry(attacker)
                .or_default()
                .insert(PlayerId(0));
        }
        engine::game::layers::evaluate_layers(&mut state);
        // The engine lists the Sentinels before a defending player is named.
        assert_eq!(get_valid_attacker_ids(&state), [sentinels]);
        (state, bears)
    }

    /// CR 702.3b + CR 508.1c: Weathered Sentinels can attack only a player who
    /// attacked its controller last turn, so only that player's life counts.
    #[test]
    fn lethal_attack_counts_a_defender_only_against_players_it_can_attack() {
        for (lives, attacked_by, lethal) in [
            (&[2][..], None, false),
            (&[2], Some(PlayerId(1)), true),
            (&[3], Some(PlayerId(1)), false),
            (&[2, 20], Some(PlayerId(2)), false),
            (&[2, 20], Some(PlayerId(1)), true),
            (&[1, 2], Some(PlayerId(2)), true),
        ] {
            let (state, _) = sentinels_board(lives, attacked_by);
            assert_eq!(
                is_lethal_attack_available(&state, PlayerId(0)),
                lethal,
                "lives {lives:?}, attacked by {attacked_by:?}"
            );
        }
    }

    /// With no player for the Sentinels to attack the Bears are cast; a lethal
    /// Sentinels attack comes before them.
    #[test]
    fn holds_a_precombat_spell_only_when_a_defender_can_attack_for_lethal() {
        for (attacked_by, casts) in [(None, true), (Some(PlayerId(1)), false)] {
            let (state, bears) = sentinels_board(&[2], attacked_by);
            let action = stable_combat_choice(&state, PlayerId(0));
            assert_eq!(
                matches!(action, GameAction::CastSpell { object_id, .. } if object_id == bears),
                casts,
                "attacked by {attacked_by:?}, got {action:?}"
            );
        }
    }

    /// Cards given as `(count, name)`.
    type Cards<'a> = &'a [(usize, &'static str)];

    const RAIDERS: &str = "Mons's Goblin Raiders";
    const ISAMARU: &str = "Isamaru, Hound of Konda";

    /// A two-player board of real cards, both at 20;
    /// P1's creatures named in `tapped` are tapped.
    fn group_board(mine: Cards<'_>, theirs: Cards<'_>, tapped: &[&str]) -> GameState {
        table_board(mine, &[theirs], tapped)
    }

    /// `group_board` with one entry of `opponents` for each of P1, P2, ...
    fn table_board(mine: Cards<'_>, opponents: &[Cards<'_>], tapped: &[&str]) -> GameState {
        let side = |player, cards: Cards<'_>| {
            cards
                .iter()
                .flat_map(|&(count, name)| std::iter::repeat_n((player, name), count))
                .collect::<Vec<_>>()
        };
        let mut cards = side(PlayerId(0), mine);
        for (player, theirs) in (1..).map(PlayerId).zip(opponents) {
            cards.extend(side(player, theirs));
        }
        let players = opponents.len() as u8 + 1;
        let (mut state, ids) = real_card_board_with_hand(players, &cards, &[]);
        for (&id, (player, name)) in ids.iter().zip(&cards) {
            state.objects.get_mut(&id).unwrap().tapped =
                *player != PlayerId(0) && tapped.contains(name);
        }
        state
    }

    /// `group_board` as two-player Commander, both at 40, with each Isamaru its
    /// controller's commander; P1's has dealt P0 `dealt` combat damage.
    fn commander_group_board(
        mine: Cards<'_>,
        theirs: Cards<'_>,
        tapped: &[&str],
        dealt: u32,
    ) -> GameState {
        commander_table_board(mine, &[theirs], tapped, dealt)
    }

    /// `commander_group_board` with one entry of `opponents` for each of P1, P2, ...
    fn commander_table_board(
        mine: Cards<'_>,
        opponents: &[Cards<'_>],
        tapped: &[&str],
        dealt: u32,
    ) -> GameState {
        let mut state = table_board(mine, opponents, tapped);
        state.format_config = engine::types::format::FormatConfig::commander();
        for player in &mut state.players {
            player.life = 40;
        }
        for id in state.battlefield.clone() {
            let object = state.objects.get_mut(&id).unwrap();
            if object.name != ISAMARU {
                continue;
            }
            object.is_commander = true;
            if object.controller != PlayerId(0) {
                state
                    .commander_damage
                    .push(engine::types::game_state::CommanderDamageEntry {
                        player: PlayerId(0),
                        commander: id,
                        damage: dealt,
                    });
            }
        }
        state
    }

    /// `state` with P0's Isamaru having dealt P1 `dealt` combat damage.
    fn isamaru_has_dealt(mut state: GameState, dealt: u32) -> GameState {
        let commander = state
            .battlefield
            .iter()
            .copied()
            .find(|id| {
                let object = &state.objects[id];
                object.name == ISAMARU && object.controller == PlayerId(0)
            })
            .expect("P0's Isamaru");
        state
            .commander_damage
            .push(engine::types::game_state::CommanderDamageEntry {
                player: PlayerId(1),
                commander,
                damage: dealt,
            });
        state
    }

    /// `state` with P0 at `life`.
    fn at_life(mut state: GameState, life: i32) -> GameState {
        state.players[0].life = life;
        state
    }

    /// Asserts that P0's `choose_action` attacks with exactly the creatures each
    /// row names, reporting every row that differs.
    fn assert_attack_rows(rows: Vec<(&str, GameState, Cards<'_>)>) {
        let mut wrong = Vec::new();
        for (row, mut state, expected) in rows {
            let mut expected: Vec<&str> = expected
                .iter()
                .flat_map(|&(count, name)| std::iter::repeat_n(name, count))
                .collect();
            let mut attacking: Vec<String> = declared_attackers(&mut state)
                .iter()
                .map(|id| state.objects[id].name.clone())
                .collect();
            expected.sort_unstable();
            attacking.sort_unstable();
            if attacking != expected {
                wrong.push(format!("{row}: expected {expected:?}, got {attacking:?}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// CR 509.1a: a blocker stops one attacker, so a wide attack that one
    /// blocker would refuse creature by creature still goes ahead. The creature
    /// that would only be eaten (T4's Giant) and a lone attacker stay home.
    #[test]
    fn a_wide_attack_uses_each_blocker_once() {
        let mutavault: &[_] = &[(1, "Mutavault"), (1, "Forest")];
        assert_attack_rows(vec![
            (
                "T1",
                group_board(&[(8, RAIDERS)], &[(1, "Grizzly Bears")], &[]),
                &[(8, RAIDERS)],
            ),
            (
                "T2",
                group_board(&[(8, RAIDERS)], &[(1, "Craw Wurm")], &[]),
                &[(8, RAIDERS)],
            ),
            (
                "T3",
                group_board(&[(6, "Grizzly Bears")], &[(1, "Craw Wurm")], &[]),
                &[(6, "Grizzly Bears")],
            ),
            (
                "T3 pair",
                group_board(&[(1, "Grizzly Bears")], &[(1, "Craw Wurm")], &[]),
                &[],
            ),
            (
                "T4",
                group_board(&[(7, RAIDERS), (1, "Hill Giant")], &[(1, "Craw Wurm")], &[]),
                &[(7, RAIDERS)],
            ),
            (
                "T5",
                group_board(&[(8, RAIDERS)], mutavault, &[]),
                &[(8, RAIDERS)],
            ),
            ("T5 pair", group_board(&[(1, RAIDERS)], mutavault, &[]), &[]),
            (
                "T6",
                group_board(
                    &[(1, "Serra Angel"), (7, RAIDERS)],
                    &[(1, "Grizzly Bears")],
                    &[],
                ),
                &[(1, "Serra Angel"), (7, RAIDERS)],
            ),
            (
                "T6 pair",
                group_board(&[(1, "Serra Angel")], &[(1, "Grizzly Bears")], &[]),
                &[(1, "Serra Angel")],
            ),
            (
                "T7",
                at_life(
                    group_board(
                        &[(8, RAIDERS)],
                        &[(1, "Grizzly Bears"), (2, "Craw Wurm")],
                        &["Craw Wurm"],
                    ),
                    45,
                ),
                &[(8, RAIDERS)],
            ),
        ]);
    }

    /// The boards where staying home is right, each with a neighbour (or a
    /// `a_wide_attack_uses_each_blocker_once` row) that differs by one fact and
    /// attacks.
    #[test]
    fn a_wide_attack_stays_home_when_it_loses() {
        let raiders: &[_] = &[(8, RAIDERS)];
        let isamaru: &[_] = &[(1, "Grizzly Bears"), (1, ISAMARU)];
        assert_attack_rows(vec![
            (
                "N1",
                group_board(&[(3, RAIDERS)], &[(1, "Grizzly Bears")], &[]),
                &[],
            ),
            (
                "N2",
                group_board(raiders, &[(8, "Grizzly Bears")], &[]),
                &[],
            ),
            (
                "N3",
                at_life(
                    group_board(
                        raiders,
                        &[(1, "Grizzly Bears"), (2, "Craw Wurm")],
                        &["Craw Wurm"],
                    ),
                    14,
                ),
                &[],
            ),
            (
                "N4",
                at_life(
                    group_board(
                        raiders,
                        &[(1, "Grizzly Bears"), (2, "Hill Giant")],
                        &["Hill Giant"],
                    ),
                    16,
                ),
                &[],
            ),
            (
                "N4 neighbour",
                at_life(group_board(raiders, &[(1, "Grizzly Bears")], &[]), 16),
                raiders,
            ),
            ("N5", group_board(raiders, &[(1, "Palace Guard")], &[]), &[]),
            (
                "N6",
                group_board(&[(8, "Llanowar Elves")], &[(1, "Grizzly Bears")], &[]),
                &[],
            ),
            (
                "N7",
                group_board(
                    &[(6, "Grizzly Bears"), (4, "Forest")],
                    &[(1, "Craw Wurm"), (1, "Ghostly Prison")],
                    &[],
                ),
                &[],
            ),
            (
                "N7 neighbour",
                group_board(
                    &[(6, "Grizzly Bears"), (4, "Forest")],
                    &[(1, "Craw Wurm")],
                    &[],
                ),
                &[(6, "Grizzly Bears")],
            ),
            (
                "N8",
                group_board(
                    raiders,
                    &[(1, "Grizzly Bears"), (1, "Craw Wurm"), (1, RAIDERS)],
                    &["Craw Wurm", RAIDERS],
                ),
                &[],
            ),
            (
                "N10",
                commander_group_board(raiders, isamaru, &[ISAMARU], 19),
                &[],
            ),
            (
                "N15",
                commander_group_board(raiders, isamaru, &[ISAMARU], 17),
                &[],
            ),
            (
                "N10 and N15 neighbour",
                commander_group_board(raiders, isamaru, &[ISAMARU], 0),
                raiders,
            ),
        ]);
    }

    /// A creature worth more than its body, and a commander (CR 903.8), don't
    /// join a wide attack.
    #[test]
    fn a_wide_attack_leaves_utility_creatures_and_commanders_home() {
        let raiders: &[_] = &[(7, RAIDERS)];
        let bears: &[_] = &[(1, "Grizzly Bears")];
        let wurm: &[_] = &[(1, "Craw Wurm")];
        assert_attack_rows(vec![
            (
                "J1",
                group_board(&[(7, RAIDERS), (1, "Soul Warden")], bears, &[]),
                raiders,
            ),
            (
                "J2",
                group_board(&[(7, RAIDERS), (1, "Zulaport Cutthroat")], bears, &[]),
                raiders,
            ),
            (
                "J3",
                group_board(&[(7, RAIDERS), (1, "Goblin King")], wurm, &[]),
                raiders,
            ),
            (
                "J4",
                commander_group_board(&[(7, RAIDERS), (1, ISAMARU)], wurm, &[], 0),
                raiders,
            ),
            (
                "J4 into Bears, which would rather block a Raiders",
                commander_group_board(&[(7, RAIDERS), (1, ISAMARU)], bears, &[], 0),
                raiders,
            ),
        ]);
    }

    /// The group step prices exchanges only when it could add an attacker: not on
    /// a board the swing back rules out, nor when nobody was refused.
    #[test]
    fn a_wide_attack_prices_no_exchange_it_does_not_need() {
        let pairs = |mut state: GameState| {
            crate::combat_group::GROUP_PAIRS.set(0);
            declared_attackers(&mut state);
            crate::combat_group::GROUP_PAIRS.get()
        };
        let raiders: &[_] = &[(8, RAIDERS)];
        let swing_back = at_life(
            group_board(
                raiders,
                &[(1, "Grizzly Bears"), (2, "Craw Wurm")],
                &["Craw Wurm"],
            ),
            14,
        );
        assert_eq!(pairs(swing_back), 0, "N3 fails the survive test");
        assert_eq!(pairs(group_board(&[(1, "Craw Wurm")], &[], &[])), 0);
        assert!(pairs(group_board(raiders, &[(1, "Grizzly Bears")], &[])) > 0);
    }

    /// CR 726.2: a creature that connects takes the crown, worth a card.
    #[test]
    fn an_attack_that_must_connect_takes_the_crown() {
        let crowned = |mut state: GameState| {
            state.monarch = Some(PlayerId(1));
            state
        };
        let giant_and_raiders: &[_] = &[(1, "Hill Giant"), (1, RAIDERS)];
        let bears: &[_] = &[(1, "Grizzly Bears")];
        assert_attack_rows(vec![
            (
                "M1",
                crowned(group_board(giant_and_raiders, bears, &[])),
                giant_and_raiders,
            ),
            (
                "M1 pair",
                group_board(giant_and_raiders, bears, &[]),
                &[(1, "Hill Giant")],
            ),
            (
                "M2",
                crowned(group_board(&[(2, RAIDERS)], bears, &[])),
                &[(2, RAIDERS)],
            ),
            (
                "M2 lone",
                crowned(group_board(&[(1, RAIDERS)], bears, &[])),
                &[],
            ),
            (
                "M2 lone into Mutavault",
                crowned(group_board(
                    &[(1, RAIDERS)],
                    &[(1, "Mutavault"), (1, "Forest")],
                    &[],
                )),
                &[],
            ),
        ]);
    }

    /// CR 726.2: the monarch keeps home the creature that stops an opponent from
    /// connecting, unless its attack is worth more than the card or may win.
    #[test]
    fn the_monarch_keeps_a_guard_home() {
        let crowned = |mut state: GameState| {
            state.monarch = Some(PlayerId(0));
            state
        };
        let giant: &[_] = &[(1, "Hill Giant")];
        let bears: &[_] = &[(1, "Grizzly Bears")];
        let wide: &[_] = &[(7, RAIDERS), (1, "Hill Giant")];
        let mut low = crowned(group_board(giant, bears, &[]));
        low.players[1].life = 3;
        let isamaru: &[_] = &[(1, ISAMARU)];
        let m14 = |dealt| {
            let board = commander_group_board(isamaru, bears, &["Grizzly Bears"], 0);
            crowned(isamaru_has_dealt(board, dealt))
        };
        assert_attack_rows(vec![
            ("M3", crowned(group_board(giant, bears, &[])), &[]),
            ("M3 no monarch", group_board(giant, bears, &[]), giant),
            (
                "M3 Craw Wurm",
                crowned(group_board(&[(1, "Craw Wurm")], bears, &[])),
                &[(1, "Craw Wurm")],
            ),
            (
                "M3 Wind Drake",
                crowned(group_board(giant, &[(1, "Wind Drake")], &[])),
                giant,
            ),
            ("M3 lethal", low, giant),
            (
                "M6",
                crowned(group_board(wide, bears, &[])),
                &[(7, RAIDERS)],
            ),
            ("M6 no monarch", group_board(wide, bears, &[]), wide),
            (
                "M8: the Bears stay home, and the Raiders alone would only die",
                crowned(group_board(
                    &[(5, RAIDERS), (2, "Grizzly Bears")],
                    &[(2, "Grizzly Bears")],
                    &[],
                )),
                &[],
            ),
            (
                "M9: a Bears guards as well as the Drake, which attacks without them",
                crowned(group_board(
                    &[(1, "Wind Drake"), (6, "Grizzly Bears")],
                    &[(1, "Wall of Putrid Flesh"), (1, RAIDERS)],
                    &[RAIDERS],
                )),
                &[(1, "Wind Drake"), (5, "Grizzly Bears")],
            ),
            (
                "M10: the same with Giants, which hit harder than the Drake",
                crowned(group_board(
                    &[(1, "Wind Drake"), (5, "Hill Giant")],
                    &[(1, "Golden Guardian"), (1, RAIDERS)],
                    &[RAIDERS],
                )),
                &[(1, "Wind Drake"), (4, "Hill Giant")],
            ),
            (
                "M14: Isamaru guards against the tapped Bears, but its attack kills",
                m14(19),
                isamaru,
            ),
            ("M14 pair", m14(0), &[]),
        ]);
    }

    /// `state` with the players at `life`, P0 first.
    fn at_lives(mut state: GameState, life: &[i32]) -> GameState {
        for (player, &life) in state.players.iter_mut().zip(life) {
            player.life = life;
        }
        state
    }

    /// `state` with `monarch` holding the crown.
    fn crowned(mut state: GameState, monarch: u8) -> GameState {
        state.monarch = Some(PlayerId(monarch));
        state
    }

    /// Who a free-for-all attack goes to on turns 2 to 4.
    #[derive(Clone, Copy)]
    enum Attacked {
        Only(u8),
        /// Tied, so the turn picks, and every opponent gets a turn.
        EachInTurn,
    }

    /// Asserts, on turns 2 to 4, that P0's `choose_action` sends exactly the
    /// creatures each row names, all at one player, reporting every row that differs.
    fn assert_table_rows(rows: Vec<(&str, GameState, Attacked, Cards<'_>)>) {
        let mut wrong = Vec::new();
        for (row, mut state, attacked, expected) in rows {
            let mut expected: Vec<&str> = expected
                .iter()
                .flat_map(|&(count, name)| std::iter::repeat_n(name, count))
                .collect();
            expected.sort_unstable();
            let opponents = players::opponents(&state, PlayerId(0));
            let mut defenders = HashSet::new();
            let mut declared = Vec::new();
            let mut same = true;
            for turn in 2..=4 {
                state.turn_number = turn;
                let attacks = declared_attacks(&mut state);
                let mut attacking: Vec<&str> = attacks
                    .iter()
                    .map(|(id, _)| state.objects[id].name.as_str())
                    .collect();
                attacking.sort_unstable();
                let targets: HashSet<_> = attacks.iter().map(|&(_, target)| target).collect();
                same &= attacking == expected && targets.len() <= 1;
                declared.push(format!("{} at {targets:?}", attacking.join(", ")));
                defenders.extend(targets);
            }
            let expected_defenders: HashSet<_> = match attacked {
                _ if expected.is_empty() => HashSet::new(),
                Attacked::Only(player) => HashSet::from([PlayerId(player)]),
                Attacked::EachInTurn => opponents.into_iter().collect(),
            }
            .into_iter()
            .map(AttackTarget::Player)
            .collect();
            if !same || defenders != expected_defenders {
                wrong.push(format!(
                    "{row}: expected {} at {expected_defenders:?}, got {declared:#?}",
                    expected.join(", ")
                ));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    const ELVES: &[(usize, &str)] = &[(1, "Llanowar Elves")];
    const ONE_BEARS: &[(usize, &str)] = &[(1, "Grizzly Bears")];
    const ONE_GIANT: &[(usize, &str)] = &[(1, "Hill Giant")];
    const ONE_WURM: &[(usize, &str)] = &[(1, "Craw Wurm")];

    /// CR 509.1a: in a free-for-all every defender's attack is judged at the same
    /// price, with each blocker used once.
    #[test]
    fn a_wide_free_for_all_attack_uses_each_blocker_once() {
        use Attacked::{EachInTurn, Only};
        let raiders: &[_] = &[(8, RAIDERS)];
        let bears: &[_] = &[(8, "Grizzly Bears")];
        let giants: &[_] = &[(7, "Hill Giant")];
        let nine_bears: &[_] = &[(9, "Grizzly Bears")];
        let mixed: &[_] = &[(3, "Hill Giant"), (6, RAIDERS)];
        let three_bears: &[_] = &[(3, "Grizzly Bears")];
        let one_raiders: &[_] = &[(1, RAIDERS)];
        let each_bears = [ONE_BEARS, ONE_BEARS];
        let each_wurm = [ONE_WURM, ONE_WURM];
        let t8 = || table_board(raiders, &each_bears, &[]);
        let t10 = || table_board(&[(6, "Hill Giant")], &each_wurm, &[]);
        let t11 = || table_board(raiders, &[three_bears, ONE_BEARS], &[]);
        let t15 = || table_board(mixed, &[ONE_BEARS, ONE_WURM], &[]);
        assert_table_rows(vec![
            ("T8", t8(), EachInTurn, raiders),
            (
                "T8 pair",
                table_board(&[(3, RAIDERS)], &each_bears, &[]),
                EachInTurn,
                &[],
            ),
            ("T9 at 4", at_lives(t8(), &[20, 4]), Only(1), raiders),
            ("T9 at 2", at_lives(t8(), &[20, 2]), Only(1), raiders),
            (
                "T10",
                at_lives(t10(), &[20, 4]),
                Only(1),
                &[(6, "Hill Giant")],
            ),
            ("T10 pair", t10(), EachInTurn, &[(6, "Hill Giant")]),
            ("T11", at_lives(t11(), &[20, 1]), Only(1), raiders),
            ("T11 pair", at_lives(t11(), &[25]), Only(2), raiders),
            (
                "T12",
                table_board(giants, &[ONE_BEARS, ONE_WURM], &[]),
                Only(1),
                giants,
            ),
            (
                "T12 pair",
                table_board(giants, &each_wurm, &[]),
                EachInTurn,
                giants,
            ),
            (
                "T13",
                table_board(nine_bears, &each_bears, &[]),
                EachInTurn,
                nine_bears,
            ),
            (
                "T13 pair",
                table_board(ONE_BEARS, &each_bears, &[]),
                EachInTurn,
                &[],
            ),
            (
                "T14",
                table_board(bears, &[ONE_BEARS, ONE_WURM], &[]),
                Only(1),
                bears,
            ),
            (
                "T15",
                at_lives(t15(), &[20, 5]),
                Only(1),
                &[(3, "Hill Giant")],
            ),
            ("T15 pair", t15(), Only(1), mixed),
            (
                "T16",
                table_board(bears, &[one_raiders, ONE_BEARS], &[]),
                Only(1),
                bears,
            ),
            (
                "T16 pair",
                table_board(bears, &each_bears, &[]),
                EachInTurn,
                bears,
            ),
            (
                "T17",
                at_lives(
                    table_board(bears, &[ONE_BEARS, ONE_WURM, ONE_WURM], &[]),
                    &[30],
                ),
                Only(1),
                bears,
            ),
        ]);
    }

    /// Free-for-all boards where staying home, or the plain attack, is right, each
    /// with a neighbour (or a `a_wide_free_for_all_attack_uses_each_blocker_once`
    /// row) that differs by one fact.
    #[test]
    fn a_wide_free_for_all_attack_stays_home_when_it_loses() {
        use Attacked::{EachInTurn, Only};
        let raiders: &[_] = &[(8, RAIDERS)];
        let swarm: &[_] = &[(24, RAIDERS)];
        let bears: &[_] = &[(8, "Grizzly Bears")];
        let bears_and_wurm: &[_] = &[(1, "Grizzly Bears"), (1, "Craw Wurm")];
        let bears_wurm_raiders: &[_] = &[(1, "Grizzly Bears"), (1, "Craw Wurm"), (1, RAIDERS)];
        let isamaru: &[_] = &[(1, "Grizzly Bears"), (1, ISAMARU)];
        let n14 = |dealt| commander_table_board(raiders, &[ONE_BEARS, isamaru], &[ISAMARU], dealt);
        let n13 = || table_board(bears, &[ELVES, ONE_WURM], &[]);
        assert_table_rows(vec![
            (
                "N9",
                table_board(
                    raiders,
                    &[ONE_BEARS, bears_wurm_raiders],
                    &["Craw Wurm", RAIDERS],
                ),
                EachInTurn,
                &[],
            ),
            (
                "N11",
                at_lives(
                    table_board(raiders, &[bears_and_wurm; 3], &["Craw Wurm"]),
                    &[40; 4],
                ),
                EachInTurn,
                &[],
            ),
            (
                "N11 neighbour",
                at_lives(table_board(raiders, &[ONE_BEARS; 3], &[]), &[40; 4]),
                EachInTurn,
                raiders,
            ),
            (
                "N12",
                at_lives(table_board(swarm, &[&[], ONE_BEARS], &[]), &[20, 4, 40]),
                Only(1),
                swarm,
            ),
            (
                "N12 neighbour",
                at_lives(
                    table_board(swarm, &[ONE_BEARS, ONE_BEARS], &[]),
                    &[20, 20, 40],
                ),
                Only(1),
                swarm,
            ),
            ("N13", at_lives(n13(), &[20, 4]), Only(1), bears),
            ("N13 neighbour", n13(), Only(1), bears),
            ("N14", n14(17), EachInTurn, &[]),
            ("N14 neighbour", n14(0), EachInTurn, raiders),
            (
                "N16",
                at_lives(
                    table_board(raiders, &[ONE_BEARS, bears_and_wurm], &["Craw Wurm"]),
                    &[9],
                ),
                EachInTurn,
                &[],
            ),
            (
                "N18: the kill takes two attacks, and so does Isamaru's",
                at_lives(n14(17), &[40, 10]),
                EachInTurn,
                &[],
            ),
            (
                "N18 neighbour",
                at_lives(n14(15), &[40, 10]),
                Only(1),
                raiders,
            ),
            (
                "N17: the kill takes two attacks, and the Wurms swing twice",
                table_board(bears, &[ONE_BEARS, ONE_WURM, ONE_WURM], &[]),
                EachInTurn,
                &[],
            ),
        ]);
    }

    /// CR 726.2: the crown decides which player is attacked, and who stays home.
    #[test]
    fn the_crown_counts_in_a_free_for_all() {
        use Attacked::{EachInTurn, Only};
        let two_raiders: &[_] = &[(2, RAIDERS)];
        let giants: &[_] = &[(4, "Hill Giant")];
        let m4 = || table_board(two_raiders, &[ONE_BEARS; 2], &[]);
        let m5 = || table_board(ONE_GIANT, &[&[], &[]], &[]);
        let m7 = || crowned(table_board(giants, &[&[], &[]], &[]), 2);
        let m12 = || table_board(ONE_GIANT, &[ONE_BEARS, &[]], &[]);
        let raiders_and_bears: &[_] = &[(3, RAIDERS), (2, "Grizzly Bears")];
        let isamaru: &[_] = &[(1, ISAMARU)];
        let m13 = |dealt| {
            let board = commander_table_board(isamaru, &[&[], ONE_BEARS], &[], 0);
            crowned(isamaru_has_dealt(board, dealt), 0)
        };
        let m11 = || table_board(raiders_and_bears, &[ONE_BEARS; 2], &[]);
        assert_table_rows(vec![
            ("M4", crowned(m4(), 1), Only(1), two_raiders),
            ("M4 pair", m4(), EachInTurn, &[]),
            ("M5", crowned(m5(), 1), Only(1), ONE_GIANT),
            ("M5 pair", m5(), EachInTurn, ONE_GIANT),
            ("M7", at_lives(m7(), &[20, 4]), Only(1), giants),
            ("M7 pair", m7(), Only(2), giants),
            ("M12", crowned(m12(), 0), EachInTurn, &[]),
            ("M12 pair", m12(), EachInTurn, ONE_GIANT),
            (
                "M11: the Bears stay home, and the Raiders alone would only die",
                crowned(m11(), 0),
                EachInTurn,
                &[],
            ),
            ("M11 pair", m11(), EachInTurn, raiders_and_bears),
            (
                "M13: Isamaru guards against the Bears, but its attack kills",
                m13(19),
                Only(1),
                isamaru,
            ),
            ("M13 pair", m13(0), EachInTurn, &[]),
        ]);
    }

    /// `choose_with_groups` on P0's creatures: who is attacked, by how many.
    fn second_pass(
        state: &GameState,
        difficulty: AiDifficulty,
        proposals: &[CombatProposal],
        local_deadline: Option<Deadline>,
    ) -> Option<(PlayerId, usize)> {
        let opponents = players::opponents(state, PlayerId(0));
        choose_with_groups(
            state,
            PlayerId(0),
            &ExpandedComparisonInput {
                profile: &create_config(difficulty, Platform::Native).profile,
                opponents: &opponents,
                all_opponents: &opponents,
                candidates: &untapped_creature_blockers(state, PlayerId(0)),
                mandatory: &[],
                slices: &BlockLegalitySlices::collect(state),
                blockers_by_controller: &group_untapped_creature_blockers(
                    state,
                    PlayerId(0),
                    &opponents,
                ),
                valid_attack_targets: None,
                valid_attack_targets_by_attacker: None,
                shared_deadline: Deadline::none(),
                local_deadline,
            },
            proposals,
            opponents.len(),
        )
        .map(|choice| (choice.defender, choice.attackers.map_or(0, |ids| ids.len())))
    }

    /// The first pass refusing every one of P0's creatures at `defender`.
    fn refused_proposal(state: &GameState, defender: u8) -> CombatProposal {
        CombatProposal {
            defender: PlayerId(defender),
            attackers: Vec::new(),
            refused: untapped_creature_blockers(state, PlayerId(0)),
            utility: 0.0,
            finishes: false,
            payoff_only: false,
        }
    }

    /// The second pass runs only for `DownsideWeighted`, in time, and with every
    /// defender's proposal; otherwise the first pass's choice stands.
    #[test]
    fn choose_with_groups_needs_every_proposal_in_time() {
        let state = table_board(&[(8, RAIDERS)], &[ONE_BEARS; 2], &[]);
        let proposals = [refused_proposal(&state, 1), refused_proposal(&state, 2)];
        let attacks = |difficulty, proposals: &[CombatProposal], deadline| {
            second_pass(&state, difficulty, proposals, deadline).is_some()
        };
        assert!(attacks(AiDifficulty::Medium, &proposals, None));
        assert!(!attacks(AiDifficulty::VeryEasy, &proposals, None));
        assert!(!attacks(AiDifficulty::Medium, &proposals[..1], None));
        let expired = Some(Deadline::after(0));
        assert!(!attacks(AiDifficulty::Medium, &proposals, expired));
    }

    /// Five Raiders into one Bears are worth less than the tie band. Neither a set
    /// that deals no damage nor a declined one ties with them, on either turn.
    #[test]
    fn a_small_gain_ties_with_no_payoff_only_or_declined_set() {
        let mut state = table_board(&[(5, RAIDERS)], &[&[], ONE_BEARS], &[]);
        let declined = || CombatProposal {
            refused: Vec::new(),
            ..refused_proposal(&state, 1)
        };
        let payoff_only = CombatProposal {
            attackers: untapped_creature_blockers(&state, PlayerId(0))[..1].to_vec(),
            utility: PAYOFF_ONLY_PROPOSAL_UTILITY,
            payoff_only: true,
            ..declined()
        };
        let rows = [("payoff only", payoff_only), ("declined", declined())];
        for (row, other) in rows {
            let proposals = [other, refused_proposal(&state, 2)];
            for turn in 2..=3 {
                state.turn_number = turn;
                assert_eq!(
                    second_pass(&state, AiDifficulty::Medium, &proposals, None),
                    Some((PlayerId(2), 5)),
                    "{row}, turn {turn}"
                );
            }
        }
    }

    /// CR 508.1f: attackers tap, so a wide attack can expose us to a team that grows
    /// before it swings back. The creatures the group step added go home before the
    /// Craw Wurm, which attacks here with or without them. Only cEDH projects the
    /// opponent's combat, and only through `deterministic_choice`.
    #[test]
    fn a_swing_back_sends_the_added_attackers_home_first() {
        for (their_life, raiders) in [(14, 7), (40, 0)] {
            let mut state = at_life(
                group_board(
                    &[(1, "Craw Wurm"), (8, RAIDERS)],
                    &[(1, "Ouroboroid"), (3, RAIDERS)],
                    &[RAIDERS],
                ),
                8,
            );
            state.players[1].life = their_life;
            // The projection plays P1's draw step.
            for player in [PlayerId(0), PlayerId(1)] {
                for _ in 0..5 {
                    create_object(
                        &mut state,
                        CardId(9000),
                        player,
                        "Library card".to_string(),
                        Zone::Library,
                    );
                }
            }
            state.phase = engine::types::phase::Phase::DeclareAttackers;
            state.waiting_for =
                engine::game::combat::build_declare_attackers_waiting_for(&state, PlayerId(0));
            let config = create_config(AiDifficulty::CEDH, Platform::Native).into_measurement(1);
            let action =
                crate::search::deterministic_choice(&state, PlayerId(0), &config, &[], None);
            let Some(GameAction::DeclareAttackers { attacks, .. }) = action else {
                panic!("expected an attack declaration, got {action:?}");
            };
            let named = |name| {
                attacks
                    .iter()
                    .filter(|(id, _)| state.objects[id].name == name)
                    .count()
            };
            assert_eq!(
                (named("Craw Wurm"), named(RAIDERS)),
                (1, raiders),
                "P1 at {their_life}"
            );
        }
    }

    /// Star 5-seat attack fixture: P0 to act on turn 2 with no opposing
    /// board. P1/P4 are P0's allies (neighbours); P2/P3 are P0's enemies
    /// (across the ring).
    fn setup_star() -> GameState {
        let mut state = GameState::new(engine::types::format::FormatConfig::star(), 5, 42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state
    }

    /// Star brief rule 2: on symmetric boards attacks route to enemies, never
    /// to allies — the narrowed pools feed every downstream defender choice.
    #[test]
    fn star_attacks_route_to_enemies_on_symmetric_boards() {
        let mut state = setup_star();
        let first = add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);
        let second = add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert_eq!(
            attacks.len(),
            2,
            "both open-board attackers must be declared, got {attacks:?}"
        );
        assert!(
            attacks.iter().all(|&(id, _)| id == first || id == second),
            "only P0's creatures attack, got {attacks:?}"
        );
        for (_, target) in &attacks {
            assert!(
                matches!(
                    target,
                    AttackTarget::Player(PlayerId(2)) | AttackTarget::Player(PlayerId(3))
                ),
                "attacks must route to P0's enemies (P2/P3), got {target:?}"
            );
        }
    }

    /// Star: when no enemy can be damaged, voluntary attacks fall back to the
    /// full opponent list — an ally is attacked, the attack is never skipped.
    /// "Cannot be damaged" is protection from everything (CR 702.16e/j, the
    /// shape the pools read via `player_protection_from`), not a combat
    /// prevention shield (which only the damage pipeline reads).
    #[test]
    fn star_voluntary_attacks_fall_back_to_allies_when_no_enemy_is_damageable() {
        let mut state = setup_star();
        grant_protection_from_everything(&mut state, PlayerId(2));
        grant_protection_from_everything(&mut state, PlayerId(3));
        add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);
        add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));

        assert!(
            !attacks.is_empty(),
            "shielded enemies must not skip the attack while allies are damageable"
        );
        for (_, target) in &attacks {
            assert!(
                matches!(
                    target,
                    AttackTarget::Player(PlayerId(1)) | AttackTarget::Player(PlayerId(4))
                ),
                "with no damageable enemy the fallback must route to an ally (P1/P4), got {target:?}"
            );
        }
    }

    /// Star: a must-attack creature is declared even when every enemy
    /// prevents its damage, and the issued per-attacker slice repairs it onto
    /// its required enemy — through the public chooser, which the engine then
    /// accepts. Mandatory is never skipped.
    #[test]
    fn star_must_attack_is_declared_and_routed_legal_when_enemies_prevent() {
        let mut state = setup_star();
        grant_protection_from_everything(&mut state, PlayerId(2));
        grant_protection_from_everything(&mut state, PlayerId(3));
        let attacker = add_creature(&mut state, PlayerId(0), "Forced", 3, 3, vec![]);
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(engine::types::statics::StaticMode::MustAttackDefender {
                    defender: engine::types::statics::RequiredDefender::Fixed {
                        player: PlayerId(2),
                    },
                })
                .affected(engine::types::ability::TargetFilter::SelfRef),
            );
        assert_mandatory_permanent_target(&mut state, attacker, AttackTarget::Player(PlayerId(2)));
    }

    /// Star: prevention on every seat leaves no voluntary attack — the empty
    /// declaration the engine accepts.
    #[test]
    fn star_prevention_on_all_seats_yields_an_empty_declaration_the_engine_accepts() {
        let mut state = setup_star();
        for seat in [1u8, 2, 3, 4] {
            grant_protection_from_everything(&mut state, PlayerId(seat));
        }
        add_creature(&mut state, PlayerId(0), "Attacker", 3, 3, vec![]);

        let attacks = choose_attackers_with_targets(&state, PlayerId(0));
        assert!(
            attacks.is_empty(),
            "no voluntary attack can matter with every seat shielded, got {attacks:?}"
        );

        state.phase = engine::types::phase::Phase::DeclareAttackers;
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&state, state.active_player);
        engine::game::engine::apply_as_current(
            &mut state,
            engine::types::actions::GameAction::DeclareAttackers {
                attacks: Vec::new(),
                bands: Vec::new(),
            },
        )
        .expect("the engine accepts the empty declaration");
    }
}
