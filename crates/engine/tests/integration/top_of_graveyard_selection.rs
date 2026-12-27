//! "The top creature card of your graveyard" names one object: CR 404.2 keeps
//! the graveyard an ordered pile, and only the creature card nearest the top
//! qualifies.
//!
//! Each graveyard is staged bottom to top, with a creature card buried under the
//! one that must be returned, so a selector that offers any creature card fails.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SHALLOW_GRAVE: &str = "Return the top creature card of your graveyard to the battlefield. That creature gains haste until end of turn. Exile it at the beginning of the next end step.";
const MISTMOON_GRIFFIN: &str = "Flying\nWhen this creature dies, exile it, then return the top creature card of your graveyard to the battlefield.";
const TERMINATE: &str = "Destroy target creature. It can't be regenerated.";
const COFFIN_PURGE: &str = "Exile target card from a graveyard.\nFlashback {B} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

struct ShallowGraveBoard {
    runner: GameRunner,
    grave: ObjectId,
    terminate: ObjectId,
    buried: ObjectId,
    topmost: ObjectId,
    land: ObjectId,
    theirs: ObjectId,
}

/// Staged after combat, so the hasty creature raises no attack declaration on the
/// way to the end step.
fn shallow_grave_board() -> ShallowGraveBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let grave = scenario
        .add_spell_to_hand_from_oracle(P0, "Shallow Grave", true, SHALLOW_GRAVE)
        .id();
    let terminate = scenario
        .add_spell_to_hand_from_oracle(P0, "Terminate", true, TERMINATE)
        .id();
    let buried = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let topmost = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let land = scenario.add_land_to_graveyard(P0, "Wastes").id();
    let theirs = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    ShallowGraveBoard {
        runner: scenario.build(),
        grave,
        terminate,
        buried,
        topmost,
        land,
        theirs,
    }
}

fn reach_end_step(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
}

#[test]
fn return_takes_the_topmost_creature_card_past_a_noncreature() {
    let mut board = shallow_grave_board();

    let outcome = board.runner.cast(board.grave).resolve();

    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_zone(&[board.topmost], Zone::Battlefield);
    assert!(outcome.state().objects[&board.topmost].has_keyword(&Keyword::Haste));
    outcome.assert_zone(&[board.buried, board.land, board.theirs], Zone::Graveyard);
}

/// CR 603.7c: the delayed trigger follows the returned object only.
#[test]
fn returned_creature_is_exiled_at_the_end_step() {
    let mut board = shallow_grave_board();
    board.runner.cast(board.grave).resolve();
    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Battlefield);

    reach_end_step(&mut board.runner);

    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Exile);
    assert_eq!(zone_of(&board.runner, board.buried), Zone::Graveyard);
}

#[test]
fn returned_creature_that_died_stays_in_the_graveyard() {
    let mut board = shallow_grave_board();
    board.runner.cast(board.grave).resolve();
    board
        .runner
        .cast(board.terminate)
        .target_object(board.topmost)
        .resolve();
    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Graveyard);

    reach_end_step(&mut board.runner);

    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Graveyard);
}

#[test]
fn nothing_moves_without_a_creature_card_in_your_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let grave = scenario
        .add_spell_to_hand_from_oracle(P0, "Shallow Grave", true, SHALLOW_GRAVE)
        .id();
    let land = scenario.add_land_to_graveyard(P0, "Wastes").id();
    let theirs = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let mut runner = scenario.build();

    runner.cast(grave).resolve();
    assert_eq!(zone_of(&runner, grave), Zone::Graveyard);
    reach_end_step(&mut runner);

    for object in [grave, land, theirs] {
        assert_eq!(zone_of(&runner, object), Zone::Graveyard);
    }
}

struct GriffinBoard {
    runner: GameRunner,
    griffin: ObjectId,
    terminate: ObjectId,
    purge: ObjectId,
    buried: ObjectId,
    topmost: ObjectId,
    theirs: ObjectId,
}

/// Mistmoon Griffin under P0's control, owned by `owner`.
fn griffin_board(owner: engine::types::player::PlayerId) -> GriffinBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let griffin = scenario
        .add_creature_from_oracle(owner, "Mistmoon Griffin", 2, 2, MISTMOON_GRIFFIN)
        .controlled_by(P0)
        .id();
    let terminate = scenario
        .add_spell_to_hand_from_oracle(P0, "Terminate", true, TERMINATE)
        .id();
    let purge = scenario
        .add_spell_to_hand_from_oracle(P0, "Coffin Purge", true, COFFIN_PURGE)
        .id();
    let buried = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let topmost = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let theirs = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    GriffinBoard {
        runner: scenario.build(),
        griffin,
        terminate,
        purge,
        buried,
        topmost,
        theirs,
    }
}

fn assert_griffin_traded_for_your_topmost(board: &GriffinBoard) {
    assert_eq!(zone_of(&board.runner, board.griffin), Zone::Exile);
    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Battlefield);
    assert_eq!(zone_of(&board.runner, board.buried), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.theirs), Zone::Graveyard);
}

#[test]
fn griffin_exiles_itself_then_returns_your_topmost_creature_card() {
    // Owned by P1, it goes to P1's graveyard; "your" is still its controller.
    for owner in [P0, P1] {
        let mut board = griffin_board(owner);

        board
            .runner
            .cast(board.terminate)
            .target_object(board.griffin)
            .resolve();
        board.runner.advance_until_stack_empty();

        assert_griffin_traded_for_your_topmost(&board);
    }
}

/// Ruling: the card still returns if the Griffin has left the graveyard.
#[test]
fn griffin_returns_the_card_after_leaving_the_graveyard() {
    let mut board = griffin_board(P0);
    board
        .runner
        .cast(board.terminate)
        .target_object(board.griffin)
        .commit();
    board.runner.pass_both_players();
    assert_eq!(zone_of(&board.runner, board.griffin), Zone::Graveyard);
    assert_eq!(board.runner.state().stack.len(), 1);

    board
        .runner
        .cast(board.purge)
        .target_object(board.griffin)
        .commit();
    board.runner.pass_both_players();
    assert_eq!(zone_of(&board.runner, board.griffin), Zone::Exile);
    assert_eq!(zone_of(&board.runner, board.topmost), Zone::Graveyard);

    board.runner.advance_until_stack_empty();

    assert_griffin_traded_for_your_topmost(&board);
}
