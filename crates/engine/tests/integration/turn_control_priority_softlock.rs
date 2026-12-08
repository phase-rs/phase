//! Regressions: priority passing and interactive choices under turn control.
//!
//! CR 723 ("Controlling Another Player", e.g. Mindslaver) makes one player the
//! decision-maker for another's turn: per CR 723.5 the controller makes the
//! controlled player's choices, and per CR 723.8 still makes their own. The
//! engine models this by re-deriving `priority_player` (the *authorized
//! submitter*) from `waiting_for`, so during the controlled player's turn it
//! collapses onto the controller for BOTH seats.
//!
//! The bug: `handle_priority_pass` recorded the consecutive-pass set keyed on
//! `priority_player` (the submitter). Under turn-control that value never
//! changed between seats, so `priority_passes` could never reach all players —
//! CR 117.4's "all players pass in succession" was never satisfied, the stack
//! never resolved, and the phase never advanced. The game hung forever.
//!
//! Reproduced from a real Commander game (turn 23) where P0 cast Mindslaver to
//! control P1's turn; every PassPriority returned `Priority { player: P1 }` with
//! the stack frozen.

use engine::game::engine::{
    apply, apply_as_current, apply_interaction_for_simulation, EngineError,
};
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// With an empty stack, two consecutive passes (the controlled seat, then the
/// controller's own seat) must complete the round and advance the phase — not
/// loop on the controlled player's priority.
#[test]
fn turn_control_empty_stack_priority_advances_phase() {
    let mut runner = {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.build()
    };
    {
        let state = runner.state_mut();
        // CR 723: P0 controls P1's turn.
        state.active_player = P1;
        state.turn_decision_controller = Some(P0);
        state.priority_passes.clear();
        // P1 holds priority; sync re-derives priority_player to the submitter (P0).
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P1 });
    }
    assert_eq!(runner.state().phase, Phase::PreCombatMain);

    // First pass is the controlled seat (P1, submitted by P0). Priority must
    // move to the other seat, not stay on P1.
    apply_as_current(runner.state_mut(), GameAction::PassPriority).unwrap();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "after the controlled seat passes, priority must move to P0's seat, got {:?}",
        runner.state().waiting_for
    );

    // Second pass completes the round; the empty-stack phase must advance.
    apply_as_current(runner.state_mut(), GameAction::PassPriority).unwrap();
    assert_ne!(
        runner.state().phase,
        Phase::PreCombatMain,
        "two passes under turn-control must advance the phase, not soft-lock"
    );
}

const P2: PlayerId = PlayerId(2);

struct AuraHostChoice {
    runner: GameRunner,
    copy: ObjectId,
    confiscate: ObjectId,
    curse: ObjectId,
    island: ObjectId,
}

impl AuraHostChoice {
    fn assert_prompt(&self) {
        let state = self.runner.state();
        let WaitingFor::ReturnAsAuraTarget {
            player,
            source_id,
            returned_id,
            legal_targets,
            pending_effect,
        } = &state.waiting_for
        else {
            panic!("expected the entering Confiscate copy's host prompt");
        };
        // CR 303.4f + CR 723.3: host choice does not change the entrant's controller.
        assert_eq!(*player, P1);
        assert_eq!(*source_id, self.copy);
        assert_eq!(*returned_id, self.copy);
        assert_eq!(pending_effect.controller, P1);
        assert_eq!(pending_effect.source_id, self.copy);
        assert!(legal_targets.contains(&TargetRef::Object(self.curse)));
        assert!(legal_targets.contains(&TargetRef::Object(self.island)));
        assert!(!legal_targets.contains(&TargetRef::Player(P0)));
        assert_eq!(state.objects[&self.copy].name, "Confiscate");
        assert_eq!(state.objects[&self.copy].controller, P1);
        assert_eq!(state.objects[&self.copy].attached_to, None);
        self.assert_existing_attachments(state);
    }

