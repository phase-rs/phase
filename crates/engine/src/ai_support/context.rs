use std::borrow::Cow;

use crate::types::action_rejection::ActionRejection;
use crate::types::game_state::{ActionResult, GameState, WaitingFor};

use crate::game::combat::AttackTarget;
use crate::game::turn_control;
use crate::types::actions::GameAction;
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

use super::{
    candidates::{
        candidate_actions_for_semantic_owner_with_probe, ActionMetadata, CandidateAction,
        TacticalClass,
    },
    FilterPipeline,
};

/// The state an AI seat decides on.
///
/// CR 805.10d: teammates' blocks are judged as one combined block. While a
/// block split is staged, the live state doesn't hold the teammate's chosen
/// block, so a declaration judged on it can be one the engine must reject.
/// Decide on the staged state instead. Every other state is returned as is.
pub fn ai_decision_state(state: &GameState) -> Cow<'_, GameState> {
    if crate::game::payment_transaction::is_block_split_staged(state) {
        Cow::Owned(crate::game::payment_transaction::project(state))
    } else {
        Cow::Borrowed(state)
    }
}

#[derive(Debug, Clone)]
pub struct AiDecisionContext {
    pub waiting_for: WaitingFor,
    pub candidates: Vec<CandidateAction>,
}

/// The action bounds issued by the engine for one AI decision.
///
/// `WaitingFor` carries the typed bounds for individual choice fields; this
/// contract is the corresponding complete bound for compound actions. Discrete
/// choices are issued as candidates, while combinatorial combat declarations
/// are bounded by the authoritative combat validators. A consumer must submit
/// an in-bound action for the semantic owner and authorized actor recorded here,
/// rather than reconstructing an action from partial UI state.
#[derive(Debug, Clone)]
pub struct AiDecisionContract {
    pub semantic_owner: PlayerId,
    pub authorized_actor: PlayerId,
    pub state_revision: u64,
    pub candidates: Vec<CandidateAction>,
}

/// The engine's outcome when it applies an action bound to an issued AI
/// decision contract. Transport adapters use `Stale` to request a fresh
/// decision and surface only `Rejected` as an action failure.
#[derive(Debug)]
pub enum AiProposalApplication {
    AppliedStackPass { result: ActionResult },
    AppliedAction { result: ActionResult },
    Stale,
    Rejected { rejection: ActionRejection },
}

/// Applies an AI proposal after re-validating its engine-issued contract.
///
/// A verified stack-priority pass takes the retained stack-resolution path;
/// all other actions use the normal interaction boundary. An invalidated
/// contract is an expected race with state progression, not a rejected action.
pub fn apply_ai_action_proposal(
    state: &mut GameState,
    contract: &AiDecisionContract,
    actor: PlayerId,
    action: GameAction,
    submitted_at_ms: u64,
) -> AiProposalApplication {
    let verified_stack_pass =
        crate::game::engine::verified_ai_stack_pass_player(state, &action).is_some();
    if !contract.permits(state, actor, &action) {
        return AiProposalApplication::Stale;
    }
    // Un-card (no CR entry): membership is checked against the issued,
    // clock-free candidate; the host's submission instant is stamped only now,
    // so a spoken saying is judged at the moment the AI actually said it.
    let action = action.stamped_by_host(submitted_at_ms);
    let applied = if verified_stack_pass {
        crate::game::engine::apply_verified_ai_priority_pass_with_rejection(
            state, actor, contract, action,
        )
    } else {
        crate::game::engine::apply_interaction_with_rejection(
            state,
            actor,
            contract.semantic_owner,
            action,
        )
    };
    match applied {
        Ok(result) if verified_stack_pass => AiProposalApplication::AppliedStackPass { result },
        Ok(result) => AiProposalApplication::AppliedAction { result },
        Err(rejection) => AiProposalApplication::Rejected { rejection },
    }
}

