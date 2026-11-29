//! phase-rs/phase#964: Pest Rescuer's Pest token gains its controller life when
//! it dies. "At the beginning of each upkeep, if you don't control a Pest
//! creature token, create a 1/1 black and green Pest creature token with "When
//! this token dies, you gain 1 life."" and "If you would gain life, you gain
//! that much life plus 1 instead." — so a Pest dying with Pest Rescuer on the
//! battlefield gains 2 life (CR 603.6c leaves-the-battlefield trigger, CR 614.1a
//! replacement).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;

const PEST_RESCUER: &str = "At the beginning of each upkeep, if you don't control a Pest creature token, create a 1/1 black and green Pest creature token with \"When this token dies, you gain 1 life.\"\nIf you would gain life, you gain that much life plus 1 instead.";
const MURDER: &str = "Destroy target creature.";

fn pests(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Pest")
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
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    settle(&mut runner);
    let pest = *pests(&runner)
        .first()
        .expect("the upkeep trigger made a Pest");
    let life = runner.life(P0);
    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::Black,
        ObjectId(0),
        false,
        vec![],
    ));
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
    scenario.at_phase(Phase::Untap);
    scenario.add_creature_from_oracle(P0, "Pest Rescuer", 2, 2, PEST_RESCUER);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // P1 draws in its draw step (CR 704.5b: drawing from an empty library loses).
    scenario.add_card_to_library_top(P1, "Library Filler");
    let mut runner = scenario.build();
    // P1's turn, from its untap step.
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_upkeep();
    settle(&mut runner);
    let pest = *pests(&runner)
        .first()
        .expect("the upkeep trigger made P0 a Pest on P1's turn");
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P0))])
        .expect("declare attackers");
    for _ in 0..8 {
        if runner.waiting_for_kind() == "DeclareBlockers" {
            break;
        }
        runner.pass_holding_team().expect("pass");
    }
    assert_eq!(
        runner.waiting_for_kind(),
        "DeclareBlockers",
        "reach: blocks are declared"
    );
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
