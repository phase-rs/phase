use super::*;
use std::sync::Arc;

use crate::ai_support::AiDecisionContract;
use crate::game::combat::AttackTarget;
use crate::game::zones::create_object;
use crate::types::ability::{
    AbilityDefinition, AbilityKind, CopyRetargetPermission, Effect, PtValue, QuantityExpr,
    ResolvedAbility, StaticDefinition, TargetFilter,
};
use crate::types::actions::{GameAction, ResolveAllScope};
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    AutoPassRequest, CastingVariant, PriorityPassingMode, StackResolutionBudget,
    StackResolutionPolicy, TurnBoundary, YieldTarget,
};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::mana::ManaColor;
use crate::types::phase::{PhaseStop, PhaseStopScope};
use crate::types::statics::StaticMode;
use crate::types::zones::Zone;

fn stack_entry(controller: PlayerId) -> StackEntry {
    StackEntry {
        id: ObjectId(0),
        source_id: ObjectId(0),
        controller,
        kind: StackEntryKind::KeywordAction {
            action: KeywordAction::Equip {
                equipment: crate::types::identifiers::ObjectIncarnationRef::of(ObjectId(0), 0),
                target_creature: crate::types::identifiers::ObjectIncarnationRef::of(
                    ObjectId(0),
                    0,
                ),
            },
        },
    }
}

fn stop(phase: Phase, scope: PhaseStopScope) -> PhaseStop {
    PhaseStop { phase, scope }
}

fn is_pass(d: &AutoPassDecision) -> bool {
    matches!(d, AutoPassDecision::Pass)
}

fn is_finish(d: &AutoPassDecision) -> bool {
    matches!(d, AutoPassDecision::Finish)
}

fn is_break(d: &AutoPassDecision) -> bool {
    matches!(d, AutoPassDecision::Break)
}

fn priority_state() -> GameState {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_passes.clear();
    state.priority_pass_count = 0;
    state
}

fn add_untapped_creature(state: &mut GameState, controller: PlayerId, card_id: u64) -> ObjectId {
    let object_id = create_object(
        state,
        CardId(card_id),
        controller,
        "Combat creature".to_string(),
        Zone::Battlefield,
    );
    let object = state.objects.get_mut(&object_id).unwrap();
    object.card_types.core_types.push(CoreType::Creature);
    object.base_card_types = object.card_types.clone();
    object.base_power = Some(2);
    object.power = object.base_power;
    object.base_toughness = Some(2);
    object.toughness = object.base_toughness;
    object.summoning_sick = false;
    object_id
}

#[test]
fn apply_reconciles_eliminated_two_player_game_to_game_over() {
    let mut state = priority_state();
    state.players[1].is_eliminated = true;
    state.eliminated_players.push(PlayerId(1));

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::GameOver {
            winner: Some(PlayerId(0))
        }
    ));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::GameOver {
            winner: Some(PlayerId(0))
        }
    ));
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::GameOver {
            winner: Some(PlayerId(0))
        }
    )));
}

/// V7: the requested boundary is carried through the production
/// `SetAutoPass` dispatch into the stored `AutoPassMode` — not hardcoded to
/// `EndOfCurrentTurn`. Driven through `apply(GameAction::SetAutoPass)`, the real
/// request→mode conversion seam. The negative sibling proves the conversion is
/// not stuck on a single boundary.
#[test]
fn set_auto_pass_carries_requested_boundary_via_dispatch() {
    for until in [
        TurnBoundary::MyNextTurnStart,
        TurnBoundary::EndOfCurrentTurn,
    ] {
        let mut state = priority_state();
        apply(
            &mut state,
            PlayerId(0),
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until,
                    first_pass: Default::default(),
                },
            },
        )
        .unwrap();
        assert_eq!(
            state.auto_pass.get(&PlayerId(0)),
            Some(&AutoPassMode::UntilTurnBoundary { until }),
            "SetAutoPass must store the requested boundary {until:?}"
        );
    }
}

#[test]
fn declare_attackers_accepts_turn_boundary_auto_pass_but_rejects_stack_empty() {
    let waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: Vec::new(),
        valid_attack_targets: Vec::new(),
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    let mut state = priority_state();
    state.phase = Phase::DeclareAttackers;
    state.waiting_for = waiting_for;
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareAttackers, PhaseStopScope::AllTurns)],
    );

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("turn-boundary auto-pass is valid at Declare Attackers");
    assert_eq!(
        state.auto_pass.get(&PlayerId(0)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        })
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            ..
        }
    ));
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::AttackersDeclared { .. })),
        "the phase stop must leave the attacker prompt unsubmitted"
    );

    let error = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect_err("UntilStackEmpty must not bypass attacker declaration");
    assert!(matches!(error, EngineError::ActionNotAllowed(_)));
}

#[test]
fn declare_blockers_accepts_turn_boundary_auto_pass_but_rejects_stack_empty() {
    let waiting_for = WaitingFor::DeclareBlockers {
        player: PlayerId(0),
        valid_blocker_ids: Vec::new(),
        valid_block_targets: Default::default(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
    };
    let mut state = priority_state();
    state.phase = Phase::DeclareBlockers;
    state.active_player = PlayerId(1);
    state.waiting_for = waiting_for;
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns)],
    );

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("turn-boundary auto-pass is valid at Declare Blockers");
    assert_eq!(
        state.auto_pass.get(&PlayerId(0)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        })
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::DeclareBlockers {
            player: PlayerId(0),
            ..
        }
    ));
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::BlockersDeclared { .. })),
        "the phase stop must leave the blocker prompt unsubmitted"
    );

    let error = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect_err("UntilStackEmpty must not bypass blocker declaration");
    assert!(matches!(error, EngineError::ActionNotAllowed(_)));
}

#[test]
fn turn_boundary_auto_pass_submits_a_legal_empty_attacker_declaration() {
    let mut state = priority_state();
    let attacker = add_untapped_creature(&mut state, PlayerId(0), 910);
    state.phase = Phase::DeclareAttackers;
    state.combat = Some(crate::game::combat::CombatState::default());
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![attacker],
        valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("a legal empty attack declaration may be auto-submitted");

    assert!(!matches!(
        result.waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
}

#[test]
fn turn_boundary_auto_pass_does_not_bypass_must_attack() {
    let mut state = priority_state();
    let attacker = add_untapped_creature(&mut state, PlayerId(0), 911);
    state
        .objects
        .get_mut(&attacker)
        .unwrap()
        .static_definitions
        .push(StaticDefinition::new(StaticMode::MustAttack).affected(TargetFilter::SelfRef));
    state.phase = Phase::DeclareAttackers;
    state.combat = Some(crate::game::combat::CombatState::default());
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![attacker],
        valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("the preference itself is valid at Declare Attackers");

    assert!(matches!(
        result.waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    assert_eq!(
        state.auto_pass.get(&PlayerId(0)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "an unsatisfied must-attack requirement leaves the requested session armed"
    );
}

fn blockers_declaration_state(must_block: bool) -> GameState {
    let mut state = priority_state();
    let attacker = add_untapped_creature(&mut state, PlayerId(1), 912);
    let blocker = add_untapped_creature(&mut state, PlayerId(0), 913);
    if must_block {
        state
            .objects
            .get_mut(&blocker)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::MustBlock).affected(TargetFilter::SelfRef));
    }
    state.phase = Phase::DeclareBlockers;
    state.active_player = PlayerId(1);
    state.combat = Some(crate::game::combat::CombatState {
        attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
            attacker,
            PlayerId(0),
        )],
        ..Default::default()
    });
    state.waiting_for = WaitingFor::DeclareBlockers {
        player: PlayerId(0),
        valid_blocker_ids: vec![blocker],
        valid_block_targets: [(blocker, vec![attacker])].into_iter().collect(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
    };
    state
}

/// CR 509.1a: A defender may choose which creatures, if any, will block.
/// A turn-boundary shortcut cannot make that optional choice on the defender's
/// behalf, regardless of which boundary was requested.
#[test]
fn turn_boundary_auto_pass_retains_optional_blocker_declaration_for_both_boundaries() {
    for until in [
        TurnBoundary::EndOfCurrentTurn,
        TurnBoundary::MyNextTurnStart,
    ] {
        let mut state = blockers_declaration_state(false);
        let (blocker, attacker) = match &state.waiting_for {
            WaitingFor::DeclareBlockers {
                valid_blocker_ids,
                valid_block_targets,
                ..
            } => {
                let blocker = *valid_blocker_ids
                    .first()
                    .expect("fixture supplies one legal blocker");
                let attacker = *valid_block_targets
                    .get(&blocker)
                    .and_then(|targets| targets.first())
                    .expect("fixture supplies one legal block target");
                (blocker, attacker)
            }
            waiting_for => panic!("expected DeclareBlockers fixture, got {waiting_for:?}"),
        };

        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until,
                    first_pass: Default::default(),
                },
            },
        )
        .expect("turn-boundary auto-pass is a valid standing preference");

        assert_eq!(
            state.auto_pass.get(&PlayerId(0)),
            Some(&AutoPassMode::UntilTurnBoundary { until }),
            "the selected boundary remains stored while the defender decides"
        );
        assert!(matches!(
            result.waiting_for,
            WaitingFor::DeclareBlockers {
                player: PlayerId(0),
                ..
            }
        ));
        assert!(
            !result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::BlockersDeclared { .. })),
            "the preference must not submit the optional declaration"
        );

        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::DeclareBlockers {
                assignments: vec![(blocker, attacker)],
            },
        )
        .expect("the defender can still submit an actual legal block");

        assert!(result.events.iter().any(|event| matches!(
            event,
            GameEvent::BlockersDeclared { assignments, ..}
                if assignments == &vec![(blocker, attacker)]
        )));
    }
}

#[test]
fn no_legal_blockers_auto_submit_without_a_turn_boundary_preference() {
    let mut state = priority_state();
    let attacker = add_untapped_creature(&mut state, PlayerId(1), 914);
    state.phase = Phase::DeclareBlockers;
    state.active_player = PlayerId(1);
    state.combat = Some(crate::game::combat::CombatState {
        attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
            attacker,
            PlayerId(0),
        )],
        ..Default::default()
    });
    state.waiting_for = WaitingFor::DeclareBlockers {
        player: PlayerId(0),
        valid_blocker_ids: Vec::new(),
        valid_block_targets: Default::default(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
    };
    let waiting_for = state.waiting_for.clone();
    let mut result = ActionResult::applied(Vec::new(), waiting_for);

    assert!(run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable"));
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::BlockersDeclared { assignments, ..} if assignments.is_empty()
    )));
    assert!(!matches!(
        result.waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ));
}

#[test]
fn blockers_auto_submit_when_all_attackers_left_play() {
    let mut state = blockers_declaration_state(false);
    let attacker = match &state.waiting_for {
        WaitingFor::DeclareBlockers {
            valid_blocker_ids,
            valid_block_targets,
            ..
        } => {
            let blocker = *valid_blocker_ids
                .first()
                .expect("fixture supplies one legal blocker");
            *valid_block_targets
                .get(&blocker)
                .and_then(|targets| targets.first())
                .expect("fixture supplies one legal block target")
        }
        waiting_for => panic!("expected DeclareBlockers fixture, got {waiting_for:?}"),
    };
    state.objects.get_mut(&attacker).unwrap().zone = Zone::Graveyard;
    let waiting_for = state.waiting_for.clone();
    let mut result = ActionResult::applied(Vec::new(), waiting_for);

    assert!(run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable"));
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::BlockersDeclared { assignments, ..} if assignments.is_empty()
    )));
    assert!(!matches!(
        result.waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ));
}

#[test]
fn turn_boundary_auto_pass_does_not_bypass_must_block() {
    let mut state = blockers_declaration_state(true);

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("the preference itself is valid at Declare Blockers");

    assert!(matches!(
        result.waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ));
    assert_eq!(
        state.auto_pass.get(&PlayerId(0)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "an unsatisfied must-block requirement leaves the requested session armed"
    );
}

fn push_simple_stack_entry(state: &mut GameState, id: u64, controller: PlayerId) {
    state.stack.push_back(StackEntry {
        id: ObjectId(id),
        source_id: ObjectId(id),
        controller,
        kind: StackEntryKind::KeywordAction {
            action: KeywordAction::Crew {
                vehicle_id: ObjectId(id),
                paid_creature_ids: Vec::new(),
            },
        },
    });
}

fn draw_ability(source_id: ObjectId, controller: PlayerId) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        Vec::new(),
        source_id,
        controller,
    )
}

fn add_non_mana_activated_artifact(state: &mut GameState, controller: PlayerId) -> ObjectId {
    let object_id = create_object(
        state,
        CardId(900),
        controller,
        "Priority Action".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&object_id).unwrap();
    obj.card_types.core_types.push(CoreType::Artifact);
    Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    ));
    object_id
}

fn add_basic_mana_land(state: &mut GameState, controller: PlayerId) -> ObjectId {
    let object_id = create_object(
        state,
        CardId(901),
        controller,
        "Forest".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&object_id).unwrap();
    obj.card_types.core_types.push(CoreType::Land);
    obj.card_types.subtypes.push("Forest".to_string());
    object_id
}

fn push_spell(state: &mut GameState, id: ObjectId, controller: PlayerId, ability: ResolvedAbility) {
    state.stack.push_back(StackEntry {
        id,
        source_id: id,
        controller,
        kind: StackEntryKind::Spell {
            card_id: CardId(id.0),
            ability: Some(Box::new(ability)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
}

fn insect_token_effect() -> Effect {
    Effect::Token {
        enters_blocking: None,
        name: "Insect".to_string(),
        power: PtValue::Fixed(1),
        toughness: PtValue::Fixed(1),
        types: vec!["Creature".to_string()],
        colors: vec![ManaColor::Green],
        keywords: vec![],
        tapped: false,
        count: QuantityExpr::Fixed { value: 1 },
        owner: TargetFilter::Controller,
        attach_to: None,
        enters_attacking: false,
        attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
        supertypes: vec![],
        static_abilities: vec![],
        enter_with_counters: vec![],
        additional_members: Vec::new(),
    }
}

fn push_natural_token_batch(
    state: &mut GameState,
    source_id: ObjectId,
    first_entry_id: u64,
    count: u64,
) {
    for entry_id in first_entry_id..first_entry_id + count {
        state.stack.push_back(StackEntry {
            id: ObjectId(entry_id),
            source_id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id,
                ability: Box::new(ResolvedAbility::new(
                    insect_token_effect(),
                    Vec::new(),
                    source_id,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: Some("Landfall".to_string()),
                source_name: "Batch source".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
    }
}

#[test]
fn exit_when_no_auto_pass_set() {
    let state = GameState::default();
    assert!(matches!(
        priority_auto_pass_decision(&state, PlayerId(0)),
        AutoPassDecision::Exit
    ));
}

#[test]
fn until_end_of_turn_passes_through_empty_stack_without_phase_stop() {
    let mut state = GameState {
        phase: Phase::PostCombatMain,
        ..GameState::default()
    };
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(0))));
}

#[test]
fn until_end_of_turn_breaks_on_unyielded_opponent_stack_activity() {
    // Opponent spell/trigger on top must interrupt auto-pass so the player
    // always gets a chance to respond.
    let mut state = GameState::default();
    state.stack.push_back(stack_entry(PlayerId(1)));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    assert!(is_break(&priority_auto_pass_decision(&state, PlayerId(0))));
    assert!(
        state.auto_pass.contains_key(&PlayerId(0)),
        "the decision itself must leave the turn-boundary session armed"
    );
}

#[test]
fn turn_boundary_session_resumes_after_opponent_stack_entry_resolves() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 7_000, PlayerId(1));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    let mut paused = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    let advanced_before_response = run_auto_pass_loop(&mut state, &mut paused)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        !advanced_before_response,
        "reach guard: the unyielded opponent entry stops this run before priority passes"
    );
    assert!(matches!(
        paused.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(state.stack.len(), 1);
    assert!(
        state.auto_pass.contains_key(&PlayerId(0)),
        "the interrupted turn-boundary session remains armed while the player responds"
    );

    let after_local_pass = apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
    assert!(matches!(
        after_local_pass.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));

    let after_resolution = apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();

    assert!(
        after_resolution
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::StackResolved { .. })),
        "reach guard: the opponent entry resolved through the production priority pipeline"
    );
    assert!(state.stack.is_empty());
    assert!(matches!(
        after_resolution.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
    assert!(
        state.auto_pass.contains_key(&PlayerId(0)),
        "the ordinary post-resolution action boundary re-enters auto-pass without clearing the session"
    );
}

#[test]
fn until_end_of_turn_passes_through_own_stack_activity() {
    // MTGA-style: resolve your own spells without pausing.
    let mut state = GameState::default();
    state.stack.push_back(stack_entry(PlayerId(0)));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(0))));
}

#[test]
fn until_end_of_turn_finishes_at_configured_phase_stop() {
    // User-flagged phase stop halts auto-pass even when the stack is empty
    // and no opponent action has interrupted.
    let mut state = GameState {
        phase: Phase::DeclareBlockers,
        ..GameState::default()
    };
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns)],
    );
    assert!(is_finish(&priority_auto_pass_decision(&state, PlayerId(0))));
}

/// CR 507.2 + CR 117.3c: A beginning-of-combat phase stop interrupts an
/// `UntilTurnBoundary` shortcut at a usable priority window. The non-mana
/// activation proves this is a real priority window, not merely a rendered
/// phase marker.
#[test]
fn begin_combat_phase_stop_interrupts_auto_pass_with_usable_priority() {
    let mut state = priority_state();
    let artifact = add_non_mana_activated_artifact(&mut state, PlayerId(0));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::BeginCombat, PhaseStopScope::OwnTurn)],
    );

    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let at_begin_combat = apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert_eq!(state.phase, Phase::BeginCombat);
    assert!(matches!(
        at_begin_combat.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "the explicit stop must interrupt the standing auto-pass session"
    );

    let activated = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: artifact,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("a non-mana activated ability is legal in the stopped BeginCombat window");
    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        activated.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

/// V8: the per-window interrupt logic is boundary-agnostic. A
/// `MyNextTurnStart` session must Pass/Break/Finish in exactly the same windows as
/// the `EndOfCurrentTurn` sessions above (empty stack → Pass, opponent stack →
/// Break, phase stop → Finish). This composes with CR 117.3d yield handling
/// (unchanged) and guards against the decision arm ever branching on `until`.
#[test]
fn my_next_turn_start_window_behavior_matches_end_of_current_turn() {
    let mode = AutoPassMode::UntilTurnBoundary {
        until: TurnBoundary::MyNextTurnStart,
    };

    // Empty stack, no phase stop → Pass.
    let mut empty = GameState {
        phase: Phase::PostCombatMain,
        ..GameState::default()
    };
    empty.auto_pass.insert(PlayerId(0), mode);
    assert!(is_pass(&priority_auto_pass_decision(&empty, PlayerId(0))));

    // Opponent-controlled top-of-stack → Break.
    let mut opp = GameState::default();
    opp.stack.push_back(stack_entry(PlayerId(1)));
    opp.auto_pass.insert(PlayerId(0), mode);
    assert!(is_break(&priority_auto_pass_decision(&opp, PlayerId(0))));

    // User-flagged phase stop → Finish.
    let mut stopped = GameState {
        phase: Phase::DeclareBlockers,
        ..GameState::default()
    };
    stopped.auto_pass.insert(PlayerId(0), mode);
    stopped.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns)],
    );
    assert!(is_finish(&priority_auto_pass_decision(
        &stopped,
        PlayerId(0)
    )));
}

#[test]
fn until_end_of_turn_scope_gates_session_owner_auto_pass() {
    // The session owner's own-turn stop fires only when they are the active
    // player; an opponents'-turns stop fires only when they are NOT. This
    // proves scope gates the `phase_stop_hit` check in the `UntilTurnBoundary`
    // arm of `engine::priority_auto_pass_decision` against the live
    // active_player (CR 102.1).
    let base = |active: PlayerId, scope: PhaseStopScope| {
        // Living two-player board: the scope predicates consult liveness, and
        // a stateless default is not a real board.
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::DeclareBlockers;
        state.active_player = active;
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        state
            .phase_stops
            .insert(PlayerId(0), vec![stop(Phase::DeclareBlockers, scope)]);
        state
    };

    // OpponentsTurns stop, active player is the opponent → finishes.
    let opp_turn = base(PlayerId(1), PhaseStopScope::OpponentsTurns);
    assert!(is_finish(&priority_auto_pass_decision(
        &opp_turn,
        PlayerId(0)
    )));

    // OwnTurn stop, but active player is the opponent → does NOT finish (passes).
    let own_on_opp_turn = base(PlayerId(1), PhaseStopScope::OwnTurn);
    assert!(is_pass(&priority_auto_pass_decision(
        &own_on_opp_turn,
        PlayerId(0)
    )));
}

#[test]
fn phase_stop_hit_reads_per_player_preferences() {
    // active_player defaults to PlayerId(0) → PlayerId(0)'s own turn.
    let mut state = GameState {
        phase: Phase::DeclareBlockers,
        ..GameState::default()
    };
    // No entry for the player → no stop.
    assert!(!state.phase_stop_hit(PlayerId(0)));

    // Unrelated phase in the list → no stop.
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::Upkeep, PhaseStopScope::AllTurns)],
    );
    assert!(!state.phase_stop_hit(PlayerId(0)));

    // Current phase in the list → stop.
    state.phase_stops.insert(
        PlayerId(0),
        vec![
            stop(Phase::Upkeep, PhaseStopScope::AllTurns),
            stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns),
        ],
    );
    assert!(state.phase_stop_hit(PlayerId(0)));

    // Per-player: player 1's stops don't bleed into player 0.
    state.phase_stops.remove(&PlayerId(0));
    state.phase_stops.insert(
        PlayerId(1),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns)],
    );
    assert!(!state.phase_stop_hit(PlayerId(0)));
    assert!(state.phase_stop_hit(PlayerId(1)));
}

