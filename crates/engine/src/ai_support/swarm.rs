//! Reducer-backed combat witness for a bounded, two-player swarm attack.
//!
//! This facade deliberately certifies only the narrow path it can replay through
//! the normal engine reducer without making any choice that can change whether
//! the attack is lethal. An attack is lethal only when every bounded legal block
//! declaration ends the game with the attacking player as the winner (CR 104.2a);
//! a defending player at 0 or less life whom an effect keeps in the game is still
//! in it (CR 101.2). The witness makes only the attacking player's
//! CR 510.1c division among blockers in the last combat damage step. That damage
//! is dealt simultaneously (CR 510.2), none of it reaches the defending player,
//! and state-based actions check the defending player before any ability it
//! triggers is put on the stack (CR 117.5, CR 704.5a). The division can change
//! which blockers leave the battlefield in that check (CR 704.5f, CR 704.5g,
//! CR 704.5h), so the witness declines it while an effect keeps the
//! defending player in the game at 0 life: a blocker that leaves can end that protection
//! before the next check (CR 704.3). Every omitted combat branch the replay
//! reaches returns [`SwarmWitnessResult::Indeterminate`], as does a replay the
//! caller's search deadline cuts short. The replay stops at the first block
//! declaration after which the defending player is still in the game, since the
//! attack is then not lethal.

use crate::game::object_reads::Reader;
use std::ops::ControlFlow;

use crate::game::combat::{self, AttackTarget};
use crate::game::combat_damage::{lethal_first_split, pending_combat_damage_sub_step, ExcessRoute};
use crate::game::effects::deal_damage::live_incarnation;
use crate::game::engine::apply_as_current_for_simulation;
use crate::game::functioning_abilities::active_static_definitions;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::replacement::{find_applicable_replacements, replacement_registry};
use crate::game::sba::player_survives_zero_life;
use crate::types::ability::TargetRef;
use crate::types::actions::GameAction;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    CombatDamageAssignmentMode, CombatDamageSubStep, GameState, WaitingFor,
};
use crate::types::identifiers::ObjectIncarnationRef;
use crate::types::keywords::Keyword;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::statics::StaticMode;
use crate::util::Deadline;

/// Bound the declaration cartesian product before cloning reducer states.
pub const SWARM_WITNESS_MAX_DECLARATIONS: usize = 4_096;
const SWARM_WITNESS_MAX_REDUCER_STEPS: usize = 12;

/// Why a swarm witness declined to make a combat claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmWitnessIndeterminate {
    UnsupportedTopology,
    InvalidAttack,
    NonPlayerTarget,
    DeclarationCap,
    MultiBlockChoice,
    DamageChoice,
    CostOrPrompt,
    TriggerOrReplacement,
    /// The caller's search deadline expired before every bounded legal block
    /// declaration was replayed.
    DeadlineExpired,
}

/// Reducer-observed answer to whether one player attack ends the game against
/// every bounded legal block declaration. A lethal witness replayed every such
/// declaration; `worst_declaration` is the one with the least life loss. A
/// non-lethal witness stopped at `worst_declaration`, the first declaration in
/// replay order after which the defending player is still in the game. It proves
/// the attack is not lethal, but it need not be the defending player's best
/// block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmCombatWitness {
    pub attacking_player: PlayerId,
    pub defending_player: PlayerId,
    /// Ordered attacker/player-target declaration reducer-replayed by this witness.
    /// The incarnation ref prevents a recycled object ID from inheriting a claim.
    pub declaration: Vec<(ObjectIncarnationRef, PlayerId)>,
    pub attackers: Vec<ObjectIncarnationRef>,
    pub blocker_candidates: Vec<ObjectIncarnationRef>,
    /// When `is_lethal`, the legal block declaration with the least life loss.
    /// Otherwise, the first replayed declaration after which the defending player
    /// is still in the game.
    pub worst_declaration: Vec<(ObjectIncarnationRef, ObjectIncarnationRef)>,
    pub defending_life_before: i32,
    /// The defending player's life loss under `worst_declaration`; when
    /// `is_lethal`, the least over every bounded legal declaration. A diagnostic:
    /// the game's result, not this loss, decides `is_lethal`.
    pub resulting_life_loss: u32,
    /// True only when every bounded legal declaration was replayed and each ended
    /// the game with the attacking player as the winner (CR 104.2a).
    pub is_lethal: bool,
}

