//! Teferi, Temporal Pilgrim −12 (issue #9847): the targeted opponent, not
//! Teferi's controller, chooses the returned permanent (CR 608.2d), and that
//! opponent's remaining nonland permanents are shuffled away.

use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

const TEFERI: &str = "Whenever you draw a card, put a loyalty counter on Teferi.\n\
    [0]: Draw a card.\n\
    [−2]: Create a 2/2 blue Spirit creature token with vigilance and \"Whenever you draw a card, put a +1/+1 counter on this token.\"\n\
    [−12]: Target opponent chooses a permanent they control and returns it to its owner's hand. Then they shuffle each nonland permanent they control into its owner's library.";

struct Board {
    runner: GameRunner,
    /// Teferi's controller's creature.
    mine: ObjectId,
    /// The bystander opponent's creature.
    theirs_untargeted: ObjectId,
    chosen: ObjectId,
    other: ObjectId,
    land: ObjectId,
    /// Controlled by the targeted opponent, owned by Teferi's controller.
    borrowed: ObjectId,
}

/// Activate −12 targeting P1 in a three-player game and stop at the first
/// resolution prompt.
fn activate_minus_twelve() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let mine = scenario.add_creature(P0, "Mine", 2, 2).id();
    let chosen = scenario.add_creature(P1, "Chosen", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    let borrowed = scenario.add_creature(P0, "Borrowed", 2, 2).id();
    let land = scenario.add_basic_land(P1, engine::types::mana::ManaColor::Blue);
    let theirs_untargeted = scenario.add_creature(P2, "Bystander", 2, 2).id();
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&borrowed).unwrap();
        object.controller = P1;
        object.base_controller = Some(P1);
    }
    let outcome = runner.activate(teferi, 2).target_player(P1).resolve();
    drop(outcome);
    Board {
        runner,
        mine,
        theirs_untargeted,
        chosen,
        other,
        land,
        borrowed,
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

#[test]
fn targeted_opponent_chooses_the_returned_permanent_then_shuffles_the_rest() {
    let mut board = activate_minus_twelve();

    let WaitingFor::ChooseObjectsSelection {
        player,
        eligible,
        min,
        max,
        ..
    } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "the targeted opponent must be asked, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert_eq!((min, max), (1, Some(1)));
    let mut offered = eligible;
    offered.sort_by_key(|target| match target {
        TargetRef::Object(id) => id.0,
        TargetRef::Player(_) => u64::MAX,
    });
    let mut expected = vec![board.chosen, board.other, board.borrowed, board.land];
    expected.sort_by_key(|id| id.0);
    assert_eq!(
        offered,
        expected
            .into_iter()
            .map(TargetRef::Object)
            .collect::<Vec<_>>(),
        "only permanents the targeted opponent controls are offered"
    );

    board
        .runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(board.chosen)],
        })
        .expect("the opponent's choice is accepted");
    board.runner.advance_until_stack_empty();

    assert_eq!(zone(&board.runner, board.chosen), Zone::Hand);
    assert_eq!(zone(&board.runner, board.other), Zone::Library);
    assert_eq!(zone(&board.runner, board.borrowed), Zone::Library);
    assert!(
        board.runner.state().players[0]
            .library
            .contains(&board.borrowed),
        "a borrowed permanent goes to its owner's library"
    );
    assert!(board.runner.state().players[1]
        .library
        .contains(&board.other));
    assert_eq!(zone(&board.runner, board.land), Zone::Battlefield);
    assert_eq!(zone(&board.runner, board.mine), Zone::Battlefield);
    assert_eq!(
        zone(&board.runner, board.theirs_untargeted),
        Zone::Battlefield
    );
}

/// Returning a land leaves every nonland permanent to be shuffled away.
#[test]
fn returning_a_land_shuffles_every_nonland_permanent() {
    let mut board = activate_minus_twelve();
    board
        .runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(board.land)],
        })
        .expect("a land is a permanent");
    board.runner.advance_until_stack_empty();

    assert_eq!(zone(&board.runner, board.land), Zone::Hand);
    assert_eq!(zone(&board.runner, board.chosen), Zone::Library);
    assert_eq!(zone(&board.runner, board.other), Zone::Library);
    assert_eq!(zone(&board.runner, board.mine), Zone::Battlefield);
}

/// CR 609.3: an opponent with no permanents chooses nothing, and nobody else's
/// permanents stand in.
#[test]
fn opponent_without_permanents_moves_nothing() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let mine = scenario.add_creature(P0, "Mine", 2, 2).id();
    let theirs = scenario.add_creature(P2, "Bystander", 2, 2).id();
    let mut runner = scenario.build();
    drop(runner.activate(teferi, 2).target_player(P1).resolve());

    let WaitingFor::ChooseObjectsSelection {
        player, eligible, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected the choice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P1);
    assert!(eligible.is_empty());
    runner
        .act(GameAction::SelectTargets { targets: vec![] })
        .expect("an empty selection is the only legal one");
    runner.advance_until_stack_empty();

    assert!(runner.state().stack.is_empty());
    assert_eq!(zone(&runner, mine), Zone::Battlefield);
    assert_eq!(zone(&runner, theirs), Zone::Battlefield);
}