#[test]
fn phase_stop_hit_scope_resolves_against_active_player() {
    // 3 scopes × 2 turn-directions, resolved against the live active_player
    // (CR 102.1). Owner is PlayerId(0).
    let build = |active: PlayerId, scope: PhaseStopScope| {
        // Living two-player board: the scope predicates consult liveness, and
        // a stateless default is not a real board.
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::DeclareBlockers;
        state.active_player = active;
        state
            .phase_stops
            .insert(PlayerId(0), vec![stop(Phase::DeclareBlockers, scope)]);
        state
    };

    // AllTurns: fires regardless of whose turn it is.
    assert!(build(PlayerId(0), PhaseStopScope::AllTurns).phase_stop_hit(PlayerId(0)));
    assert!(build(PlayerId(1), PhaseStopScope::AllTurns).phase_stop_hit(PlayerId(0)));

    // OwnTurn: fires iff active_player == owner.
    assert!(build(PlayerId(0), PhaseStopScope::OwnTurn).phase_stop_hit(PlayerId(0)));
    assert!(!build(PlayerId(1), PhaseStopScope::OwnTurn).phase_stop_hit(PlayerId(0)));

    // OpponentsTurns: fires iff active_player != owner.
    assert!(!build(PlayerId(0), PhaseStopScope::OpponentsTurns).phase_stop_hit(PlayerId(0)));
    assert!(build(PlayerId(1), PhaseStopScope::OpponentsTurns).phase_stop_hit(PlayerId(0)));
}

#[test]
fn phase_stop_hit_is_independent_of_auto_pass_mode() {
    // Phase stops apply even without an active auto-pass session —
    // this is what closes the "no legal blockers auto-submitted
    // regardless of preference" gap.
    let mut state = GameState {
        phase: Phase::DeclareBlockers,
        ..GameState::default()
    };
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::AllTurns)],
    );
    assert!(state.phase_stop_hit(PlayerId(0)));
    assert!(!end_of_turn_active(&state, PlayerId(0)));
}

#[test]
fn declare_blockers_opponents_turns_stop_pauses_empty_blocker_submit() {
    // Matrix row 6: owner = defender P0; the attacker P1 is the active player.
    // An OpponentsTurns stop on Declare Blockers fires (owner != active_player),
    // so the engine must NOT auto-submit the empty blocker declaration — the
    // defender keeps the instant / Ninjutsu window (CR 102.1 live compare).
    let waiting_for = WaitingFor::DeclareBlockers {
        player: PlayerId(0),
        valid_blocker_ids: vec![],
        valid_block_targets: Default::default(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
    };
    // Living two-player board: the scope predicates consult liveness, and a
    // stateless default is not a real board.
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::DeclareBlockers;
    state.active_player = PlayerId(1);
    state.waiting_for = waiting_for.clone();
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::OpponentsTurns)],
    );
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    let mut result = ActionResult::applied(Vec::new(), waiting_for);
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::DeclareBlockers {
                player: PlayerId(0),
                ..
            }
        ),
        "OpponentsTurns stop fires on the attacker's turn → the empty-blocker \
         auto-submit is paused"
    );
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::BlockersDeclared { .. })),
        "the phase stop must not submit an empty blocker declaration"
    );
}

#[test]
fn declare_blockers_own_turn_stop_does_not_pause_on_opponents_turn() {
    // Matrix row 6 revert-discriminator: an OwnTurn stop does NOT fire on the
    // opponent's turn (owner P0 defender, active_player P1 attacker), so the
    // empty blocker declaration auto-submits and combat advances past the step.
    // Pre-scope code (`stops.contains(&phase)`) would have paused here — this
    // assertion flips if the scope fix is reverted.
    // Living two-player board: the scope predicates consult liveness, and a
    // stateless default is not a real board.
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::DeclareBlockers;
    state.active_player = PlayerId(1);
    // Minimal combat: P1's creature attacks P0, no blockers declared yet.
    let attacker = create_object(
        &mut state,
        CardId(950),
        PlayerId(1),
        "Attacker".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&attacker)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);
    state.combat = Some(crate::game::combat::CombatState {
        attackers: vec![crate::game::combat::AttackerInfo::attacking_player(
            attacker,
            PlayerId(0),
        )],
        ..Default::default()
    });

    let waiting_for = WaitingFor::DeclareBlockers {
        player: PlayerId(0),
        valid_blocker_ids: vec![],
        valid_block_targets: Default::default(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
    };
    state.waiting_for = waiting_for.clone();
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareBlockers, PhaseStopScope::OwnTurn)],
    );

    let mut result = ActionResult::applied(Vec::new(), waiting_for);
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        !matches!(result.waiting_for, WaitingFor::DeclareBlockers { .. }),
        "OwnTurn stop must not fire on the opponent's turn; empty blockers \
         auto-submit and combat advances past Declare Blockers"
    );
}

#[test]
fn declare_attackers_own_turn_stop_pauses_empty_attacker_submit() {
    // Matrix row 7: owner = active player P0 declaring attackers on their own
    // turn (CR 508.1). An OwnTurn stop on Declare Attackers fires (owner ==
    // active_player), so the engine must NOT auto-submit the empty attacker
    // declaration even with an armed UntilTurnBoundary session — the player keeps
    // the step to attack (CR 102.1 live compare).
    let waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![],
        valid_attack_targets: vec![],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    // Living two-player board: the scope predicates consult liveness, and a
    // stateless default is not a real board.
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::DeclareAttackers;
    state.active_player = PlayerId(0);
    state.waiting_for = waiting_for.clone();
    // Reach-guard: with the session armed, the empty-attacker arm would fire
    // (`end_of_turn_active` is true) absent the stop, so the pause is
    // attributable to the phase stop rather than a missing auto-pass session.
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::DeclareAttackers, PhaseStopScope::OwnTurn)],
    );

    let mut result = ActionResult::applied(Vec::new(), waiting_for);
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::DeclareAttackers {
                player: PlayerId(0),
                ..
            }
        ),
        "OwnTurn stop fires on the owner's own turn → the empty-attacker \
         auto-submit is paused"
    );
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::AttackersDeclared { .. })),
        "the phase stop must not submit an empty attacker declaration"
    );
}

#[test]
fn declare_attackers_opponents_turns_stop_does_not_pause_on_own_turn() {
    // Matrix row 7 revert-discriminator: an OpponentsTurns stop does NOT fire on
    // the owner's own turn (owner == active_player P0), so the armed session
    // auto-submits the empty attacker declaration and combat advances past
    // Declare Attackers. Pre-scope code (`stops.contains(&phase)`) would have
    // paused here — this assertion flips if the scope fix is reverted.
    let waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![],
        valid_attack_targets: vec![],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    // Living two-player board: the scope predicates consult liveness, and a
    // stateless default is not a real board.
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::DeclareAttackers;
    state.active_player = PlayerId(0);
    state.waiting_for = waiting_for.clone();
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(
            Phase::DeclareAttackers,
            PhaseStopScope::OpponentsTurns,
        )],
    );

    let mut result = ActionResult::applied(Vec::new(), waiting_for);
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        !matches!(result.waiting_for, WaitingFor::DeclareAttackers { .. }),
        "OpponentsTurns stop must not fire on the owner's own turn; empty \
         attackers auto-submit and combat advances past Declare Attackers"
    );
}

#[test]
fn until_stack_empty_resolves_large_stack_in_one_apply() {
    let mut state = priority_state();
    for idx in 0..264 {
        push_simple_stack_entry(&mut state, 10_000 + idx, PlayerId(0));
    }

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert!(state.stack.is_empty());
    assert!(!state.auto_pass.contains_key(&PlayerId(0)));
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
            .count(),
        264
    );
}

#[test]
fn direct_until_stack_empty_installs_a_fenced_session_before_auto_resolving() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_900, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    let session = state
        .stack_resolution_session
        .as_ref()
        .expect("a nonempty direct UntilStackEmpty request installs a session");
    assert_eq!(session.cursor, 0);
    assert_eq!(session.entries.len(), 1);
    assert_eq!(
        session.representatives,
        [PlayerId(0)].into_iter().collect(),
        "the direct request stores the semantic priority representative"
    );
    assert_eq!(session.policy, StackResolutionPolicy::Committed);
    assert_eq!(
        session.budget,
        crate::types::game_state::StackResolutionBudget::Unlimited
    );
    assert!(matches!(
        state.auto_pass.get(&PlayerId(0)),
        Some(AutoPassMode::UntilStackEmpty {
            policy: StackResolutionPolicy::Committed,
            ..
        })
    ));
}

#[test]
fn fenced_session_stops_before_passing_when_the_top_entry_changes() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_901, PlayerId(0));
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    state.auto_pass.insert(
        PlayerId(1),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    state.stack.back_mut().unwrap().source_id = ObjectId(19_902);

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        state.stack_resolution_session.is_none(),
        "a changed top fence tears down the authorization"
    );
    assert!(
        result.events.is_empty(),
        "the changed entry was never passed or resolved"
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
    assert_eq!(
        state.auto_pass.get(&PlayerId(1)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "teardown restores the complete pre-overlay preference map"
    );
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "the temporary representative overlay is removed with the session"
    );
}

#[test]
fn fenced_session_with_an_empty_stack_preserves_the_current_priority_window() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_902, PlayerId(0));
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let phase = state.phase;

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    state.stack.clear();

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(state.stack_resolution_session.is_none());
    assert!(result.events.is_empty());
    assert_eq!(
        state.phase, phase,
        "empty-session teardown must not advance a phase"
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
}

#[test]
fn fenced_session_with_a_new_top_entry_preserves_the_current_priority_window() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_903, PlayerId(0));
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let phase = state.phase;

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    push_simple_stack_entry(&mut state, 19_904, PlayerId(1));

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(state.stack_resolution_session.is_none());
    assert!(
        result.events.is_empty(),
        "the new entry is not auto-passed or resolved"
    );
    assert_eq!(state.stack.back().unwrap().id, ObjectId(19_904));
    assert_eq!(state.phase, phase);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
}

#[test]
fn fenced_session_budget_caps_the_resolver_before_a_natural_batch_can_escape() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_903, PlayerId(0));
    push_simple_stack_entry(&mut state, 19_904, PlayerId(0));
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.stack_resolution_session.as_mut().unwrap().budget =
        crate::types::game_state::StackResolutionBudget::from_legacy_max_resolutions(1);
    state.objects.remove(&priority_action);

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert_eq!(state.stack.len(), 1, "the one-entry budget is exact");
    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
            .count(),
        1
    );
    assert!(state.stack_resolution_session.is_none());
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn fenced_session_caps_a_natural_token_batch_at_its_matching_prefix() {
    let mut state = priority_state();
    let source_id = create_object(
        &mut state,
        CardId(19_911),
        PlayerId(0),
        "Batch source".to_string(),
        Zone::Battlefield,
    );
    push_natural_token_batch(&mut state, source_id, 19_912, 3);
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    if let StackEntryKind::TriggeredAbility { source_name, .. } =
        &mut state.stack.get_mut(0).unwrap().kind
    {
        *source_name = "Changed captured provenance".to_string();
    }

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert_eq!(
        state.stack.len(),
        1,
        "the third natural batch member remains frozen out"
    );
    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
            .count(),
        2,
        "the resolver receives the matching two-entry fence prefix, not its natural three-entry batch"
    );
    assert_eq!(
        state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .filter(|object| object.is_token)
            .count(),
        2,
        "the true token batch ran, but its execution was capped at the authorized prefix"
    );
    assert!(state.stack_resolution_session.is_none());
}

#[test]
fn fenced_session_stops_after_the_matching_top_when_a_lower_entry_changes() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_905, PlayerId(0));
    push_simple_stack_entry(&mut state, 19_906, PlayerId(0));
    push_simple_stack_entry(&mut state, 19_907, PlayerId(0));
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    state.stack.get_mut(1).unwrap().source_id = ObjectId(29_906);

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
            .count(),
        1,
        "the still-matching top reaches the ordinary resolver"
    );
    assert_eq!(state.stack.len(), 2);
    assert_eq!(state.stack.back().unwrap().id, ObjectId(19_906));
    assert!(state.stack_resolution_session.is_none());
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn nonrepresentative_set_auto_pass_survives_later_session_teardown() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_908, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    assert!(
        state.stack_resolution_session.is_some(),
        "P1's action keeps the session paused"
    );

    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
                first_pass: Default::default(),
            },
        },
    )
    .unwrap();

    assert!(
        state.stack_resolution_session.is_none(),
        "the exhausted cohort tears down"
    );
    assert_eq!(
        state.auto_pass.get(&PlayerId(1)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        }),
        "the nonrepresentative's accepted standing preference merged into the restore baseline"
    );
}

#[test]
fn nonrepresentative_cancel_does_not_resurrect_at_session_teardown() {
    let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    push_simple_stack_entry(&mut state, 19_908, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(2));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
                first_pass: Default::default(),
            },
        },
    )
    .unwrap();
    assert!(state.stack_resolution_session.is_some());
    assert!(state
        .stack_resolution_session
        .as_ref()
        .unwrap()
        .auto_pass_overlay
        .baseline
        .contains_key(&PlayerId(1)));

    apply(&mut state, PlayerId(1), GameAction::CancelAutoPass).unwrap();
    assert!(!state.auto_pass.contains_key(&PlayerId(1)));
    assert!(!state
        .stack_resolution_session
        .as_ref()
        .unwrap()
        .auto_pass_overlay
        .baseline
        .contains_key(&PlayerId(1)));

    // A fresh top invalidates P0's frozen cohort and exercises the ordinary
    // session teardown path after P1's out-of-turn preference cancellation.
    push_simple_stack_entry(&mut state, 19_909, PlayerId(2));
    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(state.stack_resolution_session.is_none());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(1)),
        "teardown must not restore P1's cancelled preference"
    );
}

#[test]
fn nonrepresentative_deliberate_action_does_not_resurrect_at_session_teardown() {
    let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    push_simple_stack_entry(&mut state, 19_910, PlayerId(0));
    let p1_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(2));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
                first_pass: Default::default(),
            },
        },
    )
    .unwrap();
    assert!(state.stack_resolution_session.is_some());

    // P2's meaningful action paused the session. Give P1 an ordinary priority
    // window, then activate its artifact through the production action route.
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    apply(
        &mut state,
        PlayerId(1),
        GameAction::ActivateAbility {
            source_id: p1_action,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();

    assert!(state.stack_resolution_session.is_none());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(1)),
        "a deliberate action must not be undone by the session's baseline restore"
    );
}

/// A mana ability is an off-stack, deliberate action. The frozen session must
/// end before its reducer boundary re-enters the authorization runner:
/// resolving its captured top entry after this tap would turn the
/// representative's decision to act into an unwanted pass.
#[test]
fn representative_mana_action_ends_session_without_resolving_frozen_entry() {
    let mut state = priority_state();
    let frozen_entry_id = ObjectId(19_911);
    push_simple_stack_entry(&mut state, frozen_entry_id.0, PlayerId(0));
    let p1_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let forest = add_basic_mana_land(&mut state, PlayerId(0));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );

    // P1's actionable artifact pauses the newly installed P0 cohort before
    // any captured entry resolves.
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    assert!(state.stack_resolution_session.is_some());
    assert_eq!(state.stack.back().unwrap().id, frozen_entry_id);

    // Give P0 a normal priority window with an otherwise inert opponent. The
    // mana action below is driven through the production reducer, not by
    // mutating the session or its cursor directly.
    state.objects.remove(&p1_action);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_passes.clear();
    state.priority_pass_count = 0;
    let selection =
        crate::game::mana_sources::activatable_mana_source_selections(&state, PlayerId(0))
            .into_iter()
            .find(|selection| selection.source.object_id == forest)
            .expect("the basic land exposes its production mana action");

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::TapLandForMana { selection },
    )
    .unwrap();

    assert!(state.stack_resolution_session.is_none());
    assert_eq!(state.stack.back().unwrap().id, frozen_entry_id);
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::StackResolved { .. })),
        "the former cohort must not resolve after the representative acts"
    );
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "teardown must not resurrect P0's pre-overlay auto-pass preference"
    );
}

/// A turn controller's deliberate Priority action belongs to the controlled
/// semantic seat. The frozen session and its restored preference must therefore
/// be keyed by P0, rather than the authenticated controller P2.
#[test]
fn turn_controller_action_ends_controlled_representative_session_without_resolving() {
    let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.turn_decision_controller = Some(PlayerId(2));
    state.priority_player = PlayerId(2);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_passes.clear();
    state.priority_pass_count = 0;

    let frozen_entry_id = ObjectId(19_912);
    push_simple_stack_entry(&mut state, frozen_entry_id.0, PlayerId(0));
    let p1_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let forest = add_basic_mana_land(&mut state, PlayerId(0));
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );

    // P2 is the authenticated controller, but this installs P0's semantic
    // Priority preference and pauses at P1's meaningful response.
    apply(
        &mut state,
        PlayerId(2),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    assert!(state.stack_resolution_session.is_some());
    assert_eq!(state.stack.back().unwrap().id, frozen_entry_id);

    // Give the controlled P0 seat another normal Priority window with no
    // opponent response. Activating a mana ability is a deliberate, off-stack
    // action that remains legal while the frozen entry is on the stack.
    state.objects.remove(&p1_action);
    state.priority_player = PlayerId(2);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_passes.clear();
    state.priority_pass_count = 0;
    let selection =
        crate::game::mana_sources::activatable_mana_source_selections(&state, PlayerId(0))
            .into_iter()
            .find(|selection| selection.source.object_id == forest)
            .expect("the basic land exposes its production mana action");
    let result = apply(
        &mut state,
        PlayerId(2),
        GameAction::TapLandForMana { selection },
    )
    .unwrap();

    assert!(state.stack_resolution_session.is_none());
    assert_eq!(state.stack.back().unwrap().id, frozen_entry_id);
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::StackResolved { .. })),
        "the former cohort must not resolve after P2 acts for P0"
    );
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "teardown must not resurrect P0's pre-overlay preference"
    );
}

#[test]
fn fenced_session_uses_the_captured_entry_when_its_source_id_is_reused() {
    let mut state = priority_state();
    let source_id = create_object(
        &mut state,
        CardId(19_909),
        PlayerId(0),
        "Original source".to_string(),
        Zone::Battlefield,
    );
    state.stack.push_back(StackEntry {
        id: ObjectId(19_910),
        source_id,
        controller: PlayerId(0),
        kind: StackEntryKind::ActivatedAbility {
            source_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                source_id,
                PlayerId(0),
            )),
        },
    });
    let priority_action = add_non_mana_activated_artifact(&mut state, PlayerId(1));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();
    state.objects.remove(&priority_action);
    let mut reused_source = state
        .objects
        .remove(&source_id)
        .expect("the original source exists before reuse");
    reused_source.name = "Reused source id".to_string();
    state.objects.insert(source_id, reused_source);

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(state.stack.is_empty());
    assert!(result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::StackResolved { .. })));
    assert!(state.stack_resolution_session.is_none());
}

#[test]
fn fenced_session_tears_down_when_resolution_ends_the_game() {
    let mut state = priority_state();
    state.players[1].life = 1;
    let ability = ResolvedAbility::new(
        Effect::LoseLife {
            amount: QuantityExpr::Fixed { value: 1 },
            target: None,
        },
        vec![crate::types::ability::TargetRef::Player(PlayerId(1))],
        ObjectId(19_916),
        PlayerId(0),
    );
    state.stack.push_back(StackEntry {
        id: ObjectId(19_916),
        source_id: ObjectId(19_916),
        controller: PlayerId(0),
        kind: StackEntryKind::TriggeredAbility {
            source_id: ObjectId(19_916),
            ability: Box::new(ability),
            condition: None,
            trigger_event: None,
            description: Some("Lose the last life".to_string()),
            source_name: "Terminal trigger".to_string(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    });

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::GameOver {
            winner: Some(PlayerId(0))
        }
    ));
    assert!(state.stack_resolution_session.is_none());
    assert!(!state.auto_pass.contains_key(&PlayerId(0)));
}