impl SwarmCombatWitness {
    /// Returns whether `attacks` is exactly the declaration this witness replayed.
    ///
    /// The bounded witness only certifies attacks at one player, so retaining the
    /// ordered `(attacker incarnation, player target)` pairs is sufficient to
    /// reject later unions, removals, reordering, or planeswalker redirection.
    pub fn binds_declaration(
        &self,
        state: &GameState,
        attacks: &[(crate::types::identifiers::ObjectId, AttackTarget)],
    ) -> bool {
        self.declaration.len() == attacks.len()
            && self.declaration.iter().zip(attacks).all(
                |((attacker, defending_player), (attacker_id, target))| {
                    state.objects.get(attacker_id).is_some_and(|object| {
                        ObjectIncarnationRef::from_object(object) == *attacker
                    }) && *defending_player == self.defending_player
                        && *target == AttackTarget::Player(*defending_player)
                },
            )
    }
}

/// A complete witness or an explicit conservative abstention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmWitnessResult {
    Certified(SwarmCombatWitness),
    Indeterminate(SwarmWitnessIndeterminate),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SwarmWitnessCounters {
    pub root_clone_applies: usize,
    pub raw_leaves: usize,
    pub legal_leaves: usize,
    pub candidate_clone_applies: usize,
}

/// CR 508.1 / CR 509.1 / CR 510.1: replay one exact attack through the bounded
/// legal blocker declarations to decide whether each of them ends the game with
/// the attacking player as the winner. The replay stops at the first declaration
/// after which the defending player is still in the game, and abstains when
/// `deadline` expires first.
///
/// The witness is intentionally narrower than combat itself: two individual
/// players, player-only attack targets, no extra-block capacity, no
/// triggered/replacement continuation, no trample, as-though-unblocked,
/// banding-division, or first-strike-step-division damage assignment, and no
/// division while the defending player survives having 0 life.
/// Those exclusions are soundness boundaries, not heuristic shortcuts.
pub fn adversarial_swarm_witness(
    state: &GameState,
    attacking_player: PlayerId,
    attacks: &[(crate::types::identifiers::ObjectId, AttackTarget)],
    deadline: Deadline,
) -> SwarmWitnessResult {
    swarm_witness_inner(state, attacking_player, attacks, deadline, None)
}

#[cfg(feature = "test-support")]
pub fn adversarial_swarm_witness_with_counters(
    state: &GameState,
    attacking_player: PlayerId,
    attacks: &[(crate::types::identifiers::ObjectId, AttackTarget)],
    deadline: Deadline,
    counters: &mut SwarmWitnessCounters,
) -> SwarmWitnessResult {
    swarm_witness_inner(state, attacking_player, attacks, deadline, Some(counters))
}

