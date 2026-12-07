//! CR 115.7d + CR 115.7e: when Redirect chooses new targets, the declaration's
//! group restriction (`target_constraints`) is judged over the final target
//! set — but a target the player leaves unchanged may stay "even if those
//! targets would be illegal", so an unchanged target that is already illegal
//! does not block a legal change to another position.
//!
//! Cards (Oracle text):
//!   * Decompose — "Exile up to three target cards from a single graveyard."
//!   * Noxious Revival — "({G/P} can be paid with either {G} or 2 life.)\nPut
//!     target card from a graveyard on top of its owner's library."
//!   * Redirect — "You may choose new targets for target spell."
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DECOMPOSE: &str = "Exile up to three target cards from a single graveyard.";
const NOXIOUS_REVIVAL: &str = "({G/P} can be paid with either {G} or 2 life.)\nPut target card from a graveyard on top of its owner's library.";
const REDIRECT: &str = "You may choose new targets for target spell.";

fn decompose_targets(runner: &GameRunner, decompose: ObjectId) -> Vec<TargetRef> {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .expect("Decompose on the stack")
        .targets
        .clone()
}

#[test]
fn redirect_keeps_an_already_illegal_target_while_changing_another() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 library card"]);
    let cub_1 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 1", 2, 2)
        .id();
    let cub_2 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 2", 2, 2)
        .id();
    let cub_3 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 3", 2, 2)
        .id();
    let decompose = scenario
        .add_spell_to_hand_from_oracle(P0, "Decompose", false, DECOMPOSE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let revival = scenario
        .add_spell_to_hand_from_oracle(P1, "Noxious Revival", true, NOXIOUS_REVIVAL)
        .with_mana_cost(ManaCost::zero())
        .id();
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P1, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(decompose)
        .target_objects(&[cub_1, cub_2])
        .commit();
    assert_eq!(
        decompose_targets(&runner, decompose),
        vec![TargetRef::Object(cub_1), TargetRef::Object(cub_2)]
    );
    let announced_pin = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .and_then(|ability| ability.target_pin_at(0))
        .expect("the first target is pinned to its announced incarnation");

    // P1 puts the first Bear Cub on top of P0's library: that target is now
    // illegal (CR 608.2b — it left the graveyard).
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1's response");
    runner.cast(revival).target_objects(&[cub_1]).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&cub_1].zone, Zone::Library);
    assert_eq!(runner.state().stack.len(), 1, "only Decompose remains");

    // P1 Redirects Decompose: keep the first (now illegal) target, replace the
    // second with the third Bear Cub from the same graveyard.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1's Redirect");
    runner.cast(redirect).target_objects(&[decompose]).commit();
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Redirect's option");
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Redirect wait state: {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        current_targets, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Redirect must present the retarget choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        current_targets,
        &vec![TargetRef::Object(cub_1), TargetRef::Object(cub_2)]
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(cub_3))],
        })
        .expect("CR 115.7d: an unchanged illegal target may stay while another changes");

    let ability = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .expect("Decompose on the stack")
        .clone();
    assert_eq!(
        ability.targets,
        vec![TargetRef::Object(cub_1), TargetRef::Object(cub_3)]
    );
    assert_eq!(
        ability.target_pin_at(0),
        Some(announced_pin),
        "the kept position retains its announced occurrence"
    );

    // Decompose resolves: the kept target is illegal (a new object in the
    // library, CR 400.7) and is not exiled; the new target is.
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&cub_1].zone, Zone::Library);
    assert_eq!(runner.state().objects[&cub_2].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&cub_3].zone, Zone::Exile);
}