/// CR 805 + CR 810 + CR 117.6: on shared team turns the live runner
/// drives a printed Bolt through the full post-cast pass succession —
/// P3 from its standing preference, P0 from P2's live session under
/// {P2} representatives — stopping sessionless at P2 and under the
/// live session at P1, until P1's pass resolves the Bolt for 3
/// (CR 120.3a + CR 810.4).
#[test]
fn two_hg_session_uses_team_representatives_in_the_live_runner() {
    use crate::game::players::team_life_total;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::ability::TargetRef;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::StackEntryKind;
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

    // 2HG on P0's team turn: P2 holds a printed Bolt (verbatim Oracle,
    // printed {R} cost) plus exactly the red to cast it.
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P2, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Reach the cast window through production passes: the active team
    // passes across the table to the opposing representative. CR 805.5b:
    // each pass hands the window to the teammate who still owes.
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "CR 805.5b: P0's pass must hand the window to P1, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "CR 805.5b: the active team complete, priority must reach P2, got {:?}",
        runner.state().waiting_for
    );

    // P2 casts at P0 through the cast pipeline. The commit leaves the
    // spell pending on the stack — `.resolve()` would drive every pass
    // and resolve it, and the pending succession below is the point.
    let _committed = runner.cast(bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    // A cast clears recorded passes, so the pre-cast P0/P1 passes are
    // gone and the succession below starts clean.
    assert!(
        runner.state().priority_passes.is_empty(),
        "a cast must clear recorded passes"
    );
    assert!(
        runner.state().players[2].mana_pool.is_empty(),
        "the printed {{R}} cost must spend P2's pool exactly"
    );
    // CR 117.3c: the caster receives priority after casting.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "CR 117.3c: P2 must hold priority after casting, got {:?}",
        runner.state().waiting_for
    );
    // Liveness: the pending entry is P2's Bolt spell aimed at P0.
    let pending = runner.state().stack.back().expect("the Bolt is pending");
    assert_eq!(pending.controller, P2);
    assert_eq!(runner.state().objects[&pending.id].name, "Lightning Bolt");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &pending.kind
    else {
        panic!("the pending Bolt must carry its resolving ability");
    };
    assert_eq!(ability.targets, vec![TargetRef::Player(P0)]);

    // P3 installs first: a non-holder member install (owner P3 via
    // `members.contains`, :12354-12357) stores the legacy preference
    // without passing — the :11812-11817 early return — and creates no
    // session. The store lands over the non-empty [Bolt] stack with
    // `initial_stack_len: 1` (:11866-11868), so the legacy scan reads
    // Pass, not Finish (:10018). The install's trailing production
    // loop then drives P3 via the standing scan (O-v1 Stop + session
    // none + only P3 holding a preference: the scan is the sole
    // passer) and stops sessionless at P2; the window stays at P2 per
    // holder-sticky rotation (the unpassed holder keeps the window).
    apply(
        runner.state_mut(),
        P3,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P3 installs its standing preference");
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "P3's non-holder install stores legacy without a session"
    );
    assert_eq!(
        runner
            .state()
            .auto_pass
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([P3]),
        "only P3 holds a preference after its install"
    );
    assert_eq!(
        runner
            .state()
            .priority_passes
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([P3]),
        "the trailing loop drove P3 via the standing scan and stopped at P2"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "the loop must stop sessionless at P2 with the window staying, got {:?}",
        runner.state().waiting_for
    );

    // P2 installs as holder (owner P2 via the submitter==holder early
    // return, :12351-12352): the session installs with {P2}
    // representatives — S1(b) leaves no alternative, since a
    // cross-team install would resolve to the holder — and the install
    // passes P2 immediately (O-v2 Stop on the pre-install state: P2's
    // pass is the install's). The trailing production loop drives P0
    // via the session seam (owner-only recording, :11850-11853, plus
    // the M-v3 `Drive{P0, Some(1)}` control: P0's pass is the loop's)
    // and stops at P1. CR 805.5b: the window names the teammate who
    // still owes.
    apply(
        runner.state_mut(),
        P2,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P2 installs the stack session");
    assert_eq!(
        runner
            .state()
            .stack_resolution_session
            .as_ref()
            .expect("P2's holder install creates the session")
            .representatives,
        [P2].into_iter().collect(),
        "the live session represents the installing team by {{P2}}"
    );
    assert_eq!(
        runner
            .state()
            .auto_pass
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([P2, P3]),
        "both installs recorded as preferences"
    );
    assert_eq!(
        runner
            .state()
            .priority_passes
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([P0, P2, P3]),
        "P2 passed by its install, P0 driven by the session seam, P3 by the standing scan"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "CR 805.5b: the loop must stop at P1, the teammate who still owes, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        !runner.state().priority_passes.contains(&P1),
        "P1 owes: session consent never blankets a non-representative teammate"
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(team_life_total(runner.state(), P0), 30);
    assert_eq!(team_life_total(runner.state(), P2), 30);

    // Stop stability: the loop run directly from the stopped state
    // drives nothing (O-v4 Stop) and moves neither the window nor the
    // pass records.
    let passes_before = runner.state().priority_passes.clone();
    let mut stop_probe = ActionResult::applied(Vec::new(), runner.state().waiting_for.clone());
    assert!(
        !run_auto_pass_loop(runner.state_mut(), &mut stop_probe).expect("the stop-proof loop runs"),
        "run_auto_pass_loop must report no drive with P1 owing"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "the stop-proof loop must leave the window at P1, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().priority_passes,
        passes_before,
        "the stop-proof loop must leave pass records unchanged"
    );

    // CR 805.5b: P1's pass completes the active team's pass. Both teams
    // have now passed in succession (CR 117.4), so the top of the stack
    // resolves and the active team receives priority, surfaced on P0.
    let tail = apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("P1 completes the succession");
    assert!(
        runner.state().stack.is_empty(),
        "P1's pass must resolve the Bolt"
    );
    assert_eq!(
        team_life_total(runner.state(), P0),
        27,
        "Bolt deals 3 to P0's team (CR 120.3a + CR 810.4)"
    );
    assert_eq!(
        team_life_total(runner.state(), P2),
        30,
        "the opposing team's shared total is untouched"
    );
    let resolved: Vec<_> = tail
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        resolved,
        vec![bolt],
        "exactly one StackResolved for the Bolt, attributed in P1's tail"
    );
    // CR 805.5b: the active team receives priority after the resolve.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "CR 805.5b: priority must return to the active player, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(
        runner.state().priority_passes.is_empty(),
        "passes reset after the round resolves"
    );
    assert!(runner.state().stack_resolution_session.is_none());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
}

#[test]
fn until_stack_empty_stops_on_non_requester_meaningful_action() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 20_000, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
    assert!(
        state.auto_pass.contains_key(&PlayerId(0)),
        "requester's session stays active while waiting on opponent action"
    );
}

/// Item A (revert-failing perf): the auto-pass meaningful-action probe takes
/// the flat priority-action path, which skips the `legal_actions_full`
/// spell-cost object-walk entirely. Pre-fix the probe called
/// `legal_actions` → `legal_actions_full`, bumping the spell-cost sweep
/// counter once per probe; post-fix it does zero sweeps. The probe still
/// detects the meaningful activated ability (byte-identical verdict).
#[test]
fn priority_probe_skips_spell_cost_sweep() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_000, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(0));

    crate::game::perf_counters::reset();
    let meaningful = priority_player_has_meaningful_action(&state);
    let snap = crate::game::perf_counters::snapshot();

    assert!(
        meaningful,
        "probe detects the castable Draw activation (verdict preserved)"
    );
    assert_eq!(
        snap.legal_actions_spell_cost_sweeps, 0,
        "flat probe path takes no spell-cost sweep (revert-failing: pre-fix = 1)"
    );
}

/// Item A behavior parity: with only `PassPriority` available the probe
/// reports no meaningful action, identical to pre-change.
#[test]
fn priority_probe_false_when_only_pass_available() {
    let state = priority_state();
    assert!(
        !priority_player_has_meaningful_action(&state),
        "an empty board with only PassPriority has no meaningful action"
    );
}

#[test]
fn verified_ai_pass_installs_rechecking_session_and_pauses_for_unverified_priority() {
    let mut state = priority_state();
    // P0's own entries: P1 has no standing pass over them (`priority::standing_priority_pass`).
    push_simple_stack_entry(&mut state, 30_101, PlayerId(0));
    let contract = AiDecisionContract::issue(&state, PlayerId(0));

    let result = apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(0),
        &contract,
        GameAction::PassPriority,
    )
    .expect("the issued AI pass starts its fenced recheck session");

    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
    let session = state
        .stack_resolution_session
        .as_ref()
        .expect("an unverified follow-up priority window retains the AI session");
    assert_eq!(
        session.policy,
        StackResolutionPolicy::RecheckNoMeaningfulPriorityAction
    );
    assert_eq!(session.cursor, 0);
    assert!(session.representatives.contains(&PlayerId(0)));
}

#[test]
fn resolve_all_supersedes_a_rechecking_ai_session_and_retains_auto_pass_baseline() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_109, PlayerId(1));
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    state.priority_player = PlayerId(1);
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    let contract = AiDecisionContract::issue(&state, PlayerId(1));
    apply_verified_ai_priority_pass(&mut state, PlayerId(1), &contract, GameAction::PassPriority)
        .expect("the AI pass installs its provisional recheck session");
    assert!(matches!(
        state
            .stack_resolution_session
            .as_ref()
            .map(|session| session.policy),
        Some(StackResolutionPolicy::RecheckNoMeaningfulPriorityAction)
    ));

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        },
    )
    .expect("the priority holder may replace an AI recheck with Resolve All");

    assert!(matches!(
        result.waiting_for,
        WaitingFor::ResolveAllConsent {
            representative: PlayerId(1),
            ..
        }
    ));
    assert!(state.stack_resolution_session.is_none());
    assert!(matches!(
        state
            .resolve_all_consent_run
            .as_ref()
            .and_then(|run| run.auto_pass_baseline.as_ref())
            .and_then(|baseline| baseline.get(&PlayerId(0))),
        Some(AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn
        })
    ));
}

#[test]
fn verified_ai_pass_cache_never_passes_an_unverified_representative() {
    let mut state = priority_state();
    // P0's own entries: P1 has no standing pass over them (`priority::standing_priority_pass`).
    push_simple_stack_entry(&mut state, 30_110, PlayerId(0));
    push_simple_stack_entry(&mut state, 30_111, PlayerId(0));
    let contract = AiDecisionContract::issue(&state, PlayerId(0));

    crate::game::perf_counters::reset();
    apply_verified_ai_priority_pass(&mut state, PlayerId(0), &contract, GameAction::PassPriority)
        .expect("the issued pass starts the retained session");
    let counters = crate::game::perf_counters::snapshot();

    assert_eq!(
        counters.priority_cast_probe_builds, 0,
        "the cache must avoid a synthetic probe before the next verified pass"
    );
    assert_eq!(
        counters.priority_cast_probe_state_clones, 0,
        "the cache must not clone state for a synthetic priority probe"
    );
    assert!(
        state.stack_resolution_session.is_some(),
        "the fenced cohort remains available for an unverified representative"
    );
    assert_eq!(state.stack.len(), 2, "no entry resolves without a new pass");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
    assert!(
        apply_verified_ai_priority_pass(
            &mut state,
            PlayerId(0),
            &contract,
            GameAction::PassPriority,
        )
        .is_err(),
        "the prior contract cannot authorize P1's distinct priority window"
    );
}

#[test]
fn stale_verified_ai_pass_does_not_install_a_session() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_102, PlayerId(1));
    let contract = AiDecisionContract::issue(&state, PlayerId(0));
    state.state_revision = state.state_revision.saturating_add(1);

    assert!(apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(0),
        &contract,
        GameAction::PassPriority,
    )
    .is_err());
    assert!(
        state.stack_resolution_session.is_none(),
        "a stale AI contract must not promote an ordinary priority window"
    );
}

#[test]
fn verified_ai_pass_rejects_foreign_and_nonpass_submissions_without_mutation() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_105, PlayerId(1));
    let contract = AiDecisionContract::issue(&state, PlayerId(0));
    let before = state.clone();

    assert!(apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(1),
        &contract,
        GameAction::PassPriority,
    )
    .is_err());
    assert_eq!(state, before, "a foreign actor must not install a session");

    assert!(apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(0),
        &contract,
        GameAction::Concede {
            player_id: PlayerId(0)
        },
    )
    .is_err());
    assert_eq!(state, before, "a non-pass must not install a session");
}

#[test]
fn another_canonical_representative_can_continue_a_rechecking_session() {
    let mut state = priority_state();
    // P0's own entries: P1 has no standing pass over them (`priority::standing_priority_pass`).
    push_simple_stack_entry(&mut state, 30_106, PlayerId(0));
    push_simple_stack_entry(&mut state, 30_107, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let first_contract = AiDecisionContract::issue(&state, PlayerId(0));

    apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(0),
        &first_contract,
        GameAction::PassPriority,
    )
    .expect("the first AI representative starts the session");
    let second_contract = AiDecisionContract::issue(&state, PlayerId(1));

    let second_result = apply_verified_ai_priority_pass(
        &mut state,
        PlayerId(1),
        &second_contract,
        GameAction::PassPriority,
    )
    .expect("a second representative may supply its own fresh AI pass");

    assert!(
        state.stack_resolution_session.is_none(),
        "once every representative has a verified pass, the fenced cohort drains"
    );
    assert!(state.stack.is_empty());
    assert!(second_result.events.iter().any(|event| matches!(
        event,
        GameEvent::StackResolved {
            object_id: ObjectId(30_107),
            ..
        }
    )));
}

#[test]
fn explicit_pass_advances_the_recheck_session_cursor_at_one_resolution_boundary() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_103, PlayerId(1));
    push_simple_stack_entry(&mut state, 30_104, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(0));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));
    let baseline = state
        .auto_pass
        .iter()
        .map(|(&player, &mode)| (player, mode))
        .collect();
    install_stack_resolution_session(
        &mut state,
        [PlayerId(0)].into_iter().collect(),
        StackResolutionBudget::Unlimited,
        StackResolutionPolicy::RecheckNoMeaningfulPriorityAction,
        baseline,
    );

    apply(&mut state, PlayerId(0), GameAction::PassPriority)
        .expect("the first explicit pass changes priority");
    apply(&mut state, PlayerId(1), GameAction::PassPriority)
        .expect("the all-pass boundary resolves exactly one rechecked entry");

    let session = state
        .stack_resolution_session
        .as_ref()
        .expect("the next fenced entry remains available for a fresh AI recheck");
    assert_eq!(session.cursor, 1);
    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

/// Installs a rechecking session over the whole stack with both seats as
/// representatives and `verified` as the seats whose verified pass is cached.
fn install_recheck_session(state: &mut GameState, verified: &[PlayerId]) {
    install_stack_resolution_session(
        state,
        BTreeSet::from([PlayerId(0), PlayerId(1)]),
        StackResolutionBudget::Unlimited,
        StackResolutionPolicy::RecheckNoMeaningfulPriorityAction,
        BTreeMap::new(),
    );
    state
        .stack_resolution_session
        .as_mut()
        .expect("the session was just installed")
        .verified_pass_owners
        .extend(verified.iter().copied());
}

/// P1's entry at the bottom, P0's three entries above it (top last).
fn own_run_above_an_opponent_entry() -> GameState {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_201, PlayerId(1));
    for id in 30_202..=30_204 {
        push_simple_stack_entry(&mut state, id, PlayerId(0));
    }
    state
}

/// CR 117.3b + CR 117.4 + CR 732.2b: each skipped window is authorized against
/// its own top. P0's standing pass covers the windows over its own entries but
/// not the window over P1's entry, so the boundary stops before it.
#[test]
fn authorized_limit_stops_before_a_window_a_participant_has_not_authorized() {
    let mut state = own_run_above_an_opponent_entry();
    install_recheck_session(&mut state, &[PlayerId(1)]);
    assert_eq!(stack_resolution_session_authorized_limit(&state), Some(3));

    // Sibling: with P0 verified too, the bottom window is authorized as well.
    let mut both_verified = own_run_above_an_opponent_entry();
    install_recheck_session(&mut both_verified, &[PlayerId(0), PlayerId(1)]);
    assert_eq!(
        stack_resolution_session_authorized_limit(&both_verified),
        Some(4)
    );

    // CR 117.1: Full Control withholds every window of that seat, own or not.
    let mut p0_full_control = own_run_above_an_opponent_entry();
    install_recheck_session(&mut p0_full_control, &[PlayerId(1)]);
    p0_full_control
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::FullControl);
    assert_eq!(
        stack_resolution_session_authorized_limit(&p0_full_control),
        Some(1)
    );

    let mut p1_full_control = own_run_above_an_opponent_entry();
    install_recheck_session(&mut p1_full_control, &[PlayerId(0), PlayerId(1)]);
    p1_full_control
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::FullControl);
    assert_eq!(
        stack_resolution_session_authorized_limit(&p1_full_control),
        Some(1)
    );
}

/// CR 117.3d: the live window of an unverified representative is passed when
/// its standing pass covers the top — its own entry — and paused otherwise.
#[test]
fn recheck_live_window_decision_follows_the_standing_pass() {
    let mut state = own_run_above_an_opponent_entry();
    install_recheck_session(&mut state, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut state,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 3 }
    ));

    // P1 controls the top: P0 has no standing pass over it.
    let mut opponent_top = priority_state();
    for id in 30_202..=30_203 {
        push_simple_stack_entry(&mut opponent_top, id, PlayerId(0));
    }
    push_simple_stack_entry(&mut opponent_top, 30_204, PlayerId(1));
    install_recheck_session(&mut opponent_top, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut opponent_top,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::PauseRetained
    ));

    // CR 117.1: Full Control keeps the live window under the existing gate,
    // and the session survives for an explicit decision.
    let mut full_control = own_run_above_an_opponent_entry();
    install_recheck_session(&mut full_control, &[PlayerId(1)]);
    full_control
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::FullControl);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut full_control,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Pause
    ));
    assert!(full_control.stack_resolution_session.is_some());
}

/// P1's Landfall trigger from a source with card id 77, alone on the stack,
/// under a rechecking session in which only P1 has verified.
fn opponent_trigger_under_recheck(yield_target: Option<YieldTarget>) -> GameState {
    let mut state = priority_state();
    let source = ObjectId(30_301);
    let mut ability = draw_ability(source, PlayerId(1));
    ability.set_test_trigger_source_recursive(2, CardId(77));
    state.stack.push_back(StackEntry {
        id: ObjectId(30_302),
        source_id: source,
        controller: PlayerId(1),
        kind: StackEntryKind::TriggeredAbility {
            source_id: source,
            ability: Box::new(ability),
            condition: None,
            trigger_event: None,
            description: Some("Landfall".to_string()),
            source_name: "Yielded source".to_string(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    });
    if let Some(target) = yield_target {
        state.add_priority_yield(PlayerId(0), target);
    }
    install_recheck_session(&mut state, &[PlayerId(1)]);
    state
}

/// CR 117.3d: a yield to the top triggered ability is a standing pass, so the
/// session passes the yielding representative's live window.
#[test]
fn standing_pass_over_a_yielded_trigger_authorizes_the_window() {
    let mut yielded = opponent_trigger_under_recheck(Some(YieldTarget::AllCopies {
        card_id: CardId(77),
        trigger_description: None,
    }));
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut yielded,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 1 }
    ));

    let mut not_yielded = opponent_trigger_under_recheck(None);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut not_yielded,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::PauseRetained
    ));

    // Yield precision: a yield to a different trigger of the same card does
    // not cover this one.
    let mut other_trigger = opponent_trigger_under_recheck(Some(YieldTarget::AllCopies {
        card_id: CardId(77),
        trigger_description: Some("Upkeep".to_string()),
    }));
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut other_trigger,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::PauseRetained
    ));
}

/// Committed sessions keep their non-representative rule: the live window of a
/// non-representative is rechecked for a meaningful action, and the standing
/// pass over its own top does not override that.
#[test]
fn committed_session_is_unchanged_by_the_standing_pass() {
    let committed_state = |with_action: bool| {
        let mut state = priority_state();
        push_simple_stack_entry(&mut state, 30_401, PlayerId(1));
        if with_action {
            add_non_mana_activated_artifact(&mut state, PlayerId(1));
        }
        install_stack_resolution_session(
            &mut state,
            BTreeSet::from([PlayerId(0)]),
            StackResolutionBudget::Unlimited,
            StackResolutionPolicy::Committed,
            BTreeMap::new(),
        );
        state.priority_player = PlayerId(1);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        state
    };

    let mut holding_action = committed_state(true);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut holding_action,
            PlayerId(1),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Pause
    ));

    let mut no_action = committed_state(false);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut no_action,
            PlayerId(1),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 1 }
    ));
}

/// P0's own spell "return a land you control to its owner's hand" (chosen as it
/// resolves) alone on the stack, with P0's Forest — a mana source P0 can
/// activate now — untapped or tapped.
fn own_bounce_of_your_land(forest_tapped: bool) -> GameState {
    let mut scenario = crate::game::scenario::GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(PlayerId(0), ManaColor::Green);
    let mut state = scenario.build().state().clone();
    state.objects.get_mut(&forest).unwrap().tapped = forest_tapped;
    let source = ObjectId(30_501);
    push_spell(
        &mut state,
        source,
        PlayerId(0),
        ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::land()
                        .controller(crate::types::ability::ControllerRef::You),
                ),
                destination: None,
                selection: crate::types::ability::BounceSelection::AtResolution,
            },
            vec![],
            source,
            PlayerId(0),
        ),
    );
    state
}

