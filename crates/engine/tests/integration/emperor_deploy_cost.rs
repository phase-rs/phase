//! F2: Deploy Creatures prices its granted ability through the
//! activation-cost authority (CR 602.2b + CR 601.2f). Under Suppression
//! Field's `{2}` increase, a general with no mana cannot deploy, and a
//! general with mana pays exactly `{2}` from the pool before the creature
//! taps.

use engine::game::range;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SUPPRESSION_FIELD: &str =
    "Activated abilities cost {2} more to activate unless they're mana abilities.";

fn colorless_pool(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

/// Emperor table with P0's general holding untapped Bears and a global
/// Suppression Field. P1 is P0's emperor (adjacent, in range).
fn emperor_deploy_setup(with_mana: bool) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::emperor(), 6, 4242);
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_enchantment_from_oracle(PlayerId(3), "Suppression Field", SUPPRESSION_FIELD);
    if with_mana {
        scenario.with_mana_pool(P0, colorless_pool(2));
    }
    let mut runner = scenario.build();
    // Real range determination (CR 801.2c): the general reaches the emperor.
    let snapshot = range::snapshot(runner.state());
    runner.state_mut().range_snapshot = snapshot;
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: P0's main phase is when Deploy is legal"
    );
    (runner, bears)
}

fn pool_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .mana_pool
        .units()
        .count()
}

fn settle_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while the Deploy ability resolves");
    }
    assert!(
        runner.state().stack.is_empty(),
        "the Deploy ability resolved"
    );
}

// F2 refuse leg: zero mana under Suppression Field — the action errors at
// pricing and the creature stays untapped.
#[test]
fn deploy_refuses_without_mana_under_suppression_field() {
    let (mut runner, bears) = emperor_deploy_setup(false);
    let err = runner
        .act(GameAction::DeployCreature {
            creature: bears,
            recipient: P1,
        })
        .expect_err("Deploy with no mana under Suppression Field must refuse");
    assert!(
        format!("{err:?}").contains("additional mana cost"),
        "the refusal comes from pricing, not an earlier gate: {err:?}"
    );
    assert!(
        !runner.state().objects[&bears].tapped,
        "a refused Deploy leaves the creature untapped (CR 601.2h: no partial payments)"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "nothing reached the stack"
    );
}

// F2 collect leg: exactly {2} leaves the pool, the creature taps, and the
// ability resolves into P1's control.
#[test]
fn deploy_collects_increase_under_suppression_field() {
    let (mut runner, bears) = emperor_deploy_setup(true);
    assert_eq!(pool_size(&runner, P0), 2);
    runner
        .act(GameAction::DeployCreature {
            creature: bears,
            recipient: P1,
        })
        .expect("payable Deploy reaches the stack");
    assert_eq!(
        pool_size(&runner, P0),
        0,
        "exactly {{2}} is collected from the pool"
    );
    assert!(
        runner.state().objects[&bears].tapped,
        "the granted {{T}} is paid"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the Deploy ability is on the stack"
    );
    settle_stack(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].controller,
        P1,
        "P1 gains control when the priced Deploy resolves"
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "the deployed creature stays on the battlefield"
    );
}