fn swarm_witness_inner(
    state: &GameState,
    attacking_player: PlayerId,
    attacks: &[(crate::types::identifiers::ObjectId, AttackTarget)],
    deadline: Deadline,
    #[allow(unused_mut, unused_variables)] mut counters: Option<&mut SwarmWitnessCounters>,
) -> SwarmWitnessResult {
    if state.players.len() != 2 || state.format_config.team_based {
        return indeterminate(SwarmWitnessIndeterminate::UnsupportedTopology);
    }
    let WaitingFor::DeclareAttackers { player, .. } = &state.waiting_for else {
        return indeterminate(SwarmWitnessIndeterminate::InvalidAttack);
    };
    if *player != attacking_player || state.active_player != attacking_player || attacks.is_empty()
    {
        return indeterminate(SwarmWitnessIndeterminate::InvalidAttack);
    }

    let Some(defending_player) = attacks.first().and_then(|(_, target)| match target {
        AttackTarget::Player(player) => Some(*player),
        AttackTarget::Planeswalker(_) | AttackTarget::Battle(_) => None,
    }) else {
        return indeterminate(SwarmWitnessIndeterminate::NonPlayerTarget);
    };
    if defending_player == attacking_player
        || attacks
            .iter()
            .any(|(_, target)| *target != AttackTarget::Player(defending_player))
    {
        return indeterminate(SwarmWitnessIndeterminate::InvalidAttack);
    }

    let mut declaration = Vec::with_capacity(attacks.len());
    let mut attackers = Vec::with_capacity(attacks.len());
    for (attacker_id, _) in attacks {
        let Some(attacker) = state.objects.get(attacker_id) else {
            return indeterminate(SwarmWitnessIndeterminate::InvalidAttack);
        };
        if attacker.has_keyword(&Keyword::Trample)
            || attacker.has_keyword(&Keyword::TrampleOverPlaneswalkers)
        {
            return indeterminate(SwarmWitnessIndeterminate::DamageChoice);
        }
        let attacker_ref = ObjectIncarnationRef::from_object(attacker);
        declaration.push((attacker_ref, defending_player));
        attackers.push(attacker_ref);
    }
    attackers.sort_unstable();
    attackers.dedup();
    if attackers.len() != attacks.len() {
        return indeterminate(SwarmWitnessIndeterminate::InvalidAttack);
    }

    #[cfg(feature = "test-support")]
    if let Some(counters) = &mut counters {
        counters.root_clone_applies += 1;
    }
    let mut after_attack = state.clone();
    let attack_events = match apply_as_current_for_simulation(
        &mut after_attack,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    ) {
        Ok(result) => result.events,
        // This action was formed from the caller's exact declaration; an engine
        // rejection cannot authorize a swarm claim.
        Err(_) => return indeterminate(SwarmWitnessIndeterminate::InvalidAttack),
    };
    if has_unmodeled_combat_event(&attack_events) || !after_attack.stack.is_empty() {
        return indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement);
    }
    // CR 510.1 + CR 614.1a: combat damage is assigned after blockers, and an
    // applicable replacement is a reducer boundary. Decline early rather than
    // driving priority past a damage replacement the witness cannot choose.
    if has_applicable_combat_damage_replacement(&after_attack) {
        return indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement);
    }
    if let Err(reason) = advance_to_blocker_declaration(&mut after_attack, defending_player) {
        return indeterminate(reason);
    }
    // CR 509.1a: The reducer may have submitted the unique empty declaration
    // while advancing from the attackers step. That is a complete defender
    // choice, not an unsupported prompt.
    let blockers_auto_declared = after_attack
        .combat
        .as_ref()
        .is_some_and(|combat| combat.blockers_declared_by.contains(&defending_player))
        || (after_attack.phase == Phase::DeclareBlockers
            && matches!(after_attack.waiting_for, WaitingFor::Priority { .. })
            && combat::get_valid_block_targets_for_player(&after_attack, defending_player)
                .is_empty());

    let (valid_blockers, valid_targets) = match &after_attack.waiting_for {
        WaitingFor::DeclareBlockers {
            player,
            valid_blocker_ids,
            valid_block_targets,
            ..
        } if *player == defending_player => {
            (valid_blocker_ids.clone(), valid_block_targets.clone())
        }
        _ if blockers_auto_declared => (Vec::new(), Default::default()),
        _ => return indeterminate(SwarmWitnessIndeterminate::CostOrPrompt),
    };
    if valid_blockers.iter().any(|blocker_id| {
        after_attack.objects.get(blocker_id).is_some_and(|blocker| {
            active_static_definitions(&after_attack, blocker)
                .any(|static_def| matches!(static_def.mode, StaticMode::ExtraBlockers { .. }))
        })
    }) {
        return indeterminate(SwarmWitnessIndeterminate::MultiBlockChoice);
    }
    let blocker_candidates = valid_blockers
        .iter()
        .filter_map(|blocker_id| after_attack.objects.get(blocker_id))
        .map(ObjectIncarnationRef::from_object)
        .collect();

    if checked_declaration_product(&valid_blockers, &valid_targets).is_none() {
        return indeterminate(SwarmWitnessIndeterminate::DeclarationCap);
    }
    let defending_life_before = player_life(&after_attack, defending_player);

    let mut least_winning: Option<(u32, Vec<(ObjectIncarnationRef, ObjectIncarnationRef)>)> = None;
    let mut surviving: Option<(u32, Vec<(ObjectIncarnationRef, ObjectIncarnationRef)>)> = None;
    let mut failure = None;
    let mut scratch = Vec::new();
    let _ = stream_declarations(
        &valid_blockers,
        &valid_targets,
        0,
        &mut scratch,
        &mut |declaration| {
            // The replay is one uninterruptible call for its caller (search quiescence
            // checks its clock only between calls), so it checks the caller's search
            // deadline before each declaration and abstains rather than certify from
            // part of the declarations.
            if deadline.expired() {
                failure = Some(SwarmWitnessIndeterminate::DeadlineExpired);
                return ControlFlow::Break(());
            }
            #[cfg(feature = "test-support")]
            if let Some(counters) = &mut counters {
                counters.raw_leaves += 1;
            }
            if combat::validate_blockers_for_player(&after_attack, defending_player, declaration)
                .is_err()
            {
                return ControlFlow::Continue(());
            }
            #[cfg(feature = "test-support")]
            if let Some(counters) = &mut counters {
                counters.legal_leaves += 1;
                counters.candidate_clone_applies += 1;
            }
            let mut branch = after_attack.clone();
            if !blockers_auto_declared {
                let result = match apply_as_current_for_simulation(
                    &mut branch,
                    GameAction::DeclareBlockers {
                        assignments: declaration.to_vec(),
                    },
                ) {
                    Ok(result) => result,
                    Err(_) => {
                        failure = Some(SwarmWitnessIndeterminate::InvalidAttack);
                        return ControlFlow::Break(());
                    }
                };
                if has_unmodeled_combat_event(&result.events) || !branch.stack.is_empty() {
                    failure = Some(SwarmWitnessIndeterminate::TriggerOrReplacement);
                    return ControlFlow::Break(());
                }
            }
            if has_applicable_combat_damage_replacement(&branch) {
                failure = Some(SwarmWitnessIndeterminate::TriggerOrReplacement);
                return ControlFlow::Break(());
            }
            let life_before = player_life(&branch, defending_player);
            let combat_result =
                match advance_to_damage_completion(&mut branch, attacking_player, defending_player)
                {
                    Ok(combat_result) => combat_result,
                    Err(reason) => {
                        failure = Some(reason);
                        return ControlFlow::Break(());
                    }
                };
            let life_loss = life_before
                .saturating_sub(player_life(&branch, defending_player))
                .max(0) as u32;
            let mut bound_declaration = Vec::with_capacity(declaration.len());
            for (blocker, attacker) in declaration {
                let (Some(blocker), Some(attacker)) = (
                    after_attack.objects.get(blocker),
                    after_attack.objects.get(attacker),
                ) else {
                    failure = Some(SwarmWitnessIndeterminate::InvalidAttack);
                    return ControlFlow::Break(());
                };
                bound_declaration.push((
                    ObjectIncarnationRef::from_object(blocker),
                    ObjectIncarnationRef::from_object(attacker),
                ));
            }
            // CR 104.2a: the game's own result decides each declaration, not the
            // defending player's life total (CR 101.2: a "can't lose" effect takes
            // precedence over CR 704.5a). Once the defending player is still in the game
            // after one declaration, the attack is not lethal, and a later unsupported
            // declaration could only turn this answer into an abstention: stop with no
            // failure recorded.
            match combat_result {
                CombatResult::AttackingPlayerWon => {
                    if least_winning
                        .as_ref()
                        .is_none_or(|(least_loss, _)| life_loss < *least_loss)
                    {
                        least_winning = Some((life_loss, bound_declaration));
                    }
                    ControlFlow::Continue(())
                }
                CombatResult::DefendingPlayerRemains => {
                    surviving = Some((life_loss, bound_declaration));
                    ControlFlow::Break(())
                }
            }
        },
    );
    if let Some(reason) = failure {
        return indeterminate(reason);
    }

    let (is_lethal, (resulting_life_loss, worst_declaration)) = match (surviving, least_winning) {
        (Some(surviving), _) => (false, surviving),
        (None, Some(least_winning)) => (true, least_winning),
        (None, None) => return indeterminate(SwarmWitnessIndeterminate::InvalidAttack),
    };
    SwarmWitnessResult::Certified(SwarmCombatWitness {
        attacking_player,
        defending_player,
        declaration,
        attackers,
        blocker_candidates,
        worst_declaration,
        defending_life_before,
        resulting_life_loss,
        is_lethal,
    })
}