/// CR 117.1d + CR 605.3a: an own top that can move one of the player's
/// activatable mana sources off the battlefield is `Held`, not a standing pass,
/// so a rechecking session pauses an unverified representative's live window
/// and authorizes no skipped window over it.
#[test]
fn recheck_session_pauses_an_own_top_held_for_a_removable_mana_source() {
    // The look-ahead: with an own inert entry above the bounce, the skipped
    // window over the bounce is authorized only when nothing can be lost. The
    // bounce is a trigger here (Guildless Commons: "When this land enters,
    // return a land you control to its owner's hand."), since a spell resolves
    // alone and its window is never looked ahead to.
    for (forest_tapped, limit) in [(false, 1), (true, 2)] {
        let mut state = own_bounce_of_your_land(forest_tapped);
        let spell = state.stack.pop_back().expect("the bounce is on the stack");
        let StackEntryKind::Spell {
            ability: Some(ability),
            ..
        } = spell.kind
        else {
            unreachable!("own_bounce_of_your_land pushes a spell with an ability");
        };
        state.stack.push_back(StackEntry {
            kind: StackEntryKind::TriggeredAbility {
                source_id: spell.source_id,
                ability,
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Guildless Commons".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
            ..spell
        });
        push_simple_stack_entry(&mut state, 30_502, PlayerId(0));
        install_recheck_session(&mut state, &[PlayerId(1)]);
        assert_eq!(
            stack_resolution_session_authorized_limit(&state),
            Some(limit),
            "Forest tapped: {forest_tapped}"
        );
    }

    let mut held = own_bounce_of_your_land(false);
    install_recheck_session(&mut held, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut held,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::PauseRetained
    ));

    // Control: with the Forest tapped nothing can be lost, so the own-object
    // standing pass authorizes the window again.
    let mut granted = own_bounce_of_your_land(true);
    install_recheck_session(&mut granted, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut granted,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 1 }
    ));
}

/// CR 117.1d + CR 605.3a: a turn-boundary session breaks on an own top that is
/// `Held` for a removable mana source, and keeps passing own tops otherwise.
#[test]
fn until_end_of_turn_breaks_on_an_own_top_held_for_a_removable_mana_source() {
    for (forest_tapped, expect_break) in [(false, true), (true, false)] {
        let mut state = own_bounce_of_your_land(forest_tapped);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        let decision = priority_auto_pass_decision(&state, PlayerId(0));
        if expect_break {
            assert!(is_break(&decision), "untapped Forest: the window is held");
        } else {
            assert!(is_pass(&decision), "tapped Forest: own top passes");
        }
    }
}

/// Basalt Monolith, verbatim.
const BASALT_MONOLITH: &str = "This artifact doesn't untap during your untap step.\n{T}: Add {C}{C}{C}.\n{3}: Untap this artifact.";

/// P0's Basalt Monolith, untapped or tapped, with its own "{3}: Untap this
/// artifact." alone on the stack.
fn own_basalt_untap(monolith_tapped: bool) -> GameState {
    let mut scenario = crate::game::scenario::GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let monolith = scenario
        .add_artifact_from_oracle(PlayerId(0), "Basalt Monolith", BASALT_MONOLITH)
        .id();
    let mut state = scenario.build().state().clone();
    state.objects.get_mut(&monolith).unwrap().tapped = monolith_tapped;
    state.stack.push_back(StackEntry {
        id: ObjectId(30_601),
        source_id: monolith,
        controller: PlayerId(0),
        kind: StackEntryKind::ActivatedAbility {
            source_id: monolith,
            ability: Box::new(ResolvedAbility::new(
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    scope: crate::types::ability::EffectScope::Single,
                    state: crate::types::ability::TapStateChange::Untap,
                },
                Vec::new(),
                monolith,
                PlayerId(0),
            )),
        },
    });
    state
}

/// CR 701.26b + CR 605.3a: an own activated ability that would waste an untap
/// on its untapped mana source is `Held`, so a
/// rechecking session pauses an unverified representative's live window. No
/// skipped window is authorized over it, as over any activated ability, which
/// resolves alone.
#[test]
fn recheck_session_pauses_an_own_top_held_for_a_wasted_untap() {
    // The look-ahead: with an own inert entry above the untap, the boundary
    // stops before the activation either way. It resolves alone, so its window
    // is read when it comes, not ahead of time.
    for monolith_tapped in [false, true] {
        let mut state = own_basalt_untap(monolith_tapped);
        push_simple_stack_entry(&mut state, 30_602, PlayerId(0));
        install_recheck_session(&mut state, &[PlayerId(1)]);
        assert_eq!(
            stack_resolution_session_authorized_limit(&state),
            Some(1),
            "Monolith tapped: {monolith_tapped}"
        );
    }

    let mut held = own_basalt_untap(false);
    install_recheck_session(&mut held, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut held,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::PauseRetained
    ));

    // Control: with Monolith tapped the untap is not wasted, so the own-object
    // standing pass authorizes the window again.
    let mut granted = own_basalt_untap(true);
    install_recheck_session(&mut granted, &[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut granted,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 1 }
    ));
}

/// Pushes P0's activated ability `id`, Basalt Monolith's "{3}: Untap this
/// artifact" shape: a fresh source untapping itself.
fn push_own_self_untap_activation(state: &mut GameState, id: u64) {
    let source_id = ObjectId(id);
    state.stack.push_back(StackEntry {
        id: source_id,
        source_id,
        controller: PlayerId(0),
        kind: StackEntryKind::ActivatedAbility {
            source_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    scope: crate::types::ability::EffectScope::Single,
                    state: crate::types::ability::TapStateChange::Untap,
                },
                Vec::new(),
                source_id,
                PlayerId(0),
            )),
        },
    });
}

/// A spell or an activated ability never joins a resolver batch, so the
/// look-ahead neither reads a window over one nor runs past it: a stack of
/// queued activations is one window per entry under either session policy, and
/// a run of inert entries above one stops before it.
#[test]
fn authorized_limit_does_not_look_past_an_activated_ability() {
    for policy in [
        StackResolutionPolicy::Committed,
        StackResolutionPolicy::RecheckNoMeaningfulPriorityAction,
    ] {
        let mut activations = priority_state();
        for id in 30_701..=30_703 {
            push_own_self_untap_activation(&mut activations, id);
        }
        install_stack_resolution_session(
            &mut activations,
            BTreeSet::from([PlayerId(0), PlayerId(1)]),
            StackResolutionBudget::Unlimited,
            policy,
            BTreeMap::new(),
        );
        assert_eq!(
            stack_resolution_session_authorized_limit(&activations),
            Some(1),
            "{policy:?}: queued activations"
        );

        let mut inert_above = priority_state();
        push_own_self_untap_activation(&mut inert_above, 30_711);
        for id in 30_712..=30_713 {
            push_simple_stack_entry(&mut inert_above, id, PlayerId(0));
        }
        install_stack_resolution_session(
            &mut inert_above,
            BTreeSet::from([PlayerId(0), PlayerId(1)]),
            StackResolutionBudget::Unlimited,
            policy,
            BTreeMap::new(),
        );
        inert_above
            .stack_resolution_session
            .as_mut()
            .expect("the session was just installed")
            .verified_pass_owners
            .extend([PlayerId(0), PlayerId(1)]);
        assert_eq!(
            stack_resolution_session_authorized_limit(&inert_above),
            Some(2),
            "{policy:?}: the inert run above the activation"
        );
    }
}

/// CR 117.3d: Resolve All is consent to resolve the stack, so a `Committed`
/// session passes through the window the rechecking session pauses at.
#[test]
fn committed_session_passes_through_an_own_top_held_for_a_wasted_untap() {
    let mut state = own_basalt_untap(false);
    install_stack_resolution_session(
        &mut state,
        BTreeSet::from([PlayerId(0), PlayerId(1)]),
        StackResolutionBudget::Unlimited,
        StackResolutionPolicy::Committed,
        BTreeMap::new(),
    );
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut state,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { limit: 1 }
    ));
}

/// CR 117.1d + CR 605.3a: a turn-boundary session breaks on an own top that is
/// `Held` for a wasted untap, and keeps passing own tops otherwise.
#[test]
fn until_end_of_turn_breaks_on_an_own_top_held_for_a_wasted_untap() {
    for (monolith_tapped, expect_break) in [(false, true), (true, false)] {
        let mut state = own_basalt_untap(monolith_tapped);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        let decision = priority_auto_pass_decision(&state, PlayerId(0));
        if expect_break {
            assert!(is_break(&decision), "untapped Monolith: the window is held");
        } else {
            assert!(is_pass(&decision), "tapped Monolith: own top passes");
        }
    }
}

#[test]
fn until_stack_empty_non_requester_own_stack_shortcut_does_not_hide_action() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 21_000, PlayerId(1));
    add_non_mana_activated_artifact(&mut state, PlayerId(1));
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    state.priority_player = PlayerId(1);
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
}

#[test]
fn until_stack_empty_stops_on_interactive_waiting_for() {
    let mut state = priority_state();
    let spell_id = create_object(
        &mut state,
        CardId(901),
        PlayerId(0),
        "Scry Spell".to_string(),
        Zone::Stack,
    );
    create_object(
        &mut state,
        CardId(902),
        PlayerId(0),
        "Library Card".to_string(),
        Zone::Library,
    );
    let ability = ResolvedAbility::new(
        Effect::Scry {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        Vec::new(),
        spell_id,
        PlayerId(0),
    );
    push_spell(&mut state, spell_id, PlayerId(0), ability);

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::ScryChoice {
            player: PlayerId(0),
            ..
        }
    ));
    assert!(state.stack_resolution_session.is_none());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "the prompt tears down the temporary representative overlay"
    );
}

/// CR 732.2: the halt helper pauses a runaway cascade to a settled Priority
/// for the active player, emits exactly one `ResolutionHalted` carrying the
/// deduped+sorted stack-source ids, and resets consecutive-pass tracking.
#[test]
fn emit_resolution_halt_settles_priority_and_emits_event() {
    let mut state = priority_state();
    state.active_player = PlayerId(0);
    state.priority_passes.insert(PlayerId(1));
    // Two entries share source 7 (must dedup to one), one distinct source 3.
    for (entry_id, source) in [(1u64, 7u64), (2, 7), (3, 3)] {
        state.stack.push_back(StackEntry {
            id: ObjectId(entry_id),
            source_id: ObjectId(source),
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::Crew {
                    vehicle_id: ObjectId(entry_id),
                    paid_creature_ids: Vec::new(),
                },
            },
        });
    }

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    emit_resolution_halt(&mut state, &mut result);

    // Settled to the active player's priority, pass-tracking reset.
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(state.priority_player, PlayerId(0));
    assert!(state.priority_passes.is_empty());

    // Exactly one halt event, involved ids deduped (7 once) and sorted.
    let involved: Vec<Vec<ObjectId>> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ResolutionHalted { involved } => Some(involved.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(involved.len(), 1);
    assert_eq!(involved[0], vec![ObjectId(3), ObjectId(7)]);
}

/// CR 732.2 regression: a large but TERMINATING stack must resolve fully
/// without tripping the runaway backstop — the growth ceilings are sized
/// far above honest wide play (a 264-deep stack is nowhere near them).
#[test]
fn large_terminating_stack_does_not_halt() {
    let mut state = priority_state();
    for idx in 0..264 {
        push_simple_stack_entry(&mut state, 30_000 + idx, PlayerId(0));
    }

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert!(state.stack.is_empty());
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::ResolutionHalted { .. })),
        "a terminating stack must not trip the runaway-resolution backstop"
    );
}

#[test]
fn until_stack_empty_stops_on_stack_growth() {
    let mut state = priority_state();
    let copied_id = create_object(
        &mut state,
        CardId(903),
        PlayerId(0),
        "Copied Spell".to_string(),
        Zone::Stack,
    );
    push_spell(
        &mut state,
        copied_id,
        PlayerId(0),
        draw_ability(copied_id, PlayerId(0)),
    );
    let copy_id = create_object(
        &mut state,
        CardId(904),
        PlayerId(0),
        "Copy Spell".to_string(),
        Zone::Stack,
    );
    let copy_ability = ResolvedAbility::new(
        Effect::CopySpell {
            target: TargetFilter::Any,
            retarget: CopyRetargetPermission::KeepOriginalTargets,
            copier: None,
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        },
        Vec::new(),
        copy_id,
        PlayerId(0),
    );
    push_spell(&mut state, copy_id, PlayerId(0), copy_ability);

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert_eq!(state.stack.len(), 2);
    assert!(!state.auto_pass.contains_key(&PlayerId(0)));
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn until_stack_empty_does_not_advance_phase_after_stack_empties() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 30_000, PlayerId(0));

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .unwrap();

    assert!(state.stack.is_empty());
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

/// U-gate (CR 732.5): the loop-shortcut gate must probe EVERY living player,
/// not just the current priority holder. Here the NON-priority player P1 holds a
/// meaningful (non-mana activated) ability while the current holder P0 has none.
///
/// - `no_living_player_has_meaningful_priority_action` returns `false` (P1's
///   action blocks the shortcut) — correct.
/// - `priority_player_has_meaningful_action` (current holder P0 only) returns
///   `false`, so a gate built on its negation (`!current_only`) would wrongly be
///   `true` and clear the loop. That contrast proves the all-players
///   generalization is load-bearing (the session-masked victim need not hold
///   priority at the modulo-match iteration).
#[test]
fn loop_gate_probes_all_living_players_not_just_current_holder() {
    let mut state = priority_state();
    // P1 (NOT the current priority holder) has a meaningful action.
    add_non_mana_activated_artifact(&mut state, PlayerId(1));

    assert!(
        !no_living_player_has_meaningful_priority_action(&state),
        "P1 has a loop-ending action, so the all-players gate must refuse to clear"
    );
    assert!(
        !priority_player_has_meaningful_action(&state),
        "the current-holder-only check sees nothing for P0 — its negation would \
             wrongly clear, proving the all-players probe is load-bearing"
    );
}

/// CR 508.1a: "The active player chooses which creatures that they control, IF
/// ANY, will attack." When the candidate set is empty there is no choice to
/// make — the empty declaration is the only legal one — so the engine must
/// submit it rather than park on the prompt.
///
/// Regression: this arm previously auto-submitted ONLY when the player was in
/// `AutoPassMode::UntilTurnBoundary`. A player with no auto-pass configured and
/// no creatures therefore sat on a Declare Attackers prompt whose entire legal
/// action set was a single no-op `DeclareAttackers { attacks: [], bands: [] }`,
/// which had to be clicked through every combat. The `DeclareBlockers` arm has
/// always carried the equivalent "nothing to choose" escape; this pins the
/// attacker side to the same rule.
#[test]
fn empty_attacker_set_auto_submits_without_any_auto_pass_mode() {
    let waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: Vec::new(),
        valid_attack_targets: Vec::new(),
        valid_attack_targets_by_attacker: Some(Default::default()),
        attacker_constraints: Default::default(),
    };
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::DeclareAttackers;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    // Production sets combat before advancing into the declare step.
    state.combat = Some(crate::game::combat::CombatState::default());
    state.waiting_for = waiting_for.clone();

    // The stalling configuration: no auto-pass mode for the declaring player.
    assert!(
        state.auto_pass.is_empty(),
        "fixture must exercise the no-auto-pass case that stalled"
    );

    let mut result = ActionResult::applied(Vec::new(), waiting_for);
    let advanced = run_auto_pass_loop(&mut state, &mut result)
        .expect("the fixture's auto-pass drive is representable");

    assert!(
        advanced,
        "CR 508.1a: a forced empty attack declaration must not park the game"
    );
    assert!(
        !matches!(result.waiting_for, WaitingFor::DeclareAttackers { .. }),
        "CR 508.1a: the forced empty declaration must be submitted, not re-offered; got {:?}",
        result.waiting_for
    );
}

/// A legacy `UntilStackEmpty` ends when the stack is empty, and a Resolve-All session
/// that ends on that same pass restores its baseline before that end rule runs, so the
/// completed preference is finished rather than restored.
#[test]
fn a_session_ending_pass_finishes_a_completed_baseline_until_stack_empty() {
    let mut state = priority_state();
    push_simple_stack_entry(&mut state, 19_960, PlayerId(0));
    state.auto_pass.insert(
        PlayerId(1),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    );

    assert!(result.is_ok(), "reach guard: {result:?}");
    assert!(state.stack.is_empty(), "reach guard: the entry resolved");
    assert!(
        state.stack_resolution_session.is_none(),
        "reach guard: the session ended on this pass"
    );
    assert!(
        state.auto_pass.is_empty(),
        "the completed baseline preference must not survive the session's end: {:?}",
        state.auto_pass
    );
}

/// VM-F1 (F3/D2.4 + phase-2 addendum): a finished non-representative
/// UntilStackEmpty key is scrubbed from the live map AND the session
/// baseline, so teardown cannot resurrect it. Lives in the submodule
/// because only a synthetic entry grows the stack past the key's initial
/// length (Bolt/Counter-only boards cannot). CR 805.5b: overlay entries are
/// exactly the session representatives' keys.
#[test]
fn finished_teammate_until_stack_empty_scrubbed_live_and_baseline() {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    push_simple_stack_entry(&mut state, 41_001, PlayerId(2));
    // Opposing meaningful actions: the runner pauses at P2 with the session
    // live instead of draining the cohort.
    add_non_mana_activated_artifact(&mut state, PlayerId(2));
    add_non_mana_activated_artifact(&mut state, PlayerId(3));

    // Reach setup: session {P0}; live {P0 overlay, P1 USE0}; baseline
    // {P0 EOC, P1 USE0}; one synthetic entry. P1's key is finished — the
    // stack grew past its initial length of 0.
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.auto_pass.insert(
        PlayerId(1),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 0,
            policy: StackResolutionPolicy::Committed,
        },
    );
    let baseline: BTreeMap<PlayerId, AutoPassMode> = state
        .auto_pass
        .iter()
        .map(|(&player, &mode)| (player, mode))
        .collect();
    install_stack_resolution_session(
        &mut state,
        BTreeSet::from([PlayerId(0)]),
        StackResolutionBudget::Unlimited,
        StackResolutionPolicy::Committed,
        baseline,
    );
    assert_eq!(state.stack.len(), 1, "reach: one synthetic entry");
    let session = state
        .stack_resolution_session
        .as_ref()
        .expect("reach: session installed");
    assert_eq!(session.representatives, BTreeSet::from([PlayerId(0)]));
    assert!(
        matches!(
            state.auto_pass.get(&PlayerId(1)),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 0,
                ..
            })
        ),
        "reach: P1's finished key live"
    );
    assert!(
        session
            .auto_pass_overlay
            .baseline
            .contains_key(&PlayerId(1)),
        "reach: P1's key in the baseline"
    );

    // Beat: P1's explicit pass. The boundary runner takes P0's cohort beat,
    // runs the finish sweep, then pauses at P2's meaningful action with the
    // session live.
    apply(&mut state, PlayerId(1), GameAction::PassPriority)
        .expect("teammate pass must be accepted");

    // Mid: session live, P1 scrubbed from both representations.
    assert!(
        state.stack_resolution_session.is_some(),
        "the session survives the teammate pass"
    );
    assert!(
        !state.auto_pass.contains_key(&PlayerId(1)),
        "mid: the finished P1 key is scrubbed from the live map"
    );
    assert!(
        !state
            .stack_resolution_session
            .as_ref()
            .expect("the session was just asserted live")
            .auto_pass_overlay
            .baseline
            .contains_key(&PlayerId(1)),
        "mid: the finished P1 key is scrubbed from the baseline"
    );

    // Teardown exact: restoring the session must not resurrect P1.
    assert!(
        take_and_restore_stack_resolution_session(&mut state),
        "reach: teardown ran"
    );
    assert!(state.stack_resolution_session.is_none());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(1)),
        "teardown must not restore P1's finished preference"
    );
    assert_eq!(
        state.auto_pass.get(&PlayerId(0)),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "reach: teardown restored P0's baseline preference"
    );
}

/// VM-T1 (F3/D2.1+D2.7): a non-representative's MyNextTurnStart clears when
/// the TEAM's next turn begins, surviving the opposing team's intervening
/// turn. CR 805.4 + CR 805.4a: a shared team takes one turn.
#[test]
fn teammate_my_next_turn_start_clears_at_team_next_turn() {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    // Libraries: every seat draws on its team's turns, and a deck-out loss
    // would confound the sweep assertions.
    for (seat, base) in [
        (PlayerId(0), 60_000u64),
        (PlayerId(1), 60_010),
        (PlayerId(2), 60_020),
        (PlayerId(3), 60_030),
    ] {
        for n in 0..2 {
            create_object(
                &mut state,
                CardId(base + n),
                seat,
                format!("T1 Library Filler {n}"),
                Zone::Library,
            );
        }
        let library_len = state
            .players
            .iter()
            .find(|player| player.id == seat)
            .expect("seat exists")
            .library
            .len();
        assert_eq!(library_len, 2, "reach: {seat:?} library staged");
    }
    state.auto_pass.insert(
        PlayerId(1),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    // Reach: own-key pre.
    assert!(state.auto_pass.contains_key(&PlayerId(1)));

    let mut events = Vec::new();
    crate::game::turns::start_next_turn(&mut state, &mut events);
    assert_eq!(state.active_player, PlayerId(2));
    assert!(
        state.game_end.is_none() && state.players.iter().all(|p| !p.is_eliminated),
        "reach: no elimination confound on the opposing team's turn"
    );
    // P2-mid retained: the opposing team's turn is not P1's team's turn.
    assert!(
        state.auto_pass.contains_key(&PlayerId(1)),
        "MyNextTurnStart must survive the opposing team's turn start"
    );
    // EOC-gone sibling: the boundary axis gates the retain.
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "EndOfCurrentTurn must clear at the next turn start"
    );

    crate::game::turns::start_next_turn(&mut state, &mut events);
    assert_eq!(state.active_player, PlayerId(0));
    assert!(
        state.game_end.is_none() && state.players.iter().all(|p| !p.is_eliminated),
        "reach: no elimination confound on the own team's turn"
    );
    assert!(
        !state.auto_pass.contains_key(&PlayerId(1)),
        "MyNextTurnStart must clear at the owner's team next turn"
    );
}

