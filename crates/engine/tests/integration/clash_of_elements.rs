//! Clash of Elements (FRA) — "Choose target nonland permanent. Its owner may
//! put it on top of their library. If they do, Clash of Elements deals 2
//! damage to them. If they didn't put the card on top of their library, they
//! put it on the bottom."
//!
//! CR 108.3 + CR 608.2d: the targeted permanent's OWNER announces the optional
//! top-of-library move and takes the 2 damage when they accept. CR 608.2c:
//! the decline branch puts the card on the bottom only when the optional move
//! was not performed.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CLASH_ORACLE: &str = "Choose target nonland permanent. Its owner may put it on top of their library. If they do, Clash of Elements deals 2 damage to them. If they didn't put the card on top of their library, they put it on the bottom.";

struct ClashBoard {
    runner: GameRunner,
    clash: ObjectId,
    target: ObjectId,
    old_top: ObjectId,
    old_bottom: ObjectId,
}

fn clash_board() -> ClashBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let old_bottom = scenario.add_card_to_library_top(P1, "Old Bottom");
    let old_top = scenario.add_card_to_library_top(P1, "Old Top");
    let clash = scenario
        .add_spell_to_hand_from_oracle(P0, "Clash of Elements", true, CLASH_ORACLE)
        .id();
    // CR 108.3: keep the permanent's owner (P1) distinct from its controller
    // (P0, the spell's controller) so the test discriminates the owner choice
    // and damage recipient from a controller-based or caster-based binding.
    let target = scenario
        .add_creature_from_oracle(P1, "Target Bear", 2, 2, "")
        .controlled_by(P0)
        .id();
    ClashBoard {
        runner: scenario.build(),
        clash,
        target,
        old_top,
        old_bottom,
    }
}

fn library(
    state: &engine::types::game_state::GameState,
    player: engine::types::player::PlayerId,
) -> Vec<ObjectId> {
    state.players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn answer_owner_choice(board: ClashBoard, accept: bool) -> GameRunner {
    let ClashBoard {
        mut runner,
        clash,
        target,
        ..
    } = board;
    let outcome = runner
        .cast(clash)
        .target_objects(&[target])
        .commit()
        .stop_at_optional()
        .resolve();
    let WaitingFor::OptionalEffectChoice { player, .. } = outcome.final_waiting_for() else {
        panic!(
            "Clash of Elements must pause for its owner's optional choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(
        *player, P1,
        "CR 108.3 + CR 608.2d: the targeted permanent's owner chooses, not the spell's controller"
    );
    drop(outcome);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the targeted permanent's owner must be able to answer the optional move");
    runner
}

#[test]
fn clash_owner_accepting_puts_target_on_top_and_takes_two_damage() {
    let board = clash_board();
    let target = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let runner = answer_owner_choice(board, true);

    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Library,
        "accepting the optional move must put the permanent into its owner's library"
    );
    assert_eq!(
        library(runner.state(), P1),
        vec![target, old_top, old_bottom],
        "the accepted placement goes on top of the owner's library"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        18,
        "CR 120.1: Clash of Elements deals 2 damage to the targeted permanent's owner"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        20,
        "the spell's controller must not take the owner's damage"
    );
    assert!(runner.state().stack.is_empty());
}

#[test]
fn clash_owner_declining_puts_target_on_bottom_without_damage() {
    let board = clash_board();
    let target = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let runner = answer_owner_choice(board, false);

    assert_eq!(
        library(runner.state(), P1),
        vec![old_top, old_bottom, target],
        "declining the optional top move must put the permanent on the bottom"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        20,
        "the decline branch must not deal damage"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        20,
        "the decline branch must not deal damage to the controller"
    );
    assert_eq!(runner.state().objects[&target].zone, Zone::Library);
    assert!(runner.state().stack.is_empty());
}