impl AiDecisionContract {
    pub fn issue(state: &GameState, semantic_owner: PlayerId) -> Self {
        Self {
            semantic_owner,
            authorized_actor: turn_control::contract_actor_for_owner(state, semantic_owner),
            state_revision: state.state_revision,
            // The engine's candidate enumerator is the authoritative finite
            // domain for this prompt. Combat and search continuations remain
            // reducer-owned. Choices that can change either a pending spell's
            // target requirements or its final mana obligation cross the reducer
            // before issue. Submission still performs the public action-boundary
            // apply after exact-membership and owner checks.
            candidates: crate::game::casting::with_untap_witness_search_scope(|| {
                let state = ai_decision_state(state);
                let mut candidates =
                    candidate_actions_for_semantic_owner_with_probe(&state, semantic_owner, None);
                if decision_contract_requires_reducer_validation(&state) {
                    candidates = FilterPipeline::default_pipeline().apply(&state, candidates);
                }
                candidates.sort_by(|left, right| left.action.cmp_stable(&right.action));
                candidates
            }),
        }
    }

    /// The bound for one actor-scoped preference `seat` submits for itself: the
    /// action is its only candidate, and `seat` need not own the pending decision.
    pub fn for_preference(state: &GameState, seat: PlayerId, action: GameAction) -> Self {
        Self {
            semantic_owner: seat,
            authorized_actor: seat,
            state_revision: state.state_revision,
            candidates: vec![CandidateAction {
                action,
                metadata: ActionMetadata::for_actor(Some(seat), TacticalClass::Utility),
            }],
        }
    }

    /// Checks the values that are stable within an engine state. Transport
    /// session/generation invalidation belongs to the authority that mints the
    /// opaque proposal token (WASM/server), because a restored state resets its
    /// serialized revision.
    pub fn permits(&self, state: &GameState, actor: PlayerId, action: &GameAction) -> bool {
        // CR 723.5b: a preference names the submitting seat itself, so it is admitted for the
        // contract's own seat without that seat owning the pending decision. A decision
        // contract never issues a preference candidate, so it still refuses one.
        if action.is_actor_scoped_preference() {
            return self.state_revision == state.state_revision
                && self.semantic_owner == actor
                && self.authorized_actor == actor
                && self.contains_action(state, action);
        }
        // CR 805.5a: the semantic owner is whoever owns this decision. On a
        // shared-turn Priority window that is every living teammate — the
        // window names one member at a time, but any member may act —
        // not just the single holder named by `acting_players`. Gating on
        // the holder here rejected every AI teammate action, so the AI
        // driver stopped with ApplyFailed and allies never acted.
        let semantic_owner_is_active = turn_control::decision_owners(state)
            .contains(&self.semantic_owner)
            || matches!(
                action,
                GameAction::RevokeResolveAllConsent { representative, .. }
                    if *representative == self.semantic_owner
            );
        let authorized_actor = match action {
            GameAction::RevokeResolveAllConsent {
                epoch,
                representative,
            } => turn_control::resolve_all_granted_submitter(state, *epoch, *representative),
            _ => Some(turn_control::authorized_submitter_for_player(
                state,
                self.semantic_owner,
            )),
        };
        self.state_revision == state.state_revision
            && semantic_owner_is_active
            && self.authorized_actor == actor
            && authorized_actor == Some(actor)
            && self.contains_action(state, action)
    }