/// CR 805.4a + CR 810.2: on a shared Two-Headed Giant team turn a teammate's
/// `OwnTurn` phase stop fires (the teammate acts on the active team turn)
/// while an opponent's does not (the opponent's team is nonactive).
#[test]
fn phase_stop_hit_team_turn_membership_in_two_headed_giant() {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 1;
    state.phase = Phase::Upkeep;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.phase_stops.insert(
        PlayerId(1),
        vec![stop(Phase::Upkeep, PhaseStopScope::OwnTurn)],
    );
    state.phase_stops.insert(
        PlayerId(2),
        vec![stop(Phase::Upkeep, PhaseStopScope::OwnTurn)],
    );
    // Teammate P1 acts on P0's team turn: the stop fires. A seat comparison
    // misses this — the discriminating assert.
    assert!(
        state.phase_stop_hit(PlayerId(1)),
        "teammate's OwnTurn stop must fire on the team turn"
    );
    // Opponent P2 sits on the nonactive team: no hit. This row passes both
    // pre- and post-fix; it pairs the teammate-fires positive above.
    assert!(
        !state.phase_stop_hit(PlayerId(2)),
        "opponent's OwnTurn stop must not fire on the opposing team turn"
    );
}

/// CR 723.5 + CR 805.4a: stop scope follows the preference owner's team
/// turn when turn control redirects decisions to a teammate of the active
/// player. This pins the derivation; the production-path 2HG x turn-control
/// playthrough is explicitly out of scope (no such fixture exists).
#[test]
fn phase_stop_hit_team_turn_owner_under_turn_control() {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 1;
    state.phase = Phase::Upkeep;
    state.active_player = PlayerId(0);
    state.turn_decision_controller = Some(PlayerId(1));
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.phase_stops.insert(
        PlayerId(1),
        vec![stop(Phase::Upkeep, PhaseStopScope::OwnTurn)],
    );
    // Reach-guard: the latch redirects P0's decisions to teammate P1.
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(0)),
        PlayerId(1)
    );
    // P1 (controller, on the active team) owns an OwnTurn stop: it fires on
    // the controller's team turn. A seat comparison misses this.
    assert!(
        state.phase_stop_hit(PlayerId(1)),
        "controller-teammate's OwnTurn stop must fire on the team turn"
    );
}

fn auto_pass_state() -> GameState {
    let mut state = priority_state();
    state
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::AutoPass);
    state
}

/// CR 117.3d + CR 405.1 + CR 102.3: only a *new* object an opponent puts on the
/// stack interrupts an AutoPass actor — their own object, an object that was
/// already there, and a non-AutoPass actor's preference never do.
#[test]
fn only_a_new_opposing_stack_put_latches_an_auto_pass_actor() {
    let mut events = Vec::new();

    let mut state = auto_pass_state();
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(0)), &mut events);
    assert!(
        state.priority_passing_interrupted.is_empty(),
        "an own object never interrupts"
    );

    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(1)), &mut events);
    assert!(state.priority_passing_interrupted.contains(&PlayerId(0)));
    assert_eq!(
        crate::game::derived_views::derive_views(&state, Some(PlayerId(0))).pass_destination,
        Some(crate::game::derived_views::PassDestination::Resolve)
    );
    assert!(
        !state.priority_passing_interrupted.contains(&PlayerId(1)),
        "the opponent's own object does not interrupt the opponent"
    );

    // An opposing object already on the stack before the mode was selected is
    // not new activity: it is neither inferred from depth nor from its id.
    let mut existing = priority_state();
    push_simple_stack_entry(&mut existing, 40_001, PlayerId(1));
    apply(
        &mut existing,
        PlayerId(0),
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::AutoPass,
        },
    )
    .unwrap();
    assert_eq!(
        existing.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::AutoPass
    );
    assert!(existing.priority_passing_interrupted.is_empty());

    // Every other mode ignores the put.
    let mut standard = priority_state();
    standard
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
    crate::game::stack::push_to_stack(&mut standard, stack_entry(PlayerId(1)), &mut events);
    assert!(standard.priority_passing_interrupted.is_empty());
}

/// CR 707.10: a copy put onto the stack by an opponent interrupts like any put.
#[test]
fn an_opposing_copy_latches_an_auto_pass_actor() {
    let mut state = auto_pass_state();
    let mut events = Vec::new();
    crate::game::stack::push_copy_to_stack(&mut state, stack_entry(PlayerId(1)), None, &mut events);
    assert!(state.priority_passing_interrupted.contains(&PlayerId(0)));
}

/// CR 117.3d: the standing AutoPass answer passes ordinary windows, holds an
/// interrupted one, and never outranks Full Control.
#[test]
fn standing_auto_pass_decision_follows_the_interruption_latch() {
    let state = auto_pass_state();
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(0))));

    // No standing mode: the no-session `Exit` answer is unchanged.
    let standard = priority_state();
    assert!(matches!(
        priority_auto_pass_decision(&standard, PlayerId(0)),
        AutoPassDecision::Exit
    ));

    // An opposing object already on the stack, not latched, is passed.
    let mut existing = auto_pass_state();
    push_simple_stack_entry(&mut existing, 40_011, PlayerId(1));
    assert!(is_pass(&priority_auto_pass_decision(
        &existing,
        PlayerId(0)
    )));

    // Latched: the window is the player's, and the mode is still AutoPass.
    let mut interrupted = existing.clone();
    interrupted.priority_passing_interrupted.insert(PlayerId(0));
    assert!(is_break(&priority_auto_pass_decision(
        &interrupted,
        PlayerId(0)
    )));
    assert_eq!(
        interrupted.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::AutoPass
    );

    // Activity is acknowledged by the player, not by observing a stack depth.
    interrupted.stack.clear();
    assert!(is_break(&priority_auto_pass_decision(
        &interrupted,
        PlayerId(0)
    )));

    // Selecting AutoPass supersedes the normal priority-stop ladder.
    let mut stopped = auto_pass_state();
    stopped.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::PreCombatMain, PhaseStopScope::AllTurns)],
    );
    assert!(is_pass(&priority_auto_pass_decision(&stopped, PlayerId(0))));
    assert!(crate::ai_support::auto_pass_recommended(
        &stopped,
        &[GameAction::PassPriority]
    ));

    // CR 117.1: Full Control is a different mode, so it replaces AutoPass.
    let mut full_control = auto_pass_state();
    full_control
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::FullControl);
    assert!(is_break(&priority_auto_pass_decision(
        &full_control,
        PlayerId(0)
    )));
}

/// CR 117.3d: the actor's own action ends the interruption before it resolves
/// and keeps the mode; a preference re-send keeps the window interrupted; a
/// different mode ends it.
#[test]
fn actor_action_clears_the_latch_but_preference_resync_does_not() {
    let mut state = auto_pass_state();
    push_simple_stack_entry(&mut state, 40_021, PlayerId(1));
    state.priority_passing_interrupted.insert(PlayerId(0));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::AutoPass,
        },
    )
    .unwrap();
    assert!(
        state.priority_passing_interrupted(PlayerId(0)),
        "an unchanged preference re-send must not re-arm the window"
    );

    // Another seat's action leaves the actor's window interrupted.
    let mut other = state.clone();
    other.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    other.priority_player = PlayerId(1);
    apply(&mut other, PlayerId(1), GameAction::PassPriority).unwrap();
    assert!(other.priority_passing_interrupted.contains(&PlayerId(0)));

    let mut changed = state.clone();
    apply(
        &mut changed,
        PlayerId(0),
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
        },
    )
    .unwrap();
    assert!(changed.priority_passing_interrupted.is_empty());

    apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
    assert!(
        !state.priority_passing_interrupted.contains(&PlayerId(0)),
        "the actor's own pass answers the interruption"
    );
    assert_eq!(
        state.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::AutoPass,
        "the persisted mode survives the interruption"
    );
}

fn two_headed_giant_priority_state() -> GameState {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state
}

/// CR 805.5b + CR 117.3d: on a shared team turn each member answers with its
/// own preference only. A teammate's AutoPass never passes a seat without one,
/// a teammate's object never interrupts, and an opposing team's object interrupts
/// only the AutoPass member.
#[test]
fn shared_team_auto_pass_is_per_seat_and_never_cross_consent() {
    let mut state = two_headed_giant_priority_state();
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::AutoPass);

    assert!(matches!(
        priority_auto_pass_decision(&state, PlayerId(0)),
        AutoPassDecision::Exit
    ));
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(1))));
    // The holder has no preference, so only the teammate's own seat is driven.
    assert!(matches!(
        select_auto_pass_drive(&mut state, PlayerId(0)),
        AutoPassDrive::Drive {
            seat: PlayerId(1),
            limit: None
        }
    ));

    let mut events = Vec::new();
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(0)), &mut events);
    assert!(
        state.priority_passing_interrupted.is_empty(),
        "a teammate's object never interrupts"
    );
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(2)), &mut events);
    assert!(state.priority_passing_interrupted.contains(&PlayerId(1)));
    assert!(
        !state.priority_passing_interrupted.contains(&PlayerId(0)),
        "a seat with no AutoPass is never latched"
    );
    // Latched: the teammate is not driven, and the holder's silence is not consent.
    assert!(matches!(
        select_auto_pass_drive(&mut state, PlayerId(0)),
        AutoPassDrive::Stop
    ));
}

/// CR 508.1a + CR 117.3d: AutoPass never chooses attackers for the player. It
/// passes through the main phase, then parks at Declare Attackers while a legal
/// attacker exists, and the stored mode survives.
#[test]
fn auto_pass_parks_at_declare_attackers_when_an_attack_is_legal() {
    let mut state = auto_pass_state();
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::AutoPass);
    let creature = add_untapped_creature(&mut state, PlayerId(0), 40_041);

    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    run_auto_pass_loop(&mut state, &mut result).expect("the drive does not fail");

    let WaitingFor::DeclareAttackers {
        player,
        valid_attacker_ids,
        ..
    } = &result.waiting_for
    else {
        panic!("expected Declare Attackers, got {:?}", result.waiting_for);
    };
    assert_eq!(*player, PlayerId(0));
    assert!(valid_attacker_ids.contains(&creature));
    assert_eq!(
        state.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::AutoPass
    );
}

#[test]
fn auto_pass_parks_at_an_optional_block() {
    let mut state = blockers_declaration_state(false);
    state.waiting_for =
        crate::game::combat::build_declare_blockers_waiting_for(&state, PlayerId(0));
    state
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::AutoPass);
    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());
    assert!(!run_auto_pass_loop(&mut state, &mut result).unwrap());
    assert!(matches!(result.waiting_for,
        WaitingFor::DeclareBlockers { player: PlayerId(0), valid_blocker_ids, .. }
            if !valid_blocker_ids.is_empty()));
}

/// CR 117.3d + CR 732.2b: a session another player consented to never passes
/// an AutoPass window that opposing activity interrupted, and keeps the
/// session for the holder's explicit answer. Previously consenting to the
/// session does not acknowledge a later opposing object.
#[test]
fn interrupted_auto_pass_is_not_passed_by_another_players_session() {
    let session_over_opponent_entry = |representatives: &[PlayerId]| {
        let mut state = auto_pass_state();
        push_simple_stack_entry(&mut state, 40_051, PlayerId(1));
        install_stack_resolution_session(
            &mut state,
            representatives.iter().copied().collect(),
            StackResolutionBudget::Unlimited,
            StackResolutionPolicy::Committed,
            BTreeMap::new(),
        );
        state
    };

    let mut uninterrupted = session_over_opponent_entry(&[PlayerId(1)]);
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut uninterrupted,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Resolve { .. }
    ));

    let mut interrupted = session_over_opponent_entry(&[PlayerId(1)]);
    interrupted.priority_passing_interrupted.insert(PlayerId(0));
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut interrupted,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Pause
    ));
    assert!(interrupted.stack_resolution_session.is_some());
    // The driven runner stops at the window instead of resolving it.
    assert!(matches!(
        select_auto_pass_drive(&mut interrupted, PlayerId(0)),
        AutoPassDrive::Stop
    ));

    // A new opposing object interrupts even a previously consenting seat.
    let mut self_consented = session_over_opponent_entry(&[PlayerId(0), PlayerId(1)]);
    self_consented
        .priority_passing_interrupted
        .insert(PlayerId(0));
    assert!(matches!(
        stack_resolution_session_priority_decision(
            &mut self_consented,
            PlayerId(0),
            StackResolutionSessionPassKind::Automatic,
        ),
        StackResolutionSessionPriorityDecision::Pause
    ));
}

/// CR 117.3d: the engine's recommendation never passes through an interrupted
/// window, and recommends the ordinary pass once it has been answered.
#[test]
fn auto_pass_recommendation_withholds_an_interrupted_window() {
    let mut state = auto_pass_state();
    push_simple_stack_entry(&mut state, 40_031, PlayerId(1));
    let actions = [GameAction::PassPriority];
    assert!(crate::ai_support::auto_pass_recommended(&state, &actions));

    state.priority_passing_interrupted.insert(PlayerId(0));
    assert!(!crate::ai_support::auto_pass_recommended(&state, &actions));
}

/// CR 117.3d + CR 405.1 + CR 707.10: replaying a recorded stack push installs the
/// latch its writer journaled. It never recomputes the set from the preferences
/// held at replay time, and a journal written before the field existed loads with
/// no latch.
#[test]
fn replaying_a_stack_push_installs_its_journaled_latch_not_a_recomputed_one() {
    use crate::game::stack::apply_resolved_stack_push;
    use crate::types::resolved_commands::{ResolvedRulesCommand, ResolvedStackPushCommand};

    let before = auto_pass_state();
    let mut live = before.clone();
    let mut events = Vec::new();
    crate::game::stack::push_to_stack(&mut live, stack_entry(PlayerId(1)), &mut events);
    let command = live
        .resolved_rules_journal
        .entries()
        .iter()
        .rev()
        .find_map(|entry| match entry.command.clone() {
            Some(ResolvedRulesCommand::StackPush(command)) => Some(*command),
            _ => None,
        })
        .expect("the push is journaled");
    // Reach guard: the live push really latched the AutoPass seat.
    assert_eq!(command.interrupted_actors, vec![PlayerId(0)]);
    assert!(live.priority_passing_interrupted.contains(&PlayerId(0)));

    // The preference changed since: a recomputing replay would drop the latch.
    let mut replay = before.clone();
    replay
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::Standard);
    apply_resolved_stack_push(&mut replay, &command).expect("replays against its predecessor");
    assert!(replay.priority_passing_interrupted.contains(&PlayerId(0)));

    // A command that journaled no latch invents none, whatever the preferences.
    let mut quiet = command.clone();
    quiet.interrupted_actors.clear();
    let mut replay = before.clone();
    apply_resolved_stack_push(&mut replay, &quiet).expect("replays against its predecessor");
    assert!(replay.priority_passing_interrupted.is_empty());

    // Old journals have no such field; new ones round-trip it.
    let mut json = serde_json::to_value(&command).unwrap();
    assert!(json.get("interrupted_actors").is_some());
    let round_trip: ResolvedStackPushCommand = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(round_trip, command);
    json.as_object_mut().unwrap().remove("interrupted_actors");
    let old: ResolvedStackPushCommand = serde_json::from_value(json).unwrap();
    assert!(old.interrupted_actors.is_empty());
}

/// CR 117.4 + CR 723.5: the pass destination goes only to an actor that has an
/// unpassed seat to answer for, and never to another seat, a spectator, a seat
/// that already passed, or a prompt that is not priority.
#[test]
fn pass_destination_goes_only_to_an_actor_with_an_unpassed_seat() {
    use crate::game::derived_views::derive_views;

    let destination =
        |state: &GameState, viewer: Option<PlayerId>| derive_views(state, viewer).pass_destination;
    let mut state = priority_state();
    // Reach guard: the holder is told where passing leads.
    assert!(destination(&state, Some(PlayerId(0))).is_some());
    assert_eq!(destination(&state, Some(PlayerId(1))), None);
    assert_eq!(destination(&state, None), None);

    // The holder already passed: nothing is left for it to answer.
    let mut passed = state.clone();
    passed.priority_passes.insert(PlayerId(0));
    assert_eq!(destination(&passed, Some(PlayerId(0))), None);

    let mut prompt = state.clone();
    prompt.waiting_for = WaitingFor::GameOver { winner: None };
    assert_eq!(destination(&prompt, Some(PlayerId(0))), None);

    // Mindslaver: P0 controls P1 during P1's turn. The controller answers for
    // the controlled seat, so only the controller is told; the controlled seat
    // submits nothing.
    state.active_player = PlayerId(1);
    state.turn_decision_controller = Some(PlayerId(0));
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(0)
    );
    assert!(destination(&state, Some(PlayerId(0))).is_some());
    assert_eq!(destination(&state, Some(PlayerId(1))), None);
    assert_eq!(destination(&state, None), None);
}

/// CR 723.5: while Mindslaver controls a seat, the controller's stops and the
/// controller's mode decide that seat's windows. The controlled seat's own
/// preferences are not consulted.
#[test]
fn turn_control_reads_the_controllers_stops_and_mode_not_the_controlled_seats() {
    let mut state = priority_state();
    state.phase = Phase::Upkeep;
    state.active_player = PlayerId(1);
    state.turn_decision_controller = Some(PlayerId(0));
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    // Reach guard: P0 answers for P1.
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(0)
    );

    // Stops: only the controlled seat holds one, and it does not fire.
    state.phase_stops.insert(
        PlayerId(1),
        vec![stop(Phase::Upkeep, PhaseStopScope::AllTurns)],
    );
    assert!(!state.phase_stop_hit(PlayerId(1)));
    // The controller's stop fires for the controlled seat's window.
    state.phase_stops.clear();
    state.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::Upkeep, PhaseStopScope::AllTurns)],
    );
    assert!(state.phase_stop_hit(PlayerId(1)));

    // Mode: the controlled seat's own AutoPass is not the window's mode.
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::AutoPass);
    assert!(!priority::holds_auto_pass(&state, PlayerId(1)));
    state.priority_passing_modes.remove(&PlayerId(1));
    state
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::AutoPass);
    assert!(priority::holds_auto_pass(&state, PlayerId(1)));
    // The controlled seat's own Full Control does not hold the controller's window.
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::FullControl);
    assert!(!priority::holds_full_control(&state, PlayerId(1)));
}

/// CR 805.5b + CR 117.3d: in Two-Headed Giant a member's window is answered by
/// that member's mode alone, and a member who already passed has no destination
/// while the other member still does.
#[test]
fn shared_team_recommendation_and_destination_follow_each_member_alone() {
    use crate::game::derived_views::derive_views;

    let mut state = two_headed_giant_priority_state();
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::AutoPass);
    // Reach guard: both members are pending first.
    assert!(derive_views(&state, Some(PlayerId(0)))
        .pass_destination
        .is_some());
    assert!(derive_views(&state, Some(PlayerId(1)))
        .pass_destination
        .is_some());
    assert!(!priority::holds_auto_pass(&state, PlayerId(0)));
    assert!(priority::holds_auto_pass(&state, PlayerId(1)));
    assert_eq!(automatic_pass_authorization(&state, PlayerId(0)), None);
    assert_eq!(
        automatic_pass_authorization(&state, PlayerId(1)),
        Some(true)
    );

    state.priority_passes.insert(PlayerId(0));
    assert_eq!(
        derive_views(&state, Some(PlayerId(0))).pass_destination,
        None
    );
    assert!(derive_views(&state, Some(PlayerId(1)))
        .pass_destination
        .is_some());
}

/// CR 805.5b + CR 117.3d: a stack-resolution session records the team's
/// representative, and its consent never passes a teammate who has none of its
/// own. With the representative already passed and an opposing spell on the
/// stack, the teammate's window is decided by the teammate's own preference
/// alone, in the read-side authorization exactly as in the runner. The
/// representative keeps the session's authority over its own window.
#[test]
fn a_representatives_session_never_authorizes_a_teammates_window() {
    let mut state = two_headed_giant_priority_state();
    push_simple_stack_entry(&mut state, 40_061, PlayerId(2));
    install_stack_resolution_session(
        &mut state,
        BTreeSet::from([PlayerId(0)]),
        StackResolutionBudget::Unlimited,
        StackResolutionPolicy::Committed,
        BTreeMap::new(),
    );
    // Reach guard: the session consents for the representative's own window.
    assert_eq!(
        automatic_pass_authorization(&state, PlayerId(0)),
        Some(true)
    );

    // The representative has passed; the window rotates to the teammate, who
    // holds no standing pass of its own.
    state.priority_passes.insert(PlayerId(0));
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    assert!(!priority::holds_auto_pass(&state, PlayerId(1)));
    assert!(
        matches!(
            select_auto_pass_drive(&mut state.clone(), PlayerId(1)),
            AutoPassDrive::Stop
        ),
        "the runner does not drive a teammate without its own preference"
    );
    assert_ne!(
        automatic_pass_authorization(&state, PlayerId(1)),
        Some(true),
        "the read side agrees with the runner"
    );
}