/// The game's own result once a replayed declaration's combat damage is done.
enum CombatResult {
    /// CR 104.2a: the defending player left the game, so the attacking player won.
    AttackingPlayerWon,
    /// The defending player is still in the game, whatever their life total
    /// (CR 101.2: a "can't lose" effect takes precedence over CR 704.5a).
    DefendingPlayerRemains,
}

fn indeterminate(reason: SwarmWitnessIndeterminate) -> SwarmWitnessResult {
    SwarmWitnessResult::Indeterminate(reason)
}

fn checked_declaration_product(
    blockers: &[crate::types::identifiers::ObjectId],
    targets: &std::collections::HashMap<
        crate::types::identifiers::ObjectId,
        Vec<crate::types::identifiers::ObjectId>,
    >,
) -> Option<usize> {
    let mut count = 1usize;
    for blocker in blockers {
        count = count.checked_mul(targets.get(blocker).map_or(1, |choices| choices.len() + 1))?;
        if count > SWARM_WITNESS_MAX_DECLARATIONS {
            return None;
        }
    }

    Some(count)
}

fn stream_declarations(
    blockers: &[crate::types::identifiers::ObjectId],
    targets: &std::collections::HashMap<
        crate::types::identifiers::ObjectId,
        Vec<crate::types::identifiers::ObjectId>,
    >,
    index: usize,
    scratch: &mut Vec<(
        crate::types::identifiers::ObjectId,
        crate::types::identifiers::ObjectId,
    )>,
    visit: &mut impl FnMut(
        &[(
            crate::types::identifiers::ObjectId,
            crate::types::identifiers::ObjectId,
        )],
    ) -> ControlFlow<()>,
) -> ControlFlow<()> {
    if index == blockers.len() {
        return visit(scratch);
    }
    let blocker = blockers[index];
    if matches!(
        stream_declarations(blockers, targets, index + 1, scratch, visit),
        ControlFlow::Break(())
    ) {
        return ControlFlow::Break(());
    }
    for &attacker in targets.get(&blocker).into_iter().flatten() {
        scratch.push((blocker, attacker));
        let flow = stream_declarations(blockers, targets, index + 1, scratch, visit);
        scratch.pop();
        if matches!(flow, ControlFlow::Break(())) {
            return ControlFlow::Break(());
        }
    }
    ControlFlow::Continue(())
}