    /// Whether an action is in this contract's finite domain.
    ///
    /// `SelectCards` is a selection, not an ordering instruction; the engine
    /// exposes separate actions for ordered choices. Preserve its issued card
    /// set and exact cardinality while accepting any presentation order.
    ///
    /// Combat declaration vectors have a combinatorial legal domain, so their
    /// bounds are checked by the engine's single combat validator rather than
    /// by the heuristic candidate sample. CR 805.10b: on a shared team turn
    /// the attack declaration is team-owned, so every expanded owner — not
    /// just the holder — gets the validator escape, mirroring `permits`.
    /// In a staged flow the contract names a share, not the whole
    /// declaration: the share is acceptable iff the engine would stage it
    /// (the same [`crate::game::combat::staged_share_stageable`] gate the
    /// reducer applies, including what teammates already staged); when the
    /// share would also complete the declaration, the merged set must
    /// additionally pass full validation. (DeclareBlockers prompts name one
    /// defender at a time, so its owner set is always the singleton holder
    /// and the widened guard is equivalent there.)
    pub fn contains_action(&self, state: &GameState, action: &GameAction) -> bool {
        match (&state.waiting_for, action) {
            (
                WaitingFor::DeclareAttackers { .. },
                GameAction::DeclareAttackers { attacks, bands },
            ) if turn_control::decision_owners(state).contains(&self.semantic_owner) => {
                if state.staged_attack_declarations.is_empty() {
                    return crate::game::combat::validate_attack_declaration(state, attacks, bands)
                        .is_ok();
                }
                if crate::game::combat::staged_share_stageable(
                    state,
                    self.semantic_owner,
                    attacks,
                    bands,
                )
                .is_err()
                {
                    return false;
                }
                // The share stages; judge completion exactly as the reducer
                // does: only when every other living member already staged or
                // the merged set already covers every eligible attacker.
                let others_done = crate::game::combat::active_attacking_team(state)
                    .into_iter()
                    .filter(|member| {
                        *member != self.semantic_owner
                            && crate::game::players::is_alive(state, *member)
                    })
                    .all(|member| state.staged_attack_declarations.contains_key(&member));
                let mut merged: Vec<(ObjectId, AttackTarget)> = state
                    .staged_attack_declarations
                    .values()
                    .flat_map(|share| share.attacks.iter().copied())
                    .collect();
                merged.extend(attacks.iter().copied());
                let merged_ids: Vec<ObjectId> = merged.iter().map(|(id, _)| *id).collect();
                let covers_all = crate::game::combat::get_valid_attacker_ids(state)
                    .into_iter()
                    .all(|id| merged_ids.contains(&id));
                if !(others_done || covers_all) {
                    return true;
                }
                let mut merged_bands: Vec<Vec<ObjectId>> = state
                    .staged_attack_declarations
                    .values()
                    .flat_map(|share| share.bands.iter().cloned())
                    .collect();
                merged_bands.extend(bands.iter().cloned());
                crate::game::combat::validate_attack_declaration(state, &merged, &merged_bands)
                    .is_ok()
            }
            (
                WaitingFor::DeclareBlockers { player, .. },
                GameAction::DeclareBlockers { assignments },
            ) if turn_control::decision_owners(state).contains(&self.semantic_owner) => {
                crate::game::combat::validate_block_declaration_for_apply(
                    &ai_decision_state(state),
                    *player,
                    assignments,
                )
                .is_ok()
            }
            _ => self
                .candidates
                .iter()
                .any(|candidate| candidate_action_matches(&candidate.action, action)),
        }
    }
}

pub(crate) fn target_selection_requires_reducer_validation(state: &GameState) -> bool {
    // CR 601.2c + CR 601.2e-h + CR 602.2b: selecting a target can complete
    // target declaration and immediately check legality and pay the proposed
    // spell or activation cost. A later optional slot can become auto-skippable
    // only after this target is chosen, so the reducer is the sole authority for
    // whether a particular candidate completes the transition.
    matches!(&state.waiting_for, WaitingFor::TargetSelection { .. })
}

/// Whether a decision needs the reducer to validate an in-progress cast.
///
/// CR 601.2b-c: a kicker declaration precedes target selection and may replace
/// the spell's target requirements. The capability contract must therefore
/// simulate each such payment decision before issuing it; otherwise an AI can
/// decline the only target-enabling kicker and receive a targetless cast.
/// CR 601.2h: an unfinished mana payment cannot be finalized, so its pass
/// candidate must likewise be simulated before it enters the contract.
/// CR 732.2b: a shortcut responder may shorten only at a place the reducer admits.
fn decision_contract_requires_reducer_validation(state: &GameState) -> bool {
    target_selection_requires_reducer_validation(state)
        || matches!(
            &state.waiting_for,
            WaitingFor::ManaPayment { .. }
                | WaitingFor::RespondToShortcut { .. }
                | WaitingFor::RespondToPrecastCopyShortcut { .. }
        )
        || matches!(
            &state.waiting_for,
            WaitingFor::OptionalCostChoice {
                pending_cast,
                ..
            } if pending_cast.deferred_target_selection
        )
}

fn candidate_action_matches(issued: &GameAction, submitted: &GameAction) -> bool {
    match (issued, submitted) {
        (
            GameAction::SelectCards { cards: issued },
            GameAction::SelectCards { cards: submitted },
        ) => same_unordered_objects(issued, submitted),
        (
            GameAction::ChooseKeptCreatures { kept: issued },
            GameAction::ChooseKeptCreatures { kept: submitted },
        )
        | (
            GameAction::ChooseKeptPermanents { kept: issued },
            GameAction::ChooseKeptPermanents { kept: submitted },
        ) => same_unordered_objects(issued, submitted),
        (
            GameAction::DeclareAttackers {
                attacks: issued,
                bands: issued_bands,
            },
            GameAction::DeclareAttackers {
                attacks: submitted,
                bands: submitted_bands,
            },
        ) => same_unordered(issued, submitted) && issued_bands == submitted_bands,
        (
            GameAction::DeclareBlockers {
                assignments: issued,
            },
            GameAction::DeclareBlockers {
                assignments: submitted,
            },
        ) => same_unordered(issued, submitted),
        _ => issued == submitted,
    }
}