/// CR 117.3d + CR 733.1: an Auto-pass seat's interruption is acknowledged by a
/// response that is completed, not by one that is started and reversed. P1's
/// Bolt interrupts P0; P0 starts a Bolt of its own, reaches target selection and
/// cancels. The whole action is reversed, so P0 is still interrupted, holds
/// priority over the first Bolt, and the standing pass does not resolve it.
/// Completing the response acknowledges the interruption.
#[test]
fn cancelling_a_response_cast_keeps_the_auto_pass_interruption() {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
    let red_cost = || ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };

    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..2u8 {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
    let first_bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(red_cost())
        .id();
    let second_bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(red_cost())
        .id();
    for seat in [P0, P1] {
        scenario.with_mana_pool(
            seat,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    idle_turn::opt_in(runner.state_mut(), [0]);
    let holds_priority = |runner: &crate::game::scenario::GameRunner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        )
    };

    // P1 holds the window and casts at P0, which interrupts P0.
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    let _ = runner.cast(first_bolt).target_player(P0).commit();
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0])
    );
    apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(holds_priority(&runner), "{:?}", runner.state().waiting_for);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    // P0 starts a response and cancels it from target selection.
    let card_id = runner.state().objects[&second_bolt].card_id;
    apply(
        runner.state_mut(),
        P0,
        GameAction::CastSpell {
            object_id: second_bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        },
    )
    .expect("P0 starts the response");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the response is unfinished, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, GameAction::CancelCast).expect("P0 cancels");

    assert!(holds_priority(&runner), "{:?}", runner.state().waiting_for);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0]),
        "a reversed cast does not acknowledge the interruption"
    );

    // A completed response does.
    let _ = runner.cast(second_bolt).target_player(P1).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Lightning Bolt"]);
    assert!(
        runner.state().priority_passing_interrupted.is_empty(),
        "a completed response acknowledges the interruption"
    );
}

/// CR 707.10 + CR 117.3d: a copy of a spell is put onto the stack without being
/// cast, and it interrupts an opposing Auto-pass seat like any opposing object.
/// P1 casts Lightning Bolt and then Twincast on it; P0, on standing Auto-pass,
/// answers the cast by passing, and Twincast resolves through its retarget
/// choice. The copy that lands is a new opposing object: P0 is interrupted
/// again and holds priority over it instead of the standing pass resolving it.
#[test]
fn a_real_copy_of_a_spell_interrupts_an_auto_pass_seat_again() {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
    const TWINCAST: &str =
        "Copy target instant or sorcery spell. You may choose new targets for the copy.";

    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..2u8 {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P1, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    idle_turn::opt_in(runner.state_mut(), [0]);
    let latched = |runner: &crate::game::scenario::GameRunner| {
        runner.state().priority_passing_interrupted.contains(&P0)
    };

    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    let _ = runner.cast(bolt).target_player(P0).commit();
    let _ = runner.cast(twincast).target_object(bolt).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Twincast"]);
    assert!(latched(&runner), "reach guard: the casts interrupted P0");

    // P1 passes and P0 holds the window; P0 answers by passing, so Twincast resolves.
    apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 acknowledges the cast");

    // Twincast resolves, through its retarget choice if it asks one, and the copy
    // is on the stack. The pass cleared P0's interruption, so a latch now is new.
    let mut guard = 0;
    while !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) && guard < 4 {
        let chooser = match &runner.state().waiting_for {
            WaitingFor::CopyRetarget { player, .. } => *player,
            other => panic!("expected the copy's retarget choice, got {other:?}"),
        };
        apply(runner.state_mut(), chooser, GameAction::KeepAllCopyTargets)
            .expect("the controller keeps the targets");
        guard += 1;
    }
    assert_eq!(
        runner.stack_names(),
        ["Lightning Bolt", "Lightning Bolt"],
        "Twincast resolved and its copy is on the stack"
    );
    assert!(
        latched(&runner),
        "the copy is a new opposing object and interrupts P0 again"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority over the copy: {:?}",
        runner.state().waiting_for
    );
}

/// CR 117.3d: P1 has cast Lightning Bolt at P0, who is on standing Auto-pass and
/// so is interrupted: P0 holds priority over the Bolt with the interruption
/// latched. P0 also holds a Lightning Bolt and a red mana of its own. `extra`
/// adds further cards before the game is built.
fn p0_interrupted_by_a_bolt(
    extra: impl FnOnce(&mut crate::game::scenario::GameScenario),
) -> (crate::game::scenario::GameRunner, ObjectId) {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
    let red_cost = || ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..2u8 {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
    let first_bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(red_cost())
        .id();
    let second_bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(red_cost())
        .id();
    for seat in [P0, P1] {
        scenario.with_mana_pool(
            seat,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
    }
    extra(&mut scenario);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    idle_turn::opt_in(runner.state_mut(), [0]);
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    let _ = runner.cast(first_bolt).target_player(P0).commit();
    apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach guard: P0 holds priority over the Bolt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0]),
        "reach guard: the Bolt interrupted P0"
    );
    (runner, second_bolt)
}

/// CR 602.2b + CR 733.1 + CR 117.3d: crew is activated like a spell is cast, and
/// backing out of its creature selection reverses the whole action. Cancelling it
/// leaves the Auto-pass seat interrupted and holding priority over the Bolt;
/// completing the crew is a response and acknowledges the interruption.
#[test]
fn cancelling_a_crew_activation_keeps_the_auto_pass_interruption() {
    use crate::database::card_db::CardDatabase;
    use crate::game::scenario::P0;
    use crate::game::scenario_db::GameScenarioDbExt;

    // The printed cards from the pinned integration fixture: Smuggler's Copter
    // ("Crew 1") and Llanowar Elves, so the test reads the real keyword.
    let db = CardDatabase::from_integration_fixture_cached().expect("fixture loads");
    let mut cards = None;
    let (mut runner, _) = p0_interrupted_by_a_bolt(|scenario| {
        cards = Some((
            scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, &db),
            scenario.add_real_card(P0, "Smuggler's Copter", Zone::Battlefield, &db),
        ));
    });
    let (elves, copter) = cards.unwrap();

    apply(
        runner.state_mut(),
        P0,
        GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        },
    )
    .expect("P0 starts crewing");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CrewVehicle { .. }),
        "reach guard: the crew activation is unfinished, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, GameAction::CancelCast).expect("P0 cancels the crew");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0]),
        "a reversed crew activation does not acknowledge the interruption"
    );

    // A completed crew activation does.
    for creature_ids in [vec![], vec![elves]] {
        apply(
            runner.state_mut(),
            P0,
            GameAction::CrewVehicle {
                vehicle_id: copter,
                creature_ids,
            },
        )
        .expect("P0 crews");
    }
    assert_eq!(runner.stack_names().len(), 2, "{:?}", runner.stack_names());
    assert!(
        runner.state().priority_passing_interrupted.is_empty(),
        "a completed crew activation acknowledges the interruption"
    );
}

/// CR 601.2a + CR 601.2i + CR 733.1 + CR 117.3d: a spell is put on the stack at
/// announcement but is not cast until it is paid for, and a cancel reverses the
/// whole action. P1 starts a Bolt and backs out: P0's standing pass was never
/// interrupted, so it stays armed; the same Bolt, completed, interrupts it.
#[test]
fn a_cancelled_spell_announcement_does_not_interrupt_an_opponents_standing_pass() {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..2u8 {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    idle_turn::opt_in(runner.state_mut(), [0]);
    assert!(runner.state().priority_passing_interrupted.is_empty());

    let card_id = runner.state().objects[&bolt].card_id;
    let start = |runner: &mut crate::game::scenario::GameRunner| {
        apply(
            runner.state_mut(),
            P1,
            GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: Vec::new(),
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P1 starts the Bolt");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "reach guard: the cast is unfinished, got {:?}",
            runner.state().waiting_for
        );
    };
    start(&mut runner);
    assert!(
        runner.state().priority_passing_interrupted.is_empty(),
        "an announced, uncast spell does not interrupt"
    );
    apply(runner.state_mut(), P1, GameAction::CancelCast).expect("P1 backs out");
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the cancel reversed the whole action"
    );
    assert!(
        runner.state().priority_passing_interrupted.is_empty(),
        "a reversed cast never interrupted P0's standing pass"
    );
    // The standing pass is still armed: P1 passing on the empty stack is
    // answered by P0 automatically and the turn moves on, instead of P0 being
    // held on priority over nothing (a scratch copy; the game below goes on).
    let mut probe = runner.state().clone();
    apply(&mut probe, P1, GameAction::PassPriority).expect("P1 passes on the empty stack");
    assert_ne!(
        probe.phase,
        Phase::PreCombatMain,
        "P0's standing pass answered P1's pass"
    );

    start(&mut runner);
    apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseTarget {
            target: Some(crate::types::ability::TargetRef::Player(P0)),
        },
    )
    .expect("P1 completes the Bolt");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0]),
        "the completed cast interrupts P0"
    );

    // CR 117.3d + CR 601.2i: the latch is journaled where it is taken, on the
    // cast finalization, and not on the provisional push. Replay extends from
    // that record, and a journal written without the field loads with none.
    use crate::types::resolved_commands::{
        ResolvedRulesCommand, ResolvedStackEntryFinalizeCommand,
    };
    let entries = runner.state().resolved_rules_journal.entries();
    let finalize = entries
        .iter()
        .rev()
        .find_map(|entry| match entry.command.clone() {
            Some(ResolvedRulesCommand::StackEntryFinalize(command)) => Some(*command),
            _ => None,
        })
        .expect("the cast finalization is journaled");
    assert_eq!(finalize.interrupted_actors, vec![P0]);
    let latched_pushes = entries
        .iter()
        .filter_map(|entry| match entry.command.clone() {
            Some(ResolvedRulesCommand::StackPush(command)) => Some(command.interrupted_actors),
            _ => None,
        })
        .filter(|actors| !actors.is_empty())
        .count();
    assert_eq!(latched_pushes, 0, "the provisional push latches nothing");
    let mut json = serde_json::to_value(&finalize).unwrap();
    let round_trip: ResolvedStackEntryFinalizeCommand =
        serde_json::from_value(json.clone()).unwrap();
    assert_eq!(round_trip, finalize);
    json.as_object_mut().unwrap().remove("interrupted_actors");
    let old: ResolvedStackEntryFinalizeCommand = serde_json::from_value(json).unwrap();
    assert!(old.interrupted_actors.is_empty());

    // Replay: apply the genuine finalization record to its predecessor. The
    // predecessor is the finished state with this record's own preconditions put
    // back (the announced stub entry, no paid facts, no cast occurrence) and no
    // latch, while P0's current preference is no longer the standing pass.
    use crate::game::stack::apply_resolved_stack_entry_finalize;
    let predecessor = |state: &GameState, p0_mode: PriorityPassingMode| {
        let mut predecessor = state.clone();
        predecessor
            .stack
            .get_mut(finalize.entry_position)
            .expect("the finalized entry is on the stack")
            .kind = finalize.expected_old_kind.as_ref().clone();
        match finalize.expected_old_paid_facts.as_deref() {
            Some(paid) => {
                predecessor
                    .stack_paid_facts
                    .insert(finalize.object, paid.clone());
            }
            None => {
                predecessor.stack_paid_facts.remove(&finalize.object);
            }
        }
        predecessor
            .objects
            .get_mut(&finalize.object)
            .expect("the spell object exists")
            .cast_occurrence = finalize.expected_old_cast_occurrence;
        predecessor.priority_passing_interrupted.clear();
        predecessor.priority_passing_modes.insert(P0, p0_mode);
        predecessor
    };
    let mut replay = predecessor(runner.state(), PriorityPassingMode::Standard);
    apply_resolved_stack_entry_finalize(&mut replay, &finalize)
        .expect("the genuine record replays against its predecessor");
    assert_eq!(
        replay.priority_passing_interrupted,
        std::collections::BTreeSet::from([P0]),
        "replay restores the recorded interruption, whatever P0's preference is now"
    );
    // A record that journaled no latch invents none, even though P0's current
    // preference is the standing pass and an opposing cast would interrupt it:
    // replay never recomputes the actors from current preferences.
    let mut quiet = finalize.clone();
    quiet.interrupted_actors.clear();
    let mut replay = predecessor(runner.state(), PriorityPassingMode::AutoPass);
    apply_resolved_stack_entry_finalize(&mut replay, &quiet)
        .expect("a record without a latch replays");
    assert!(replay.priority_passing_interrupted.is_empty());
}

/// CR 104.3a + CR 800.4a: a player who concedes leaves the game, so the
/// interruption an action's settlement would give back is not restored to a
/// seat that is no longer in it.
#[test]
fn conceding_does_not_restore_the_departed_seats_interruption() {
    let mut state = idle_turn::table(3);
    idle_turn::opt_in(&mut state, [1]);
    state.priority_passing_interrupted.insert(PlayerId(1));
    apply(
        &mut state,
        PlayerId(1),
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    )
    .expect("a seat may always concede");
    assert!(
        state
            .players
            .iter()
            .any(|player| player.id == PlayerId(1) && player.is_eliminated),
        "reach guard: P1 left the game"
    );
    assert!(
        !state.priority_passing_interrupted.contains(&PlayerId(1)),
        "{:?}",
        state.priority_passing_interrupted
    );
}

/// CR 116.2b + CR 702.37e + CR 733.1 + CR 117.3d: turning a creature face up is
/// a special action, not a response. Starting it and backing out reverses the
/// whole action, and completing it answers nothing either, so an interrupted
/// Auto-pass seat stays interrupted and holding priority over the Bolt both times.
#[test]
fn a_turn_face_up_special_action_keeps_the_auto_pass_interruption() {
    use crate::game::scenario::P0;
    use crate::types::game_state::PayCostKind;
    use crate::types::mana::ManaColor;

    let mut cards = None;
    let (mut runner, _) = p0_interrupted_by_a_bolt(|scenario| {
        let islands = [
            scenario.add_basic_land(P0, ManaColor::Blue),
            scenario.add_basic_land(P0, ManaColor::Blue),
        ];
        let seer = scenario
            .add_creature(P0, "Fathom Seer", 1, 3)
            .from_oracle_text(
                "Morph—Return two Islands you control to their owner's hand.\nWhen this creature is turned face up, draw two cards.",
            )
            .id();
        cards = Some((seer, islands));
    });
    let (seer, islands) = cards.unwrap();
    {
        // Save the face the engine restores when the permanent turns face up (CR 708.8).
        let obj = runner.state_mut().objects.get_mut(&seer).unwrap();
        obj.back_face = Some(crate::game::printed_cards::snapshot_object_face(obj));
        obj.face_down = true;
    }
    let interrupted = std::collections::BTreeSet::from([P0]);

    apply(
        runner.state_mut(),
        P0,
        GameAction::TurnFaceUp {
            object_id: seer,
            x: 0,
        },
    )
    .expect("P0 starts turning the seer face up");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::ReturnToHand,
                ..
            }
        ),
        "reach guard: the payment is unfinished, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, GameAction::CancelCast).expect("P0 backs out");
    assert!(
        runner.state().objects[&seer].face_down,
        "reach guard: reversed"
    );
    assert_eq!(runner.state().priority_passing_interrupted, interrupted);

    apply(
        runner.state_mut(),
        P0,
        GameAction::TurnFaceUp {
            object_id: seer,
            x: 0,
        },
    )
    .expect("P0 starts again");
    apply(
        runner.state_mut(),
        P0,
        GameAction::SelectCards {
            cards: islands.to_vec(),
        },
    )
    .expect("P0 pays the morph cost");
    assert!(
        !runner.state().objects[&seer].face_down,
        "reach guard: the special action completed"
    );
    assert_eq!(
        runner.state().priority_passing_interrupted,
        interrupted,
        "a special action answers nothing: the Bolt still interrupts P0"
    );
}

/// CR 602.2b + CR 733.1 + CR 117.3d: an activated ability is announced like a
/// spell, so cancelling it at target selection leaves the Auto-pass seat
/// interrupted with priority over the Bolt, and completing it answers the
/// interruption.
#[test]
fn cancelling_an_activated_ability_keeps_the_auto_pass_interruption() {
    use crate::game::scenario::P0;

    const PRODIGAL_PYROMANCER: &str = "{T}: Prodigal Pyromancer deals 1 damage to any target.";
    let mut pyromancer = None;
    let (mut runner, _) = p0_interrupted_by_a_bolt(|scenario| {
        pyromancer = Some(
            scenario
                .add_creature_from_oracle(P0, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
                .id(),
        );
    });
    let pyromancer = pyromancer.unwrap();
    runner
        .state_mut()
        .objects
        .get_mut(&pyromancer)
        .unwrap()
        .summoning_sick = false;

    apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: Default::default(),
        },
    )
    .expect("P0 starts the activation");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the activation is unfinished, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, GameAction::CancelCast).expect("P0 cancels");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        runner.state().priority_passing_interrupted.contains(&P0),
        "a reversed activation does not acknowledge the interruption"
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: Default::default(),
        },
    )
    .expect("P0 starts the activation again");
    apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseTarget {
            target: Some(crate::types::ability::TargetRef::Player(PlayerId(1))),
        },
    )
    .expect("P0 chooses the target");
    assert_eq!(runner.stack_names().len(), 2, "{:?}", runner.stack_names());
    assert!(
        runner.state().priority_passing_interrupted.is_empty(),
        "a completed activation acknowledges the interruption"
    );
}

/// CR 603.3 + CR 702.21a + CR 117.3d: completing a response acknowledges the
/// interruption it answers, and a trigger the completion causes is a new
/// opposing object that interrupts the seat afresh. P0 responds to P1's Bolt
/// with a Bolt at P1's Waterfall Aerialist; its ward trigger goes on the stack
/// above the response, and P0 holds priority over it.
#[test]
fn completing_a_response_leaves_a_fresh_opposing_trigger_interrupting() {
    use crate::game::scenario::{P0, P1};

    let mut aerialist = None;
    let (mut runner, second_bolt) = p0_interrupted_by_a_bolt(|scenario| {
        aerialist = Some(
            scenario
                .add_creature_from_oracle(
                    P1,
                    "Waterfall Aerialist",
                    3,
                    1,
                    "Flying\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)",
                )
                .id(),
        );
    });
    let _ = runner
        .cast(second_bolt)
        .target_object(aerialist.unwrap())
        .commit();

    assert_eq!(
        runner.stack_names().len(),
        3,
        "reach guard: the ward trigger is on the stack above the response, {:?}",
        runner.stack_names()
    );
    assert!(
        runner.state().priority_passing_interrupted.contains(&P0),
        "the ward trigger is a new opposing object and interrupts P0 again"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority over the ward trigger: {:?}",
        runner.state().waiting_for
    );
}

/// CR 117.3d: choosing a different passing mode ends the interruption, and that
/// holds while a response is still being announced; re-sending the same mode
/// changes nothing. Cancelling the response afterwards does not revive it.
#[test]
fn a_mode_change_during_a_response_is_not_undone_by_the_announcement() {
    use crate::game::scenario::P0;

    let (mut runner, second_bolt) = p0_interrupted_by_a_bolt(|_| {});
    let card_id = runner.state().objects[&second_bolt].card_id;
    apply(
        runner.state_mut(),
        P0,
        GameAction::CastSpell {
            object_id: second_bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        },
    )
    .expect("P0 starts the response");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the response is unfinished"
    );
    let latched = |runner: &crate::game::scenario::GameRunner| {
        runner.state().priority_passing_interrupted.contains(&P0)
    };
    assert!(
        latched(&runner),
        "reach guard: starting the response keeps the latch"
    );

    let set = |runner: &mut crate::game::scenario::GameRunner, mode| {
        apply(
            runner.state_mut(),
            P0,
            GameAction::SetPriorityPassingMode { mode },
        )
        .expect("the preference is accepted");
    };
    set(&mut runner, PriorityPassingMode::AutoPass);
    assert!(
        latched(&runner),
        "re-sending the same mode preserves the interruption"
    );

    set(&mut runner, PriorityPassingMode::Standard);
    assert!(!latched(&runner), "a different mode ends the interruption");
    set(&mut runner, PriorityPassingMode::AutoPass);
    assert!(!latched(&runner), "switching back does not revive it");

    apply(runner.state_mut(), P0, GameAction::CancelCast).expect("P0 cancels");
    assert!(!latched(&runner), "cancelling does not revive it either");
}

/// CR 605.3b + CR 117.3d: a mana ability is no response. An interrupted
/// Auto-pass seat that taps a land for mana keeps its interruption and priority
/// over the opposing Bolt, with the mana still in its pool.
#[test]
fn a_mana_ability_keeps_the_auto_pass_interruption() {
    use crate::game::scenario::P0;
    use crate::types::mana::ManaColor;

    let mut forest = None;
    let (mut runner, _) = p0_interrupted_by_a_bolt(|scenario| {
        forest = Some(scenario.add_basic_land(P0, ManaColor::Green));
    });
    let forest = forest.unwrap();
    let selection =
        crate::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == forest)
            .expect("the basic land exposes its mana action");
    apply(
        runner.state_mut(),
        P0,
        GameAction::TapLandForMana { selection },
    )
    .expect("P0 taps the land");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        runner.state().priority_passing_interrupted.contains(&P0),
        "a mana ability does not acknowledge the interruption"
    );
}

