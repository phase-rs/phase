//! phase-rs/phase#964: Pest Rescuer's Pest token gains its controller life when
//! it dies. "At the beginning of each upkeep, if you don't control a Pest
//! creature token, create a 1/1 black and green Pest creature token with "When
//! this token dies, you gain 1 life."" and "If you would gain life, you gain
//! that much life plus 1 instead." — so if the death trigger's controller
//! controls Pest Rescuer when the trigger resolves, that player gains 2 life
//! (CR 603.6c leaves-the-battlefield trigger, CR 109.5 "you", CR 614.1a
//! replacement).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const PEST_RESCUER: &str = "At the beginning of each upkeep, if you don't control a Pest creature token, create a 1/1 black and green Pest creature token with \"When this token dies, you gain 1 life.\"\nIf you would gain life, you gain that much life plus 1 instead.";

fn pests(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Pest Token")
        .collect()
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the stack did not empty at priority: {:?}",
        runner.state().waiting_for
    );
}

/// The Pest from Pest Rescuer's upkeep trigger, destroyed by Murder.
#[test]
fn a_pest_rescuer_pest_gains_two_life_when_it_dies() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario.add_creature_from_oracle(P0, "Pest Rescuer", 2, 2, PEST_RESCUER);
    let murder = scenario.add_real_card(
        P0,
        "Murder",
        Zone::Hand,
        shared_card_db().expect("integration card fixture must load"),
    );
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    settle(&mut runner);
    let pest = *pests(&runner)
        .first()
        .expect("the upkeep trigger made a Pest");
    let life = runner.life(P0);
    // Murder costs {1}{B}{B}.
    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Black,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner.cast(murder).target_object(pest).resolve();
    settle(&mut runner);
    assert!(pests(&runner).is_empty(), "reach: the Pest died");
    assert_eq!(
        runner.life(P0),
        life + 2,
        "1 life, plus 1 from Pest Rescuer"
    );
}

/// The second report: the Pest dies in combat. On the opponent's turn the
/// upkeep trigger makes P0 a Pest, which blocks Grizzly Bears and dies.
#[test]
fn a_pest_rescuer_pest_blocking_and_dying_in_combat_gains_two_life() {
    let mut scenario = GameScenario::new();
    // From P0's end step the turn passes to P1, whose upkeep triggers Pest
    // Rescuer ("each upkeep") for P0.
    scenario.at_phase(Phase::End);
    scenario.add_creature_from_oracle(P0, "Pest Rescuer", 2, 2, PEST_RESCUER);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // P1 draws in its draw step (CR 704.5b: drawing from an empty library loses).
    scenario.add_card_to_library_top(P1, "Library Filler");
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1, "reach: P1's upkeep");
    settle(&mut runner);
    let pest = *pests(&runner)
        .first()
        .expect("the upkeep trigger made P0 a Pest on P1's turn");
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P0))])
        .expect("declare attackers");
    let declaring_blockers = |runner: &GameRunner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        )
    };
    for _ in 0..8 {
        if declaring_blockers(&runner) {
            break;
        }
        runner.pass_holding_team().expect("pass");
    }
    assert!(declaring_blockers(&runner), "reach: blocks are declared");
    runner
        .declare_blockers(&[(pest, bears)])
        .expect("the Pest blocks");
    let life = runner.life(P0);
    runner.combat_damage();
    settle(&mut runner);
    assert!(pests(&runner).is_empty(), "reach: the Pest died in combat");
    assert_eq!(
        runner.life(P0),
        life + 2,
        "1 life, plus 1 from Pest Rescuer"
    );
}
