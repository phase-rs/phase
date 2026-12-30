//! "Exile target opponent's graveyard" targets one opponent (CR 115.1) and takes
//! only that player's graveyard. Release to Memory, Hedonist's Trove, Trash
//! Panda, Elspeth's Nightmare III, Disciple of Perdition, Assimilation Assessor.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

#[test]
fn release_to_memory_takes_only_the_targeted_graveyard() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken: Vec<_> = ["First", "Second"]
        .iter()
        .map(|name| scenario.add_creature_to_graveyard(P2, name, 1, 1).id())
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Release to Memory",
            true,
            "Exile target opponent's graveyard. For each creature card exiled this way, create a 1/1 colorless Spirit creature token.",
        )
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P2).resolve();

    outcome.assert_zone(&[spared], Zone::Graveyard);
    outcome.assert_zone(&taken, Zone::Exile);
    // One Spirit for each creature card taken, and none for the spared one.
    assert_eq!(outcome.state().battlefield.len(), 2);
}

#[test]
fn disciple_of_perdition_trigger_hits_only_the_targeted_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken = scenario.add_creature_to_graveyard(P2, "Taken", 1, 1).id();
    let disciple = scenario
        .add_creature(P0, "Disciple of Perdition", 3, 1)
        .from_oracle_text(
            "When this creature dies, choose one. If you have exactly 13 life, you may choose both instead.\n• You draw a card and you lose 1 life.\n• Exile target opponent's graveyard. That player loses 1 life.",
        )
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(murder).target_object(disciple).commit();
    let mut targeted = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![1] })
                    .expect("choose the graveyard mode");
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                assert!(!legal.contains(&TargetRef::Player(P0)), "{legal:?}");
                assert!(legal.contains(&TargetRef::Player(P1)), "{legal:?}");
                targeted = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P2)),
                    })
                    .expect("target the opponent");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_both_players();
            }
            _ => break,
        }
    }

    assert!(targeted, "the mode must ask for an opponent");
    let state = runner.state();
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.objects[&taken].zone, Zone::Exile);
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.players[2].life, 19);
}

/// The player is targeted even with nothing to exile, so "that player" still
/// names them (CR 608.2c).
#[test]
fn an_empty_targeted_graveyard_still_costs_that_player_the_life() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disciple of Perdition's mode",
            true,
            "Exile target opponent's graveyard. That player loses 1 life.",
        )
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P2).resolve();

    outcome.assert_zone(&[spared], Zone::Graveyard);
    outcome.assert_life_delta(P1, 0);
    outcome.assert_life_delta(P2, -1);
}

fn pass_until_stack_is_empty(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().stack.is_empty() {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// CR 607.2a: the attack trigger reads only the cards the enters trigger exiled,
/// so it can't reach a creature card in another opponent's graveyard.
#[test]
fn assimilation_assessor_exiles_and_assimilates_from_one_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken = scenario.add_creature_to_graveyard(P2, "Taken", 1, 1).id();
    let assessor = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Assimilation Assessor",
            3,
            3,
            "When this creature enters, exile target opponent's graveyard.\n\
             Whenever this creature attacks, assimilate a creature card exiled with it. (Put it \
             onto the battlefield under your control with a +1/+1 counter. It's a Borg artifact \
             creature and loses all other creature types.)",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(assessor).target_players(&[P2]).resolve();
    pass_until_stack_is_empty(&mut runner);
    assert_eq!(runner.state().objects[&spared].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&taken].zone, Zone::Exile);

    let turn = runner.state().turn_number;
    let attacker = runner.state_mut().objects.get_mut(&assessor).unwrap();
    attacker.summoning_sick = false;
    attacker.entered_battlefield_turn = Some(turn.saturating_sub(1));
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(assessor, AttackTarget::Player(P1))])
        .expect("declare the attacker");
    pass_until_stack_is_empty(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&taken].zone, Zone::Battlefield);
    assert_eq!(state.objects[&taken].controller, P0);
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
}