fn same_unordered_objects(
    issued: &[crate::types::identifiers::ObjectId],
    submitted: &[crate::types::identifiers::ObjectId],
) -> bool {
    same_unordered(issued, submitted)
}

fn same_unordered<T: Clone + Ord>(issued: &[T], submitted: &[T]) -> bool {
    let mut issued = issued.to_vec();
    let mut submitted = submitted.to_vec();
    issued.sort_unstable();
    submitted.sort_unstable();
    issued == submitted
}

pub fn build_decision_context(state: &GameState) -> AiDecisionContext {
    // The tactical layer must receive the same finite, engine-issued domain as
    // the action boundary. Returning a reconstructed action here is how a
    // policy could select arguments outside the prompt's bounds.
    let semantic_owner = state
        .waiting_for
        .acting_player()
        .or_else(|| state.waiting_for.acting_players().first().copied());
    let candidates = semantic_owner.map_or_else(Vec::new, |owner| {
        build_decision_context_for_semantic_owner(state, owner).candidates
    });
    AiDecisionContext {
        waiting_for: state.waiting_for.clone(),
        candidates,
    }
}

/// Build the AI view for one named semantic decision owner. Callers that
/// already know which pending player they are selecting for (simultaneous
/// mulligans and controlled turns) must use this rather than accepting the
/// generic context's first pending owner.
pub fn build_decision_context_for_semantic_owner(
    state: &GameState,
    semantic_owner: PlayerId,
) -> AiDecisionContext {
    AiDecisionContext {
        waiting_for: state.waiting_for.clone(),
        candidates: AiDecisionContract::issue(state, semantic_owner).candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::{
        ability::{Effect, ResolvedAbility},
        actions::GameAction,
        card_type::CoreType,
        format::FormatConfig,
        game_state::{StackEntry, StackEntryKind, StackResolutionBudget, StackResolutionPolicy},
        identifiers::{CardId, ObjectId},
        player::PlayerId,
        zones::Zone,
        Phase,
    };

    /// Issue #4878: the decision context is consumed directly by phase-ai, so
    /// it must canonicalize candidate enumeration order before trajectories
    /// score tied actions. The hand deliberately enumerates the two land
    /// actions in descending object-id order; removing the context sort makes
    /// this assertion fail while tests for other candidate consumers still pass.
    #[test]
    fn build_decision_context_canonicalizes_candidate_action_order() {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };

        let first_land = create_object(
            &mut state,
            CardId(1),
            player,
            "First Land".to_string(),
            Zone::Hand,
        );
        let second_land = create_object(
            &mut state,
            CardId(2),
            player,
            "Second Land".to_string(),
            Zone::Hand,
        );
        for object_id in [first_land, second_land] {
            state
                .objects
                .get_mut(&object_id)
                .expect("created land must exist")
                .card_types
                .core_types
                .push(CoreType::Land);
        }
        state.players[0].hand = [second_land, first_land].into_iter().collect();

        let context = build_decision_context(&state);
        let land_actions: Vec<_> = context
            .candidates
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::PlayLand { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect();

        assert_eq!(land_actions, vec![first_land, second_land]);
    }

    #[test]
    fn decision_contract_requires_an_exact_issued_action() {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let land = create_object(
            &mut state,
            CardId(1),
            player,
            "Bounded Land".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .expect("created land must exist")
            .card_types
            .core_types
            .push(CoreType::Land);
        state.players[0].hand.push_back(land);

        let contract = AiDecisionContract::issue(&state, player);
        let issued = GameAction::PlayLand {
            object_id: land,
            card_id: CardId(1),
        };
        assert!(contract.permits(&state, player, &issued));
        assert!(!contract.permits(
            &state,
            player,
            &GameAction::PlayLand {
                object_id: ObjectId(999),
                card_id: CardId(1),
            },
        ));
    }

    /// CR 805.5a: on a shared team turn parked on the representative, the
    /// decision contract covers a non-representative teammate, so the AI
    /// driver may act for them. Before the team-aware owner check, `permits`
    /// required the semantic owner to be the single holder named by
    /// `acting_players`, every AI ally action was rejected, and the driver
    /// stopped with `ApplyFailed` — allies never acted.
    #[test]
    fn teammate_action_passes_decision_contract_on_shared_team_turn() {
        let rep = PlayerId(0);
        // 2HG teams are adjacent seat pairs: P1 is P0's teammate, while P2
        // heads the opposing team.
        let ally = PlayerId(1);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.phase = Phase::PreCombatMain;
        state.active_player = rep;
        state.priority_player = rep;
        state.waiting_for = WaitingFor::Priority { player: rep };
        let land = create_object(
            &mut state,
            CardId(1),
            ally,
            "Ally Land".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .expect("created land must exist")
            .card_types
            .core_types
            .push(CoreType::Land);
        state.players[1].hand.push_back(land);

        let contract = AiDecisionContract::issue(&state, ally);
        let issued = GameAction::PlayLand {
            object_id: land,
            card_id: CardId(1),
        };
        assert!(
            contract.contains_action(&state, &issued),
            "the ally's land must be enumerated on the shared turn"
        );
        assert!(
            contract.permits(&state, ally, &issued),
            "a teammate owns the shared-turn decision, not just the holder"
        );
    }

    /// CR 805.10b: a teammate's contract accepts a legal attack declaration
    /// through the validator escape even when the heuristic sample never
    /// enumerated it. The ally's split attack (two attackers, different
    /// targets) is not among the emitted singles and same-target
    /// alpha-strikes, but the combat validator accepts it — pre-fix the
    /// escape required the holder, so the teammate's own attack plan was
    /// rejected from its contract.
    #[test]
    fn teammate_attack_declaration_uses_validator_escape_on_shared_team_turn() {
        use crate::game::combat::AttackTarget;

        let rep = PlayerId(0);
        let ally = PlayerId(1);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = rep;
        state.phase = crate::types::phase::Phase::DeclareAttackers;
        let make_attacker = |state: &mut GameState, card: u64| {
            let id = create_object(
                state,
                CardId(card),
                rep,
                format!("Attacker {card}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
            id
        };
        let a1 = make_attacker(&mut state, 1);
        let a2 = make_attacker(&mut state, 2);
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: rep,
            valid_attacker_ids: vec![a1, a2],
            declarer_valid_attacker_ids: vec![],
            valid_attack_targets: vec![
                AttackTarget::Player(PlayerId(2)),
                AttackTarget::Player(PlayerId(3)),
            ],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let contract = AiDecisionContract::issue(&state, ally);
        let split = GameAction::DeclareAttackers {
            attacks: vec![
                (a1, AttackTarget::Player(PlayerId(2))),
                (a2, AttackTarget::Player(PlayerId(3))),
            ],
            bands: vec![],
        };
        assert!(
            !contract
                .candidates
                .iter()
                .any(|candidate| candidate.action == split),
            "reach: the split attack must be off-sample for this to prove the escape"
        );
        assert!(
            contract.contains_action(&state, &split),
            "a legal declaration must pass the teammate's contract via the validator"
        );
        assert!(
            contract.permits(&state, ally, &split),
            "a teammate owns the shared attack declaration, not just the holder"
        );
    }

    #[test]
    fn decision_contract_accepts_an_issued_card_selection_in_any_order() {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            player,
            "First".to_string(),
            Zone::Hand,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            player,
            "Second".to_string(),
            Zone::Hand,
        );
        state.waiting_for = WaitingFor::OpeningHandBottomCards {
            pending: vec![crate::types::game_state::MulliganBottomEntry { player, count: 2 }],
            reason: crate::types::game_state::OpeningHandBottomReason::TinyLeadersMultiCommander,
        };

        let contract = AiDecisionContract::issue(&state, player);
        assert!(contract.permits(
            &state,
            player,
            &GameAction::SelectCards {
                cards: vec![second, first],
            },
        ));
    }

    fn priority_state(player: PlayerId) -> GameState {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        state
    }

    fn no_op_stack_entry(id: u64, controller: PlayerId) -> StackEntry {
        let object_id = ObjectId(id);
        StackEntry {
            id: object_id,
            source_id: object_id,
            controller,
            kind: StackEntryKind::ActivatedAbility {
                source_id: object_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    object_id,
                    controller,
                )),
            },
        }
    }

    #[test]
    fn stack_pass_proposal_uses_the_verified_recheck_seam() {
        let player = PlayerId(0);
        let mut state = priority_state(player);
        // P0's own entry: P1 has no standing pass over it
        // (`priority::standing_priority_pass`), so the session is retained.
        state
            .stack
            .push_back(no_op_stack_entry(70_101, PlayerId(0)));
        let contract = AiDecisionContract::issue(&state, player);

        assert!(matches!(
            apply_ai_action_proposal(&mut state, &contract, player, GameAction::PassPriority, 0),
            AiProposalApplication::AppliedStackPass { .. }
        ));
        assert_eq!(
            state
                .stack_resolution_session
                .as_ref()
                .map(|session| session.policy),
            Some(StackResolutionPolicy::RecheckNoMeaningfulPriorityAction),
        );
    }

    #[test]
    fn stale_stack_pass_proposal_is_not_a_rejected_ai_decision() {
        let player = PlayerId(0);
        let mut state = priority_state(player);
        state
            .stack
            .push_back(no_op_stack_entry(70_102, PlayerId(1)));
        let contract = AiDecisionContract::issue(&state, player);
        state.state_revision = state.state_revision.wrapping_add(1);

        assert!(matches!(
            apply_ai_action_proposal(&mut state, &contract, player, GameAction::PassPriority, 0),
            AiProposalApplication::Stale
        ));
        assert!(state.stack_resolution_session.is_none());
    }

    #[test]
    fn ai_pass_uses_the_ordinary_boundary_during_committed_stack_resolution() {
        let ai_player = PlayerId(1);
        let mut state = priority_state(ai_player);
        state
            .stack
            .push_back(no_op_stack_entry(70_103, PlayerId(0)));
        let baseline = state
            .auto_pass
            .iter()
            .map(|(&player, &mode)| (player, mode))
            .collect();
        crate::game::engine::install_stack_resolution_session(
            &mut state,
            [PlayerId(0)].into_iter().collect(),
            StackResolutionBudget::Unlimited,
            StackResolutionPolicy::Committed,
            baseline,
        );
        let contract = AiDecisionContract::issue(&state, ai_player);

        assert!(crate::game::engine::verified_ai_stack_pass_player(
            &state,
            &GameAction::PassPriority,
        )
        .is_none());
        assert!(matches!(
            apply_ai_action_proposal(
                &mut state,
                &contract,
                ai_player,
                GameAction::PassPriority,
                0
            ),
            AiProposalApplication::AppliedAction { .. }
        ));
    }

    /// CR 732.2a: a seat's key proposal applies under its preference contract though the seat
    /// owns no decision; the seat's decision contract refuses the same preference.
    #[test]
    fn a_preference_contract_admits_a_key_a_decision_contract_refuses() {
        use crate::types::game_state::{LoopDetectionMode, LoopRecordingKey};

        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut state = GameState::new(FormatConfig::standard(), 2, 7);
        state.phase = Phase::PreCombatMain;
        state.active_player = p0;
        state.priority_player = p0;
        state.waiting_for = WaitingFor::Priority { player: p0 };
        state.loop_detection = LoopDetectionMode::Tournament;
        state
            .loop_keys_held
            .insert(p1, crate::types::phase::PhaseStopScope::AllTurns);
        let release = GameAction::SetLoopRecordingKey {
            key: LoopRecordingKey::Released,
        };

        let mut refused = state.clone();
        let decision = AiDecisionContract::issue(&refused, p1);
        assert!(matches!(
            apply_ai_action_proposal(&mut refused, &decision, p1, release.clone(), 0),
            AiProposalApplication::Stale
        ));
        assert!(refused.loop_keys_held.contains_key(&p1));

        let preference = AiDecisionContract::for_preference(&state, p1, release.clone());
        assert!(matches!(
            apply_ai_action_proposal(&mut state, &preference, p1, release, 0),
            AiProposalApplication::AppliedAction { .. }
        ));
        assert!(state.loop_keys_held.is_empty());
    }
}