/// CR 117.1: toggling Full Control, AutoPass and Full Control again through the
/// ordinary action refuses the standing pass every time Full Control is on,
/// and passes again when it is off.
#[test]
fn full_control_refuses_the_standing_auto_pass_each_time_it_is_selected() {
    let mut state = priority_state();
    let set = |state: &mut GameState, mode| {
        apply(
            state,
            PlayerId(0),
            GameAction::SetPriorityPassingMode { mode },
        )
        .unwrap();
    };
    set(&mut state, PriorityPassingMode::AutoPass);
    // Reach guard: AutoPass alone passes the window.
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(0))));
    set(&mut state, PriorityPassingMode::FullControl);
    assert!(is_break(&priority_auto_pass_decision(&state, PlayerId(0))));
    // A standing request cannot override it either.
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );
    assert!(is_finish(&priority_auto_pass_decision(&state, PlayerId(0))));
    state.auto_pass.clear();
    set(&mut state, PriorityPassingMode::AutoPass);
    assert!(is_pass(&priority_auto_pass_decision(&state, PlayerId(0))));
    set(&mut state, PriorityPassingMode::FullControl);
    assert!(is_break(&priority_auto_pass_decision(&state, PlayerId(0))));
}

/// Whole-table idle-turn drivers for the any-seat-count tests below. Every
/// state is built through `GameScenario` and driven only by production
/// `apply` calls, so the count of applies is the count a client would send.
mod idle_turn {
    use super::*;
    use crate::game::scenario::GameScenario;

    /// A table of `seats` players, P0 on its own precombat main with an empty
    /// stack. Every seat holds library cards so nobody decks out.
    pub(super) fn table(seats: u8) -> GameState {
        let mut scenario = GameScenario::new_n_player(seats, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for seat in 0..seats {
            for _ in 0..12 {
                scenario.add_card_to_library_top(PlayerId(seat), "Forest");
            }
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
        state.clone()
    }

    /// Mindslaver-style table: P1 takes its turn and P0 controls it (CR 723.5).
    pub(super) fn controlled_turn_table(seats: u8) -> GameState {
        let mut state = table(seats);
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(0);
        state.turn_decision_controller = Some(PlayerId(0));
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        state.priority_passes.clear();
        state
    }

    /// Each listed seat selects the standing AutoPass once (one apply each).
    pub(super) fn opt_in(state: &mut GameState, seats: impl IntoIterator<Item = u8>) -> usize {
        let mut applies = 0;
        for seat in seats {
            apply(
                state,
                PlayerId(seat),
                GameAction::SetPriorityPassingMode {
                    mode: PriorityPassingMode::AutoPass,
                },
            )
            .expect("a seat may always set its own mode");
            applies += 1;
        }
        applies
    }

    /// The seat that must answer the open priority window, resolved the way a
    /// client does (the controller answers for a controlled seat).
    pub(super) fn submit_pass(state: &mut GameState) -> usize {
        let WaitingFor::Priority { player } = state.waiting_for.clone() else {
            panic!("expected a priority window, got {:?}", state.waiting_for);
        };
        let who = crate::game::turn_control::authorized_submitter_for_player(state, player);
        apply(state, who, GameAction::PassPriority).expect("pass");
        1
    }

    /// Standard mode: every window is answered by hand. Returns the number of
    /// applies until the turn number changes.
    pub(super) fn applies_to_finish_the_turn(mut state: GameState) -> (usize, GameState) {
        let turn = state.turn_number;
        let mut applies = 0;
        while state.turn_number == turn {
            assert!(applies < 500, "the idle turn must end");
            applies += submit_pass(&mut state);
        }
        (applies, state)
    }
}

/// CR 117.3d + CR 117.4: the baseline. With no standing mode every priority
/// window needs its own pass from the seat that holds it, so an idle turn
/// costs applies in proportion to the table size, at every seat count.
#[test]
fn standard_mode_idle_turn_needs_a_pass_per_seat_per_step_at_any_seat_count() {
    for seats in [2u8, 3, 4] {
        let (applies, after) = idle_turn::applies_to_finish_the_turn(idle_turn::table(seats));
        assert_eq!(
            applies,
            5 * usize::from(seats),
            "{seats} seats: five windows per seat from the precombat main to the next turn"
        );
        assert_eq!(after.active_player, PlayerId(1), "{seats} seats");
    }
}

/// CR 117.3d: a standing AutoPass chosen once by every seat collapses an idle
/// turn (and the following ones) into the single pass that starts the chain.
/// 2, 3 and 4 seats: `seats` mode selections plus one pass, against
/// `5 * seats` applies per turn in Standard mode.
#[test]
fn all_seats_on_standing_auto_pass_collapse_the_idle_turn_at_any_seat_count() {
    for seats in [2u8, 3, 4] {
        let mut state = idle_turn::table(seats);
        let started = state.turn_number;
        let mut applies = idle_turn::opt_in(&mut state, 0..seats);
        assert_eq!(state.turn_number, started, "choosing a mode passes nothing");
        applies += idle_turn::submit_pass(&mut state);
        assert_eq!(applies, usize::from(seats) + 1, "{seats} seats");
        assert!(
            applies < 5 * usize::from(seats),
            "{seats} seats: cheaper than one Standard turn"
        );
        assert!(
            state.turn_number >= started + 2,
            "{seats} seats: the chain ran past the whole of this turn, now turn {}",
            state.turn_number
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{seats} seats: the chain ends only at a real decision, got {:?}",
            state.waiting_for
        );
    }
}

/// CR 117.4 + CR 117.3d: a seat that has not chosen AutoPass keeps its own
/// windows. With every other seat opted in, the chain stalls at that seat and
/// stays in the turn, whichever seat it is and however many seats there are.
#[test]
fn one_seat_without_the_standing_pass_stalls_the_chain_at_that_seat() {
    for seats in [2u8, 3, 4] {
        for off in 0..seats {
            let mut state = idle_turn::table(seats);
            let started = state.turn_number;
            idle_turn::opt_in(&mut state, (0..seats).filter(|seat| *seat != off));
            idle_turn::submit_pass(&mut state);
            let at = format!("{seats} seats, seat {off} not opted in");
            assert_eq!(state.turn_number, started, "{at}");
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(off)),
                "{at}: the window waits at the seat that did not opt in, got {:?}",
                state.waiting_for
            );
            // It stalls again at the next step: one pass by that seat moves
            // the chain a step and returns the window to it.
            let phase = state.phase;
            idle_turn::submit_pass(&mut state);
            assert_ne!(state.phase, phase, "{at}: the pass moved the step");
            assert_eq!(state.turn_number, started, "{at}");
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(off)),
                "{at}: and the next window is again that seat's, got {:?}",
                state.waiting_for
            );
            // Opting that seat in releases the chain.
            idle_turn::opt_in(&mut state, [off]);
            idle_turn::submit_pass(&mut state);
            assert!(
                state.turn_number >= started + 2,
                "{at}: once every seat is opted in the chain runs on"
            );
        }
    }
}

/// CR 723.5 + CR 117.3d: under Mindslaver the controller's mode decides the
/// controlled seat's windows. The controller opting in passes the controlled
/// seat's windows even though that seat chose nothing; the controlled seat
/// opting in without its controller does not.
#[test]
fn a_controlled_seat_follows_its_controllers_standing_pass_not_its_own() {
    // P0 (controller) and P2 opted in; the controlled P1 never chose anything.
    let mut state = idle_turn::controlled_turn_table(3);
    idle_turn::opt_in(&mut state, [0, 2]);
    idle_turn::submit_pass(&mut state);
    assert_eq!(
        state.turn_number, 3,
        "P1's whole controlled turn passed through its controller's mode"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(1)),
        "and the chain stops at P1's own first window of the next turn, got {:?}",
        state.waiting_for
    );

    // P1 and P2 opted in, the controller did not: the controller's mode is the
    // one read for P1's windows, so the chain stops inside the controlled turn
    // (at the controller's own first window; the controller cannot be driven
    // past P1's window without consenting).
    let mut state = idle_turn::controlled_turn_table(3);
    idle_turn::opt_in(&mut state, [1, 2]);
    idle_turn::submit_pass(&mut state);
    assert_eq!(state.turn_number, 2);
    assert_eq!(state.active_player, PlayerId(1));
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(0)),
        "the controlled seat's own opt-in does not pass the turn on, got {:?}",
        state.waiting_for
    );
    assert!(!priority::holds_auto_pass(&state, PlayerId(1)));
    assert!(!priority::holds_auto_pass(&state, PlayerId(0)));
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(0)
    );
}

/// CR 117.3d + CR 102.3 + CR 405.1: through the real cast pipeline at a
/// three-seat table. P0 and P2 stand on AutoPass, P1 does not. P1's Lightning
/// Bolt interrupts each opposing AutoPass seat separately: the chain stops at
/// P2, then at P0, each time with the Bolt still on the stack; a seat's own
/// pass answers only its own interruption; and once both answered, the Bolt
/// resolves and the chain stops at P1 again, so the latch is gone.
#[test]
fn a_real_cast_interrupts_each_opposing_auto_pass_seat_until_it_answers() {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const P2: PlayerId = PlayerId(2);
    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..3u8 {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    idle_turn::opt_in(runner.state_mut(), [0, 2]);
    let at = |runner: &crate::game::scenario::GameRunner, seat: PlayerId| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == seat
        )
    };

    // P0 passes; P2 is skipped by its standing pass only after P1 answers, so
    // the chain stops at P1, which chose nothing.
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert!(at(&runner, P1), "{:?}", runner.state().waiting_for);
    assert!(runner.state().priority_passing_interrupted.is_empty());

    // P1 casts at P0. Both opposing AutoPass seats are latched; the caster is
    // not (P1 holds no standing pass).
    let _ = runner.cast(bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0, P2])
    );

    // P1 passes: the chain reaches P2 and stops there rather than resolving.
    apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(at(&runner, P2), "{:?}", runner.state().waiting_for);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    // P2 answers its own interruption; P0's stays, so the chain stops at P0.
    apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes");
    assert_eq!(
        runner.state().priority_passing_interrupted,
        std::collections::BTreeSet::from([P0])
    );
    assert!(at(&runner, P0), "{:?}", runner.state().waiting_for);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    // P0 answers; the Bolt resolves and nothing is left latched.
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert!(runner.stack_names().is_empty(), "the Bolt resolved");
    assert!(runner.state().priority_passing_interrupted.is_empty());
    assert_eq!(runner.state().players[0].life, 17);
    assert!(at(&runner, P1), "{:?}", runner.state().waiting_for);
}

/// CR 102.3 + CR 723.5: the latch at four seats and under turn control. Only
/// seats that hold AutoPass and are opposed to the pusher are latched, and a
/// controller is never interrupted by an object of the seat it controls.
#[test]
fn the_latch_reaches_only_opposing_standing_seats_at_four_seats_and_under_control() {
    let mut events = Vec::new();

    // FFA, four seats: P0, P1 and P2 stand on AutoPass; P3 does not.
    let mut state = idle_turn::table(4);
    idle_turn::opt_in(&mut state, [0, 1, 2]);
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(1)), &mut events);
    assert_eq!(
        state.priority_passing_interrupted,
        std::collections::BTreeSet::from([PlayerId(0), PlayerId(2)]),
        "every other standing seat, never the pusher and never a seat without the mode"
    );
    let mut state = idle_turn::table(4);
    idle_turn::opt_in(&mut state, [0, 1, 2]);
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(3)), &mut events);
    assert_eq!(
        state.priority_passing_interrupted,
        std::collections::BTreeSet::from([PlayerId(0), PlayerId(1), PlayerId(2)]),
        "a seat that stands on nothing still interrupts the seats that do"
    );

    // Mindslaver: P0 controls P1's turn and holds the mode. An object of the
    // controlled seat is the controller's own; another seat's is an opponent's.
    let mut state = idle_turn::controlled_turn_table(3);
    idle_turn::opt_in(&mut state, [0]);
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(1)), &mut events);
    assert!(
        state.priority_passing_interrupted.is_empty(),
        "the controlled seat's object is the controller's own"
    );
    crate::game::stack::push_to_stack(&mut state, stack_entry(PlayerId(2)), &mut events);
    assert_eq!(
        state.priority_passing_interrupted,
        std::collections::BTreeSet::from([PlayerId(0)])
    );
}

/// CR 800.4a: an eliminated seat's latch goes with it, so a later seat that
/// takes the same number in a re-created game or a replay never inherits it.
#[test]
fn elimination_drops_the_eliminated_seats_latch() {
    let mut state = idle_turn::table(3);
    idle_turn::opt_in(&mut state, [1]);
    state.priority_passing_interrupted.insert(PlayerId(1));
    state.priority_passing_interrupted.insert(PlayerId(2));
    let mut events = Vec::new();
    crate::game::elimination::eliminate_player(
        &mut state,
        PlayerId(1),
        crate::types::events::LossReason::EffectStatedLoss,
        &mut events,
    );
    assert_eq!(
        state.priority_passing_interrupted,
        std::collections::BTreeSet::from([PlayerId(2)])
    );
}

/// Saves written by v0.137.0, v0.139.0 and v0.140.0 know three modes
/// (Standard, SkipLowUseWindows, FullControl) and no interruption latch. They
/// load with those modes unchanged, no latch, and no standing pass; a state
/// with an empty latch writes none, so a save made before any interruption is
/// the same bytes a released version would have written for that field.
#[test]
fn a_save_from_a_released_version_loads_with_its_modes_and_no_latch() {
    let mut state = idle_turn::table(3);
    state
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::FullControl);
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);

    let json = serde_json::to_value(&state).expect("serializes");
    assert!(
        json.get("priority_passing_interrupted").is_none(),
        "an empty latch is not written"
    );
    let modes = json["priority_passing_modes"].to_string();
    assert!(modes.contains("\"FullControl\"") && modes.contains("\"SkipLowUseWindows\""));

    let loaded: GameState = serde_json::from_value(json).expect("loads");
    assert!(loaded.priority_passing_interrupted.is_empty());
    assert_eq!(
        loaded.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::FullControl
    );
    assert_eq!(
        loaded.priority_passing_mode(PlayerId(1)),
        PriorityPassingMode::SkipLowUseWindows
    );
    assert_eq!(
        loaded.priority_passing_mode(PlayerId(2)),
        PriorityPassingMode::Standard
    );
    for seat in 0..3 {
        assert!(!priority::holds_auto_pass(&loaded, PlayerId(seat)));
    }
    assert!(priority::holds_full_control(&loaded, PlayerId(0)));
}

/// A save made in the middle of a controlled turn (CR 723.5) by a released
/// version holds stops per seat. The released reading looked at the controlled
/// seat's own stops; this reading looks at its controller's, the same as the
/// live game. Loading it neither fails nor guesses: the controller's stop fires
/// and the controlled seat's own does not.
#[test]
fn a_save_taken_mid_controlled_turn_reads_the_controllers_stops_once_loaded() {
    let mut state = idle_turn::controlled_turn_table(3);
    state.phase = Phase::Upkeep;
    state.phase_stops.insert(
        PlayerId(1),
        vec![stop(Phase::Upkeep, PhaseStopScope::AllTurns)],
    );
    let json = serde_json::to_value(&state).expect("serializes");
    let loaded: GameState = serde_json::from_value(json).expect("loads");
    assert_eq!(loaded.turn_decision_controller, Some(PlayerId(0)));
    assert!(
        !loaded.phase_stop_hit(PlayerId(1)),
        "the controlled seat's own stop no longer holds its controller's window"
    );

    let mut with_controller_stop = loaded.clone();
    with_controller_stop.phase_stops.insert(
        PlayerId(0),
        vec![stop(Phase::Upkeep, PhaseStopScope::AllTurns)],
    );
    assert!(with_controller_stop.phase_stop_hit(PlayerId(1)));
}

/// CR 117.4: a pass can resolve the displayed top, so the engine's pass
/// submission is bound to that top entry. When the top changes under the same
/// decision, the submission already in flight is refused and the fresh offer is
/// the one that passes. The id carries the top entry's id: `.pass.40101`, then
/// `.pass.40102`, against the unbound `.pass` of a pass that ignores the top.
#[test]
fn a_pass_submission_goes_stale_when_the_top_entry_changes_under_the_same_decision() {
    use crate::game::derived_views::derive_views;
    use crate::game::interaction::{bind_interaction_authority, submit_interaction};
    use crate::types::interaction::{InteractionResponse, InteractionSessionId};

    let mut state = priority_state();
    bind_interaction_authority(&mut state, InteractionSessionId("pass-top".to_string()))
        .expect("valid authority binding");
    push_simple_stack_entry(&mut state, 40_101, PlayerId(1));
    let offer = |state: &GameState| {
        derive_views(state, Some(PlayerId(0)))
            .pass_submission
            .expect("the holder is offered a pass")
    };
    let first = offer(&state);
    let InteractionResponse::Choose { choice_id } = &first.response else {
        panic!("a pass is a plain choice");
    };
    assert!(
        choice_id.0.ends_with(".pass.40101"),
        "bound to the top entry, got {}",
        choice_id.0
    );

    push_simple_stack_entry(&mut state, 40_102, PlayerId(1));
    assert!(
        submit_interaction(&mut state, PlayerId(0), first).is_err(),
        "the pass offered against the old top is refused"
    );
    assert_eq!(state.stack.len(), 2, "and nothing resolved");

    let fresh = offer(&state);
    let InteractionResponse::Choose { choice_id } = &fresh.response else {
        panic!("a pass is a plain choice");
    };
    assert!(choice_id.0.ends_with(".pass.40102"), "got {}", choice_id.0);
    submit_interaction(&mut state, PlayerId(0), fresh).expect("the fresh offer passes");
    assert!(state.priority_passes.contains(&PlayerId(0)) || state.stack.len() < 2);
}

/// CR 117.3d: the player authorizing passes explicitly (a turn-boundary or
/// stack-empty request) acknowledges the interruption, as answering does.
#[test]
fn an_explicit_pass_request_acknowledges_the_interruption() {
    let mut state = auto_pass_state();
    push_simple_stack_entry(&mut state, 40_201, PlayerId(1));
    state.priority_passing_interrupted.insert(PlayerId(0));
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("the holder may authorize passes");
    assert!(
        !state.priority_passing_interrupted.contains(&PlayerId(0)),
        "the explicit request cleared the latch"
    );
}

/// An interruption in force when a game is saved is still in force when it is
/// loaded: a window the player has not yet answered stays theirs.
#[test]
fn an_unanswered_interruption_survives_a_save_and_load() {
    let mut state = idle_turn::table(3);
    idle_turn::opt_in(&mut state, [0]);
    state.priority_passing_interrupted.insert(PlayerId(0));
    let json = serde_json::to_value(&state).expect("serializes");
    assert_eq!(
        json["priority_passing_interrupted"],
        serde_json::json!([0]),
        "the latch is written as the seat numbers it holds"
    );
    let loaded: GameState = serde_json::from_value(json).expect("loads");
    assert_eq!(
        loaded.priority_passing_interrupted,
        std::collections::BTreeSet::from([PlayerId(0)])
    );
    assert!(priority::auto_pass_interrupted(&loaded, PlayerId(0)));
}

// ---------------------------------------------------------------------------
// Reaction-aware Pass turn: the per-seat gate and its record
// ---------------------------------------------------------------------------

fn unless_response(until: TurnBoundary) -> AutoPassRequest {
    AutoPassRequest::UntilTurnBoundary {
        until,
        first_pass: crate::types::game_state::FirstPass::UnlessResponse,
    }
}

fn pass_turn_state(modes: &[(u8, PriorityPassingMode)]) -> GameState {
    let mut state = priority_state();
    for (seat, mode) in modes {
        state.priority_passing_modes.insert(PlayerId(*seat), *mode);
    }
    state
}

fn set_pass_turn(state: &mut GameState, seat: u8, request: AutoPassRequest) {
    apply(
        state,
        PlayerId(seat),
        GameAction::SetAutoPass { mode: request },
    )
    .expect("a turn-boundary request is a valid standing preference");
}

/// A seat on "Fewer stops" that sends the armed request gets a record that
/// names its installer and the exact stored mode.
#[test]
fn pass_turn_record_is_written_for_a_fewer_stops_seat() {
    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    set_pass_turn(
        &mut state,
        0,
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );

    let record = state
        .pass_turn_shortcuts
        .get(&PlayerId(0))
        .expect("the armed request leaves a record");
    assert_eq!(record.installer, PlayerId(0));
    assert_eq!(record.consumed_step, None);
    assert_eq!(state.auto_pass.get(&PlayerId(0)), Some(&record.mode));
}

/// Parity: every other mode treats the armed request as the plain request it
/// always was, so no record exists (`UnlessResponse` from a seat not on "Fewer
/// stops" is `Unconditional`).
#[test]
fn pass_turn_record_is_not_written_for_other_modes() {
    for mode in [
        PriorityPassingMode::Standard,
        PriorityPassingMode::FullControl,
        PriorityPassingMode::AutoPass,
    ] {
        let mut state = pass_turn_state(&[(0, mode)]);
        set_pass_turn(
            &mut state,
            0,
            unless_response(TurnBoundary::EndOfCurrentTurn),
        );
        assert!(
            state.pass_turn_shortcuts.is_empty(),
            "{mode:?} must not arm a record"
        );
    }
}

/// A seat on "Fewer stops" that sends the plain request is unchanged from the
/// base, and so is the armed request that lasts through the owner's next turn.
#[test]
fn pass_turn_record_needs_the_armed_end_of_turn_request() {
    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    set_pass_turn(
        &mut state,
        0,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );
    assert!(state.pass_turn_shortcuts.is_empty());

    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    set_pass_turn(
        &mut state,
        0,
        unless_response(TurnBoundary::MyNextTurnStart),
    );
    assert!(state.pass_turn_shortcuts.is_empty());
    assert!(
        state.auto_pass.contains_key(&PlayerId(0)),
        "reach guard: the request itself was stored"
    );
}

