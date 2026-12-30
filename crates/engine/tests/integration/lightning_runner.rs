//! CR 508.3a + CR 118.12: each attack offers a new payment during resolution.

use crate::support::{restore, save, shared_card_db};
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn board(energy: u32) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(
        P0,
        "Lightning Runner",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let witness = scenario.add_vanilla(P0, 3, 3);
    let mut runner = scenario.build();
    runner.state_mut().players[0].energy = energy;
    runner.state_mut().objects.get_mut(&witness).unwrap().tapped = true;
    runner.advance_to_combat();
    (runner, attacker, witness)
}

fn assert_payment(runner: &GameRunner, attacker: ObjectId, energy: u32) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == attacker
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[0].energy, energy);
}

fn attack(runner: &mut GameRunner, attacker: ObjectId, energy: u32) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    runner.advance_until_stack_empty();
    assert_payment(runner, attacker, energy);
    // CR 508.1f: declaring the attacker tapped it before the choice.
    assert!(runner.state().objects[&attacker].tapped);
}

fn decide(runner: &mut GameRunner, accept: bool) {
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .unwrap();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// CR 500.8 + CR 506.1: check the very next step after end of combat.
fn finish_combat(runner: &mut GameRunner, next: Phase) {
    // P1 has no creatures, so there is no blocker declaration.
    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    let mut events = runner.pass_holding_team().unwrap();
    events.extend(runner.pass_holding_team().unwrap());
    let entered: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PhaseChanged { phase } => Some(*phase),
            _ => None,
        })
        .collect();
    assert_eq!(entered, [next]);
    assert_eq!(runner.state().phase, next);
    assert!(runner.state().extra_phases.is_empty());
}

// CR 107.14 + CR 701.26b: paying eight untaps even the nonattacker.
#[test]
fn paid_attack_restores_and_grants_one_more_attack() {
    let (mut runner, attacker, witness) = board(6);
    attack(&mut runner, attacker, 8);
    assert!(runner.state().objects[&witness].tapped);
    let mut runner = GameRunner::from_state(restore(&save(&runner)).unwrap());
    assert_payment(&runner, attacker, 8);
    decide(&mut runner, true);
    assert_eq!(runner.state().players[0].energy, 0);
    for id in [attacker, witness] {
        assert!(!runner.state().objects[&id].tapped);
    }
    assert_eq!(runner.state().extra_phases.len(), 1);
    finish_combat(&mut runner, Phase::BeginCombat);

    runner.pass_both_players();
    attack(&mut runner, attacker, 2);
    decide(&mut runner, true);
    assert_eq!(runner.state().players[0].energy, 2);
    assert!(runner.state().objects[&attacker].tapped);
    finish_combat(&mut runner, Phase::PostCombatMain);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        2
    );
}

// CR 118.3 + CR 118.12: neither a failed payment nor a decline buys either effect.
#[test]
fn declined_or_unaffordable_payment_keeps_energy_and_skips_both_effects() {
    for (initial, accept) in [(6, false), (0, true)] {
        let (mut runner, attacker, witness) = board(initial);
        attack(&mut runner, attacker, initial + 2);
        decide(&mut runner, accept);
        for id in [attacker, witness] {
            assert!(runner.state().objects[&id].tapped);
        }
        assert!(runner.state().extra_phases.is_empty());
        finish_combat(&mut runner, Phase::PostCombatMain);
        assert_eq!(runner.state().players[0].energy, initial + 2);
    }
}