fn advance_to_blocker_declaration(
    state: &mut GameState,
    defender: PlayerId,
) -> Result<(), SwarmWitnessIndeterminate> {
    for _ in 0..SWARM_WITNESS_MAX_REDUCER_STEPS {
        if matches!(state.waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == defender)
        {
            return Ok(());
        }
        if state
            .combat
            .as_ref()
            .is_some_and(|combat| combat.blockers_declared_by.contains(&defender))
        {
            return Ok(());
        }
        if state.phase == Phase::DeclareBlockers
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && combat::get_valid_block_targets_for_player(state, defender).is_empty()
        {
            return Ok(());
        }
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) || !state.stack.is_empty() {
            return Err(SwarmWitnessIndeterminate::CostOrPrompt);
        }
        let Ok(result) = apply_as_current_for_simulation(state, GameAction::PassPriority) else {
            return Err(SwarmWitnessIndeterminate::CostOrPrompt);
        };
        if has_unmodeled_combat_event(&result.events) {
            return Err(SwarmWitnessIndeterminate::TriggerOrReplacement);
        }
    }
    Err(SwarmWitnessIndeterminate::CostOrPrompt)
}

fn advance_to_damage_completion(
    state: &mut GameState,
    attacking_player: PlayerId,
    defending_player: PlayerId,
) -> Result<CombatResult, SwarmWitnessIndeterminate> {
    for _ in 0..SWARM_WITNESS_MAX_REDUCER_STEPS {
        // CR 104.1 / CR 104.2a: A combat terminal state completes this bounded
        // replay only when the attacking player is the reducer-declared winner.
        // A draw or any other winner never authorizes a life-loss certificate.
        if matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(winner) } if winner == attacking_player)
        {
            return Ok(CombatResult::AttackingPlayerWon);
        }
        if state
            .combat
            .as_ref()
            .is_some_and(|combat| combat.regular_damage_done)
        {
            return (state.stack.is_empty()
                && matches!(state.waiting_for, WaitingFor::Priority { .. }))
            .then_some(CombatResult::DefendingPlayerRemains)
            .ok_or(SwarmWitnessIndeterminate::DamageChoice);
        }
        if let Some(division) = attacker_damage_division(state, attacking_player, defending_player)
        {
            let Ok(result) = apply_as_current_for_simulation(state, division) else {
                return Err(SwarmWitnessIndeterminate::DamageChoice);
            };
            if has_unmodeled_combat_event(&result.events) {
                return Err(SwarmWitnessIndeterminate::TriggerOrReplacement);
            }
            continue;
        }
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) || !state.stack.is_empty() {
            return Err(SwarmWitnessIndeterminate::DamageChoice);
        }
        let Ok(result) = apply_as_current_for_simulation(state, GameAction::PassPriority) else {
            return Err(SwarmWitnessIndeterminate::DamageChoice);
        };
        if has_unmodeled_combat_event(&result.events) {
            return Err(SwarmWitnessIndeterminate::TriggerOrReplacement);
        }
    }
    Err(SwarmWitnessIndeterminate::DamageChoice)
}