/// A later install replaces the record: a plain request removes it.
#[test]
fn pass_turn_record_is_replaced_by_a_later_install() {
    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    set_pass_turn(
        &mut state,
        0,
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    assert!(state.pass_turn_shortcuts.contains_key(&PlayerId(0)));
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_player = PlayerId(0);
    set_pass_turn(
        &mut state,
        0,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );
    assert!(state.pass_turn_shortcuts.is_empty());
}

/// A probe never replays a live shortcut, so it carries no record either.
#[test]
fn pass_turn_record_is_cleared_for_probes() {
    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    set_pass_turn(
        &mut state,
        0,
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    assert!(state.pass_turn_shortcuts.contains_key(&PlayerId(0)));
    priority::clear_pass_automation_for_probe(&mut state);
    assert!(state.pass_turn_shortcuts.is_empty());
}

/// CR 805.5a + CR 805.5b: with three seats, only the seat on "Fewer stops" is
/// read as reaction-aware; the others stay at the base.
#[test]
fn pass_turn_gate_is_read_per_seat() {
    let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
    assert!(!priority::reaction_aware_pass_turn(&state, PlayerId(0)));
    assert!(priority::reaction_aware_pass_turn(&state, PlayerId(1)));
    assert!(!priority::reaction_aware_pass_turn(&state, PlayerId(2)));

    // A shared team turn reads each semantic seat on its own mode.
    let mut team = two_headed_giant_priority_state();
    team.priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
    assert!(!priority::reaction_aware_pass_turn(&team, PlayerId(0)));
    assert!(priority::reaction_aware_pass_turn(&team, PlayerId(1)));
}

/// CR 723.5: while another player controls a seat, the controller's mode
/// decides, in both directions.
#[test]
fn pass_turn_gate_follows_the_controllers_mode() {
    let mut state = priority_state();
    state.active_player = PlayerId(1);
    state.turn_decision_controller = Some(PlayerId(0));
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(0),
        "reach guard: P0 answers for P1"
    );

    // Controller on "Fewer stops", controlled seat's owner on Standard.
    state
        .priority_passing_modes
        .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
    assert!(priority::reaction_aware_pass_turn(&state, PlayerId(1)));
    store_direct_auto_pass_request(
        &mut state,
        PlayerId(1),
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    let record = state.pass_turn_shortcuts.get(&PlayerId(1)).expect("armed");
    assert_eq!(record.installer, PlayerId(0));

    // Reverse: controller Standard, owner on "Fewer stops".
    state.pass_turn_shortcuts.clear();
    state.auto_pass.clear();
    state.priority_passing_modes.clear();
    state
        .priority_passing_modes
        .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
    assert!(!priority::reaction_aware_pass_turn(&state, PlayerId(1)));
    store_direct_auto_pass_request(
        &mut state,
        PlayerId(1),
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    assert!(state.pass_turn_shortcuts.is_empty());
}

/// An old save has no `pass_turn_shortcuts` key and loads with none; an empty
/// map is not written.
#[test]
fn pass_turn_shortcuts_default_to_absent_in_saves() {
    let state = priority_state();
    let json = serde_json::to_value(&state).expect("serializes");
    assert!(json.get("pass_turn_shortcuts").is_none());
    let loaded: GameState = serde_json::from_value(json).expect("an old save loads");
    assert!(loaded.pass_turn_shortcuts.is_empty());
}

// ---------------------------------------------------------------------------
// Reaction-aware Pass turn: delegation (CR 723.5) and shared teams (CR 805.5)
// ---------------------------------------------------------------------------

/// State where P0 controls P1's turn (P1 active), with both seats on "Fewer
/// stops" and P0's armed request installed for the controlled seat.
fn delegated_pass_turn_state() -> GameState {
    let mut state = priority_state();
    state.active_player = PlayerId(1);
    state.turn_decision_controller = Some(PlayerId(0));
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    for seat in [PlayerId(0), PlayerId(1)] {
        state
            .priority_passing_modes
            .insert(seat, PriorityPassingMode::SkipLowUseWindows);
    }
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(0),
        "reach guard: P0 answers for P1"
    );
    store_direct_auto_pass_request(
        &mut state,
        PlayerId(1),
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    let record = state
        .pass_turn_shortcuts
        .get(&PlayerId(1))
        .expect("reach guard: the controller's armed request left a record");
    assert_eq!(record.installer, PlayerId(0));
    state
}

/// CR 723.5: while the controller still answers for the seat, the reaction-aware
/// request it installed runs; once the seat is answered by someone else (control
/// ended mid-turn, for example because the controller left), the inherited
/// reaction-aware request ends instead of running as the new submitter's own.
/// (A plain request carries no record and is not covered: see the known-gap
/// test in `pass_turn_teams.rs`.)
#[test]
fn pass_turn_reaction_aware_request_of_a_departed_controller_is_not_inherited() {
    let mut state = delegated_pass_turn_state();
    assert!(
        is_pass(&auto_pass_decision_detail(&state, PlayerId(1)).0),
        "while P0 still controls P1 the request runs"
    );

    state.turn_decision_controller = None;
    assert_eq!(
        crate::game::turn_control::authorized_submitter_for_player(&state, PlayerId(1)),
        PlayerId(1),
        "reach guard: control ended"
    );
    assert!(
        priority::pass_turn_shortcut(&state, PlayerId(1)).is_some(),
        "reach guard: P1 is on Fewer stops and the record still names the live request"
    );
    assert!(
        is_finish(&auto_pass_decision_detail(&state, PlayerId(1)).0),
        "the new submitter does not inherit the departed controller's request"
    );
}

/// CR 723.5: the controller's cancel withdraws the request it installed for the
/// controlled seat; the controlled seat's own cancel leaves it.
#[test]
fn pass_turn_cancel_follows_the_installer() {
    let mut state = delegated_pass_turn_state();
    apply(&mut state, PlayerId(1), GameAction::CancelAutoPass).expect("cancel is always legal");
    assert!(
        state.auto_pass.contains_key(&PlayerId(1))
            && state.pass_turn_shortcuts.contains_key(&PlayerId(1)),
        "the controlled seat's own cancel leaves the controller's request"
    );

    apply(&mut state, PlayerId(0), GameAction::CancelAutoPass).expect("cancel is always legal");
    assert!(state.auto_pass.is_empty());
    assert!(state.pass_turn_shortcuts.is_empty());
}

/// CR 805.5a + CR 805.5b: on a shared team turn each member is read on its own
/// mode. A teammate's object on top is probed like any other undecided top: the
/// "Fewer stops" member holding a castable Lightning Bolt keeps the window, the
/// same member with nothing castable passes, and the member on Standard has no
/// record at all.
#[test]
fn pass_turn_shared_team_probes_a_teammates_object_per_member() {
    use crate::game::scenario::{GameScenario, P1};
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};

    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
    let build = |bolt_in_hand: bool| {
        let mut scenario = GameScenario::new_with_format(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P1, ManaColor::Red);
        if bolt_in_hand {
            scenario
                .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                });
        }
        let mut state = scenario.build().state().clone();
        // P1 is on "Fewer stops"; its teammate P0 is on Standard.
        state
            .priority_passing_modes
            .insert(P1, PriorityPassingMode::SkipLowUseWindows);
        // The top of the stack is the teammate's object.
        state.stack.push_back(stack_entry(PlayerId(0)));
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_player = P1;
        store_direct_auto_pass_request(
            &mut state,
            P1,
            unless_response(TurnBoundary::EndOfCurrentTurn),
        );
        store_direct_auto_pass_request(
            &mut state,
            PlayerId(0),
            unless_response(TurnBoundary::EndOfCurrentTurn),
        );
        state
    };

    let with_bolt = build(true);
    assert!(
        with_bolt.pass_turn_shortcuts.contains_key(&P1)
            && !with_bolt.pass_turn_shortcuts.contains_key(&PlayerId(0)),
        "reach guard: only the Fewer stops member has a record"
    );
    assert!(
        !crate::game::topology::is_opponent(&with_bolt, P1, PlayerId(0)),
        "reach guard: the top is a teammate's object"
    );
    let (decision, response_to) = auto_pass_decision_detail(&with_bolt, P1);
    assert!(
        is_break(&decision) && response_to == Some(ObjectId(0)),
        "a castable Lightning Bolt keeps the window even over a teammate's object"
    );

    let without = build(false);
    assert!(without.pass_turn_shortcuts.contains_key(&P1));
    let (decision, response_to) = auto_pass_decision_detail(&without, P1);
    assert!(
        is_pass(&decision) && response_to.is_none(),
        "nothing castable: the window is passed"
    );
}

/// CR 732.2a + CR 732.2b: two turn-boundary requests are not a mutual yield to
/// a recurring trigger. P0 returns Worldgorger Dragon with Animate Dead and runs
/// a turn-boundary request; P1 ("Fewer stops", nothing to respond with) runs an
/// armed one. The runner decides to pass P0's opposing trigger for P1, and the
/// batch then ends at that trigger (the loop break) instead of both seats
/// passing the recurring trigger for each other until the loop detector draws.
#[test]
fn pass_turn_two_requests_are_not_a_mutual_yield_in_a_worldgorger_loop() {
    use crate::database::card_db::CardDatabase;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::mana::{ManaType, ManaUnit};

    let db = CardDatabase::from_integration_fixture_cached().expect("fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, &db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, &db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P1, PriorityPassingMode::SkipLowUseWindows);

    drop(runner.cast(animate).target_object(dragon).commit());
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes Animate Dead");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach guard: P1 holds the window over Animate Dead, got {:?}",
        runner.state().waiting_for
    );

    // P1 arms; with nothing to respond with the install passes the window, so
    // Animate Dead resolves and P0's reanimation puts its own object on the stack.
    apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: unless_response(TurnBoundary::EndOfCurrentTurn),
        },
    )
    .expect("P1 installs the armed request");
    assert!(
        runner.state().pass_turn_shortcuts.contains_key(&P1),
        "reach guard: P1's request is armed"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach guard: P0 holds the window over its own object, got {:?}",
        runner.state().waiting_for
    );

    // P0 runs its own turn-boundary request.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("P0 installs its request");

    // The batch ended at P0's recurring trigger for P1's window.
    let mut state = runner.state().clone();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 holds the window at the trigger, got {:?}",
        state.waiting_for
    );
    let top = state.stack.back().expect("a trigger is on the stack");
    assert!(
        matches!(&top.kind, StackEntryKind::TriggeredAbility { .. }) && top.controller == P0,
        "reach guard: the top is P0's triggered ability"
    );
    assert!(
        end_of_turn_active(&state, P0) && !state.is_priority_yielded(P1, top),
        "reach guard: P0 runs a turn-boundary request and P1 has not yielded to the trigger"
    );
    // Reach guard: the decision for P1 is to pass this trigger, so the runner
    // selects a drive for P1; only the loop break keeps it from running.
    assert!(
        matches!(
            select_auto_pass_drive(&mut state, P1),
            AutoPassDrive::Drive {
                seat: PlayerId(1),
                limit: None
            }
        ),
        "select_auto_pass_drive returned Drive for the unyielded opposing trigger"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0) && runner.state().auto_pass.contains_key(&P1)
    );
    // The handed-back window is not recommended for an automatic pass, which a
    // client would submit and so advance the loop with no decision from P1.
    let actions = crate::ai_support::legal_actions(&state);
    assert!(
        !crate::ai_support::auto_pass_recommended_for_viewer(&state, P1, &actions),
        "the window the loop break hands back takes P1's own decision"
    );
    // Reach guard: without the armed request the ordinary ladder would
    // recommend the pass here, so the refusal comes from the break.
    let mut base = state.clone();
    base.priority_passing_modes.remove(&P1);
    base.pass_turn_shortcuts.clear();
    assert!(crate::ai_support::auto_pass_recommended_for_viewer(
        &base, P1, &actions
    ));
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "the loop did not run to a draw"
    );
}

/// The same Worldgorger loop with the trigger's controller on the `AutoPass`
/// mode and no request of its own: the opposing seat's own automation is its
/// AutoPass mode, read per seat, and the batch still ends at the trigger.
#[test]
fn pass_turn_auto_pass_opposing_seat_is_not_a_mutual_yield_in_a_worldgorger_loop() {
    use crate::database::card_db::CardDatabase;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::mana::{ManaType, ManaUnit};

    let db = CardDatabase::from_integration_fixture_cached().expect("fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, &db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, &db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P0, PriorityPassingMode::AutoPass);
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P1, PriorityPassingMode::SkipLowUseWindows);

    drop(runner.cast(animate).target_object(dragon).commit());
    // P0's AutoPass mode passes its own window; P1 then holds Animate Dead.
    if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0) {
        apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes Animate Dead");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach guard: P1 holds the window over Animate Dead, got {:?}",
        runner.state().waiting_for
    );

    apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: unless_response(TurnBoundary::EndOfCurrentTurn),
        },
    )
    .expect("P1 installs the armed request");

    let mut state = runner.state().clone();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 holds the window at the trigger, got {:?}",
        state.waiting_for
    );
    let top = state.stack.back().expect("a trigger is on the stack");
    assert!(
        matches!(&top.kind, StackEntryKind::TriggeredAbility { .. }) && top.controller == P0,
        "reach guard: the top is P0's triggered ability"
    );
    assert!(
        priority::holds_auto_pass(&state, P0) && !end_of_turn_active(&state, P0),
        "reach guard: P0's automation is its AutoPass mode only"
    );
    assert!(
        matches!(
            select_auto_pass_drive(&mut state, P1),
            AutoPassDrive::Drive {
                seat: PlayerId(1),
                limit: None
            }
        ),
        "select_auto_pass_drive returned Drive for the unyielded opposing trigger"
    );
    // The handed-back window is not recommended for an automatic pass, which a
    // client would submit and so advance the loop with no decision from P1.
    let actions = crate::ai_support::legal_actions(&state);
    assert!(
        !crate::ai_support::auto_pass_recommended_for_viewer(&state, P1, &actions),
        "the window the loop break hands back takes P1's own decision"
    );
    // Reach guard: without the armed request the ordinary ladder would
    // recommend the pass here, so the refusal comes from the break.
    let mut base = state.clone();
    base.priority_passing_modes.remove(&P1);
    base.pass_turn_shortcuts.clear();
    assert!(crate::ai_support::auto_pass_recommended_for_viewer(
        &base, P1, &actions
    ));
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "the loop did not run to a draw"
    );
}

/// CR 117.3d + CR 117.4: Fewer stops skips only EMPTY-stack Upkeep, Draw and End
/// windows. On an opponent's End step a non-empty stack leaves the window to the
/// ordinary ladder, which holds for the viewer's meaningful activated ability;
/// the same window with an empty stack passes.
#[test]
fn fewer_stops_never_skips_a_non_empty_stack_on_an_opponents_turn() {
    // Every window kind the rung skips, on the opponent's turn, plus the End
    // window on the seat's own turn: an empty window passes, and the same
    // window with a stack object does not.
    for (active, holder, phase) in [
        (PlayerId(0), PlayerId(1), Phase::Upkeep),
        (PlayerId(0), PlayerId(1), Phase::Draw),
        (PlayerId(0), PlayerId(1), Phase::End),
        (PlayerId(1), PlayerId(1), Phase::End),
    ] {
        let mut state = priority_state();
        state.phase = phase;
        state.active_player = active;
        state.priority_player = holder;
        state.waiting_for = WaitingFor::Priority { player: holder };
        add_non_mana_activated_artifact(&mut state, holder);
        let recommended = |state: &GameState| {
            let (actions, _, _) = crate::ai_support::legal_actions_for_viewer(state, holder);
            crate::ai_support::auto_pass_recommended_for_viewer(state, holder, &actions)
        };

        // Reach: Normal holds the meaningful activated ability on the empty window.
        assert!(
            !recommended(&state),
            "{phase:?} active {active:?}: Normal holds the empty window"
        );

        state
            .priority_passing_modes
            .insert(holder, PriorityPassingMode::SkipLowUseWindows);
        assert!(
            recommended(&state),
            "{phase:?} active {active:?}: Fewer stops skips the empty window"
        );

        push_simple_stack_entry(&mut state, 40_101, PlayerId(0));
        assert!(
            !recommended(&state),
            "{phase:?} active {active:?}: a stack object is not skipped by Fewer stops"
        );
    }
}

fn arm_end_of_turn() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    }
}

/// CR 723.5 + CR 805.8 + CR 732.2c: P2 controls the other team's shared turn and
/// the window is on P1, who owes a different action before passing. P2's
/// auto-pass request resolves to the holder P1 and is refused, and the engine
/// publishes that refusal to P2 only.
#[test]
fn pass_turn_refusal_is_published_to_a_controller_of_the_obliged_seat() {
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(2);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    state.turn_decision_controller = Some(PlayerId(2));
    let views =
        |state: &GameState| crate::game::derived_views::derive_views(state, Some(PlayerId(2)));

    // Reach: without the obligation the request is accepted and not refused.
    assert!(views(&state).pass_destination.is_some());
    assert_eq!(views(&state).auto_pass_refusal, None);
    assert!(apply(&mut state.clone(), PlayerId(2), arm_end_of_turn()).is_ok());

    state.precast_shortcut_runtime.must_diverge = Some(PlayerId(1));
    assert_eq!(
        views(&state).auto_pass_refusal,
        Some(AutoPassRefusal::ShortenedShortcut)
    );
    assert!(matches!(
        apply(&mut state.clone(), PlayerId(2), arm_end_of_turn()),
        Err(EngineError::ActionNotAllowed(_))
    ));
    // A viewer who may not answer this window (P3, with P2 in control) is refused
    // nothing here, although the request would resolve to the obliged holder.
    assert_eq!(
        crate::game::derived_views::derive_views(&state, Some(PlayerId(3))).auto_pass_refusal,
        None
    );
}

/// CR 805.5a + CR 805.5b: a teammate who already passed has no manual pass left,
/// but may still arm the end-of-turn auto-pass for their own seat even while the
/// new holder is obliged to act, on a Two-Headed Giant team turn and on the
/// Archenemy heroes' turn.
#[test]
fn a_teammate_who_already_passed_is_not_refused_pass_turn() {
    use crate::types::format::FormatConfig;
    for (config, active, mate) in [
        (FormatConfig::two_headed_giant(), PlayerId(0), PlayerId(1)),
        (FormatConfig::archenemy(), PlayerId(1), PlayerId(2)),
    ] {
        let mut state = GameState::new(config, 4, 42);
        state.turn_number = 2;
        state.phase = Phase::PreCombatMain;
        state.active_player = active;
        state.priority_player = active;
        state.waiting_for = WaitingFor::Priority { player: active };
        apply(&mut state, active, GameAction::PassPriority).expect("the seat passes");
        assert!(state.priority_passes.contains(&active), "reach: {mate:?}");
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: mate });
        state.precast_shortcut_runtime.must_diverge = Some(mate);
        assert_eq!(
            crate::game::derived_views::derive_views(&state, Some(mate)).auto_pass_refusal,
            Some(AutoPassRefusal::ShortenedShortcut),
            "the obliged holder is refused"
        );

        let views = crate::game::derived_views::derive_views(&state, Some(active));
        assert_eq!(views.pass_destination, None, "no manual pass is left");
        assert_eq!(views.auto_pass_refusal, None);
        let holder = state.waiting_for.clone();
        apply(&mut state, active, arm_end_of_turn()).expect("the preference is stored");
        assert!(state.auto_pass.contains_key(&active));
        assert_eq!(state.waiting_for, holder, "arming passes nothing");
    }
}

/// A record that has passed one opposing trigger, for the resets below.
fn state_with_a_passed_trigger(state: &mut GameState) {
    store_direct_auto_pass_request(
        state,
        PlayerId(0),
        unless_response(TurnBoundary::EndOfCurrentTurn),
    );
    state
        .pass_turn_shortcuts
        .get_mut(&PlayerId(0))
        .expect("reach guard: the armed request left a record")
        .passed_triggers
        .push(crate::types::game_state::PassedTrigger {
            controller: PlayerId(1),
            source_name: "Soul Warden".to_string(),
            description: None,
            later_from: 1,
            rounds: 1,
        });
}

fn passed_triggers(state: &GameState) -> usize {
    state.pass_turn_shortcuts[&PlayerId(0)]
        .passed_triggers
        .len()
}

/// A new step starts the engine's view of a chain afresh.
#[test]
fn pass_turn_a_new_step_forgets_the_passed_triggers() {
    let mut state = pass_turn_state(&[(0, PriorityPassingMode::SkipLowUseWindows)]);
    state_with_a_passed_trigger(&mut state);
    assert_eq!(passed_triggers(&state), 1, "reach guard");

    crate::game::turns::record_step_begin(&mut state, Phase::BeginCombat);

    assert_eq!(passed_triggers(&state), 0);
}

/// So does a land another player chooses to play.
#[test]
fn pass_turn_a_land_play_forgets_the_passed_triggers() {
    use crate::database::card_db::CardDatabase;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;

    let db = CardDatabase::from_integration_fixture_cached().expect("fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let plains = scenario.add_real_card(P1, "Plains", Zone::Hand, &db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state
        .priority_passing_modes
        .insert(P0, PriorityPassingMode::SkipLowUseWindows);
    state_with_a_passed_trigger(state);
    let card_id = state.objects[&plains].card_id;

    apply(
        state,
        P1,
        GameAction::PlayLand {
            object_id: plains,
            card_id,
        },
    )
    .expect("P1 plays a land");

    assert_eq!(passed_triggers(state), 0);
}