    fn assert_existing_attachments(&self, state: &GameState) {
        assert_eq!(
            state.objects[&self.confiscate].attached_to,
            Some(AttachTarget::Object(self.island))
        );
        assert_eq!(
            state.objects[&self.curse].attached_to,
            Some(AttachTarget::Player(P0))
        );
        assert_eq!(state.objects[&self.curse].controller, P1);
    }

    fn assert_settled(&self, state: &GameState) {
        // CR 707.5 + CR 303.4f: the entrant is the Confiscate copy attached to Curse.
        let copy = &state.objects[&self.copy];
        assert_eq!(copy.zone, Zone::Battlefield);
        assert_eq!(copy.name, "Confiscate");
        assert_eq!(copy.attached_to, Some(AttachTarget::Object(self.curse)));
        // CR 723.3: controlling P1's decisions does not give P0 P1's Aura or its host.
        assert_eq!(copy.owner, P1);
        assert_eq!(copy.controller, P1);
        self.assert_existing_attachments(state);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            state.stack.is_empty(),
            "the paused spell must finish resolving"
        );
    }

    fn choose_curse(&mut self, actor: PlayerId) {
        apply(
            self.runner.state_mut(),
            actor,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(self.curse)),
            },
        )
        .expect("the authorized player can choose the legal Curse host");
        self.assert_settled(self.runner.state());
    }
}

fn tap_aura_fixture_lands(runner: &mut GameRunner, actor: PlayerId, lands: &[ObjectId]) {
    // CR 601.2h + CR 723.5a: pay costs with the spell/ability controller's own lands.
    for &source_id in lands {
        apply(
            runner.state_mut(),
            actor,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("activate a basic land's mana ability");
    }
}

fn aura_host_choice(turn_controller: Option<PlayerId>) -> AuraHostChoice {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let curse = scenario.add_real_card(P1, "Curse of Opulence", Zone::Hand, db);
    let confiscate = scenario.add_real_card(P1, "Confiscate", Zone::Hand, db);
    let copy = scenario.add_real_card(P1, "Copy Enchantment", Zone::Hand, db);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let p0_lands: Vec<_> = (0..4)
        .map(|_| scenario.add_real_card(P0, "Plains", Zone::Battlefield, db))
        .collect();
    let mountain = scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    let p1_islands: Vec<_> = (0..6)
        .map(|_| scenario.add_real_card(P1, "Island", Zone::Battlefield, db))
        .collect();
    let island = scenario.add_real_card(P2, "Island", Zone::Battlefield, db);
    for player in [P0, P1, P2] {
        for _ in 0..8 {
            scenario.add_real_card(player, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    assert!(!runner.state().debug_mode);

    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    tap_aura_fixture_lands(&mut runner, P1, &[mountain]);
    runner.cast(curse).target_player(P0).resolve();
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P0))
    );
    tap_aura_fixture_lands(&mut runner, P1, &p1_islands);
    runner.cast(confiscate).target_object(island).resolve();
    assert_eq!(
        runner.state().objects[&confiscate].attached_to,
        Some(AttachTarget::Object(island))
    );

    // Advance through P2 and P0 rather than installing a turn-control latch or prompt.
    for next_player in [P2, P0] {
        runner.advance_to_end_step();
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, next_player);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
    }
    if let Some(actor) = turn_controller {
        assert_eq!(actor, P0);
        tap_aura_fixture_lands(&mut runner, actor, &p0_lands);
        runner.activate(mindslaver, 0).target_player(P1).resolve();
        assert_eq!(runner.state().objects[&mindslaver].zone, Zone::Graveyard);
    }
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().turn_decision_controller, turn_controller);
    let actor = turn_controller.unwrap_or(P1);
    tap_aura_fixture_lands(&mut runner, actor, &p1_islands[..3]);
    runner.cast(copy).commit().stop_at_optional().resolve();

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("Copy Enchantment must offer its optional copy replacement");
    };
    assert_eq!(*player, P1);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == copy)
        .expect("the entrant's own copy replacement is offered");
    apply(
        runner.state_mut(),
        actor,
        GameAction::ChooseReplacement { index },
    )
    .expect("accept Copy Enchantment's optional entry replacement");
    let WaitingFor::CopyTargetChoice {
        player,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("the accepted copy replacement must ask for its source");
    };
    assert_eq!(*player, P1);
    assert_eq!(*source_id, copy);
    assert!(valid_targets.contains(&confiscate));
    assert!(valid_targets.contains(&curse));
    apply(
        runner.state_mut(),
        actor,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(confiscate)),
        },
    )
    .expect("choose the original Confiscate, not Curse, as the copy source");
    let fixture = AuraHostChoice {
        runner,
        copy,
        confiscate,
        curse,
        island,
    };
    fixture.assert_prompt();
    fixture
}