fn has_unmodeled_combat_event(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::DamagePrevented { .. } | GameEvent::ReplacementApplied { .. }
        )
    })
}

fn has_applicable_combat_damage_replacement(state: &GameState) -> bool {
    if !state.pending_damage_replacements.is_empty() {
        return true;
    }
    let Some(combat) = state.combat.as_ref() else {
        return true;
    };
    combat.attackers.iter().any(|attacker| {
        let Some(attacker_object) = state.objects.get(&attacker.object_id) else {
            return true;
        };
        let damage = attacker_object.power(Reader::Outside).unwrap_or(0).max(0) as u32;
        let blockers = combat
            .blocker_assignments
            .get(&attacker.object_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        match blockers {
            [] if !attacker.blocked => replacement_applies(
                state,
                attacker.object_id,
                TargetRef::Player(attacker.defending_player),
                damage,
            ),
            [] => true,
            // CR 510.1c + CR 510.1d: a multi-blocked attacker's damage may be assigned to any
            // of its blockers, and each blocker assigns its own damage to that attacker;
            // CR 614.1a / CR 615.1a: a replacement or prevention effect in either direction,
            // for any blocker, is a reducer boundary the witness declines.
            blockers => blockers.iter().any(|&blocker_id| {
                replacement_applies(
                    state,
                    attacker.object_id,
                    TargetRef::Object(blocker_id),
                    damage,
                ) || state.objects.get(&blocker_id).is_none_or(|blocker| {
                    replacement_applies(
                        state,
                        blocker_id,
                        TargetRef::Object(attacker.object_id),
                        blocker.power(Reader::Outside).unwrap_or(0).max(0) as u32,
                    )
                })
            }),
        }
    })
}

/// The attacking player's answer to its own `AssignCombatDamage` prompt, when no
/// division can change whether the attack is lethal; `None` leaves the prompt as
/// a damage choice the witness declines.
///
/// CR 510.1c: a blocked creature assigns its combat damage only to its blockers,
/// divided as its controller chooses, so none of it reaches the defending player.
/// CR 510.2: in the last combat damage step all damage is dealt simultaneously and
/// no later step follows, so the division cannot change the defending player's life
/// before state-based actions check it (CR 117.5, CR 704.5a). An ability the damage
/// triggers, such as Wall of Essence's "Whenever this creature is dealt combat
/// damage, you gain that much life.", waits on the stack, where the witness abstains.
/// The division changes which blockers have damage marked on them, or get -1/-1
/// counters from wither or infect (CR 120.3d, CR 120.3e), and so which of them leave
/// the battlefield in that check (CR 704.5f, CR 704.5g, CR 704.5h). That decides
/// nothing unless an effect stops the defending player from losing.
fn attacker_damage_division(
    state: &GameState,
    attacking_player: PlayerId,
    defending_player: PlayerId,
) -> Option<GameAction> {
    // CR 702.19b: trample lets damage reach the player, so it stays a choice.
    let WaitingFor::AssignCombatDamage {
        player,
        total_damage,
        blockers,
        assignment_modes,
        trample: None,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    // CR 702.22j: under banding the defending player divides, not the attacking player.
    if *player != attacking_player {
        return None;
    }
    // CR 609.4: an as-though-unblocked mode (e.g. Lone Wolf: "You may have this
    // creature assign its combat damage as though it weren't blocked.") is a choice
    // whose damage can reach the defending player.
    if !matches!(
        assignment_modes.as_slice(),
        [CombatDamageAssignmentMode::Normal]
    ) {
        return None;
    }
    // CR 510.4 + CR 702.15b: in the first-strike step the division decides which
    // blockers survive to deal regular damage, and a surviving lifelinker changes
    // the defending player's life, so only the regular step's division is made.
    let combat = state.combat.as_ref()?;
    let first_strike_participants = combat.first_strike_participants.as_ref()?;
    if pending_combat_damage_sub_step(combat, first_strike_participants)
        != CombatDamageSubStep::Regular
    {
        return None;
    }
    // CR 101.2 + CR 704.5a + CR 704.5f + CR 704.5g + CR 704.5h: while an effect
    // keeps the defending player in the game at 0 life, the division can decide
    // whether a blocker that is that effect's source (Platinum Angel: "You can't
    // lose the game and your opponents can't win the game.") or holds it (Pact
    // Weapon) leaves the battlefield, and so whether the game ends, so it stays a
    // choice.
    if player_survives_zero_life(state, defending_player) {
        return None;
    }
    let split = lethal_first_split(*total_damage, blockers, ExcessRoute::ToBlockers);
    Some(GameAction::AssignCombatDamage {
        mode: CombatDamageAssignmentMode::Normal,
        assignments: split.assignments,
        trample_damage: split.trample_damage,
        controller_damage: split.controller_damage,
    })
}

fn replacement_applies(
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
    target: TargetRef,
    amount: u32,
) -> bool {
    if amount == 0 {
        return false;
    }
    !find_applicable_replacements(
        state,
        &ProposedEvent::Damage {
            source_id,
            target,
            amount,
            is_combat: true,
            source_name: None,
            source_incarnation: live_incarnation(state, source_id),
            applied: Default::default(),
        },
        replacement_registry(),
    )
    .is_empty()
}

fn player_life(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .map_or(0, |candidate| candidate.life)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::identifiers::ObjectId;
    use crate::types::zones::Zone;
    use std::collections::HashMap;

    /// Which two creatures double-block Boggart Brute, in declaration order.
    enum DoubleBlock {
        FogBankFirst,
        FogBankSecond,
        FillerThenBearsUnderGratuitousViolence,
        BearsThenHillGiant,
    }

    /// Declares Boggart Brute ("Menace (This creature can't be blocked except by two
    /// or more creatures.)") as the only attacker, double-blocks it with `board`'s two
    /// creatures in order, and returns the replacement boundary's verdict once the
    /// declare-blockers step gives priority.
    fn double_block_boundary_verdict(board: DoubleBlock) -> bool {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let brute = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
        let mut real = |name: &str| scenario.add_real_card(P1, name, Zone::Battlefield, db);
        let (first, second) = match board {
            DoubleBlock::FogBankFirst => (real("Fog Bank"), real("Grizzly Bears")),
            DoubleBlock::FogBankSecond => (real("Grizzly Bears"), real("Fog Bank")),
            DoubleBlock::FillerThenBearsUnderGratuitousViolence => {
                // Textless 0/2 filler: a 0-power blocker deals no damage for Gratuitous
                // Violence to double, so only the second blocker can trip the boundary.
                let filler = scenario.add_creature(P1, "Filler", 0, 2).id();
                let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
                scenario.add_real_card(P1, "Gratuitous Violence", Zone::Battlefield, db);
                (filler, bears)
            }
            DoubleBlock::BearsThenHillGiant => (real("Grizzly Bears"), real("Hill Giant")),
        };
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(brute, AttackTarget::Player(P1))])
            .expect("Boggart Brute attacks");
        for _ in 0..SWARM_WITNESS_MAX_REDUCER_STEPS {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority into the declare-blockers step");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ),
            "fixture must reach the defending player's block declaration"
        );
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![(first, brute), (second, brute)],
            })
            .expect("CR 702.111b: two creatures may block a creature with menace");
        let state = runner.state();
        assert_eq!(
            state
                .combat
                .as_ref()
                .unwrap()
                .blocker_assignments
                .get(&brute),
            Some(&vec![first, second]),
            "both blockers must be assigned, in declaration order"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        has_applicable_combat_damage_replacement(state)
    }

    /// CR 510.1c + CR 510.1d + CR 614.1a / CR 615.1a: every blocker of a multi-blocked
    /// attacker is checked in both damage directions, and an ordinary double block is
    /// not a replacement boundary. Fog Bank: "Prevent all combat damage that would be
    /// dealt to and dealt by this creature." Gratuitous Violence: "If a creature you
    /// control would deal damage to a permanent or player, it deals double that damage
    /// instead."
    #[test]
    fn damage_replacement_boundary_covers_every_blocker_in_both_directions() {
        assert!(
            double_block_boundary_verdict(DoubleBlock::FogBankFirst),
            "prevention of the attacker's damage to the first blocker is a boundary"
        );
        assert!(
            double_block_boundary_verdict(DoubleBlock::FogBankSecond),
            "prevention of the attacker's damage to the second blocker is a boundary"
        );
        assert!(
            double_block_boundary_verdict(DoubleBlock::FillerThenBearsUnderGratuitousViolence),
            "a replacement of the second blocker's damage to the attacker is a boundary"
        );
        assert!(
            !double_block_boundary_verdict(DoubleBlock::BearsThenHillGiant),
            "a double block with no applicable replacement is not a boundary"
        );
    }

    /// The refusal is `count > SWARM_WITNESS_MAX_DECLARATIONS`, so a product landing exactly on
    /// the cap is affordable and must be admitted. The integration fixture only exercises a
    /// product above the bound, which a `>=` here would still refuse — leaving which side of the
    /// comparison the boundary falls on unpinned.
    #[test]
    fn the_declaration_cap_is_admitted_and_only_the_count_past_it_is_refused() {
        let blocker = ObjectId(1);
        // Each blocker contributes `legal targets + 1`, the +1 being "does not block".
        let product_with = |choices: usize| {
            let targets = HashMap::from([(
                blocker,
                (0..choices)
                    .map(|i| ObjectId(i as u64 + 2))
                    .collect::<Vec<_>>(),
            )]);
            checked_declaration_product(&[blocker], &targets)
        };

        assert_eq!(
            product_with(SWARM_WITNESS_MAX_DECLARATIONS - 1),
            Some(SWARM_WITNESS_MAX_DECLARATIONS),
            "a declaration product equal to the cap is affordable and must be admitted"
        );
        assert_eq!(
            product_with(SWARM_WITNESS_MAX_DECLARATIONS),
            None,
            "one declaration past the cap must be refused"
        );
    }
}