#[test]
fn mindslaver_controller_attaches_copy_enchantment_to_player_attached_curse() {
    let mut fixture = aura_host_choice(Some(P0));
    // CR 723.5: AI candidates carry the submitter separately from the semantic owner.
    let candidates = engine::ai_support::validated_candidate_actions(fixture.runner.state());
    let host = candidates
        .iter()
        .find(|candidate| {
            matches!(
                &candidate.action,
                GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                    if *id == fixture.curse
            )
        })
        .expect("the validated AI candidates must include the legal Curse host");
    assert_eq!(host.metadata.actor, Some(P0));
    assert_eq!(host.metadata.semantic_owner, Some(P1));
    let mut simulation = fixture.runner.state().clone();
    apply_interaction_for_simulation(
        &mut simulation,
        host.metadata.actor.unwrap(),
        host.metadata.semantic_owner.unwrap(),
        host.action.clone(),
    )
    .expect("the split-boundary AI legality simulation accepts the legal host");
    fixture.assert_settled(&simulation);
    fixture.choose_curse(P0);
}

#[test]
fn aura_host_choice_rejects_non_submitters_before_accepting_the_controller() {
    let mut fixture = aura_host_choice(Some(P0));
    let prompt = fixture.runner.state().waiting_for.clone();
    for actor in [P1, P2] {
        assert!(matches!(
            apply(
                fixture.runner.state_mut(),
                actor,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(fixture.curse)),
                },
            ),
            Err(EngineError::WrongPlayer)
        ));
        assert_eq!(fixture.runner.state().waiting_for, prompt);
        fixture.assert_prompt();
    }
    fixture.choose_curse(P0);
}

#[test]
fn uncontrolled_player_settles_the_same_aura_host_choice() {
    let mut fixture = aura_host_choice(None);
    let prompt = fixture.runner.state().waiting_for.clone();
    assert!(matches!(
        apply(
            fixture.runner.state_mut(),
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(fixture.curse)),
            },
        ),
        Err(EngineError::WrongPlayer)
    ));
    assert_eq!(fixture.runner.state().waiting_for, prompt);
    fixture.assert_prompt();
    fixture.choose_curse(P1);
}

#[test]
fn aura_host_choice_rejects_missing_or_illegal_hosts_without_consuming_the_prompt() {
    let mut fixture = aura_host_choice(Some(P0));
    let prompt = fixture.runner.state().waiting_for.clone();
    for target in [None, Some(TargetRef::Player(P0))] {
        fixture.assert_prompt();
        // CR 303.4f: admission of P0's decision never waives Confiscate's enchant ability.
        assert!(matches!(
            apply(
                fixture.runner.state_mut(),
                P0,
                GameAction::ChooseTarget { target },
            ),
            Err(EngineError::InvalidAction(_))
        ));
        assert_eq!(fixture.runner.state().waiting_for, prompt);
        fixture.assert_prompt();
    }
    fixture.choose_curse(P0);
}
