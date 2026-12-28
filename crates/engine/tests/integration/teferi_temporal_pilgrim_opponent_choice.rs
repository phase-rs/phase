//! Teferi, Temporal Pilgrim −12 (issue #9847): the targeted opponent, not
//! Teferi's controller, chooses the returned permanent (CR 608.2d), and that
//! opponent's remaining nonland permanents are shuffled into their owners'
//! libraries (CR 400.3 + CR 701.24).
//!
//! Empty-set reading (CR 701.24d): CR 701.24d shuffles a named library even
//! when the set of objects is empty, but "shuffle each nonland permanent they
//! control into its owner's library" names libraries only through the moved
//! permanents' owners. When no nonland permanents remain to shuffle, no owner
//! is named and no player shuffles.

use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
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
    events: Vec<GameEvent>,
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

fn seed_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        for index in 0..5 {
            scenario.add_card_to_library_top(player, &format!("P{} Library {index}", player.0));
        }
    }
}

fn shuffled_players(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn shuffle_resolutions(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Shuffle,
                    ..
                }
            )
        })
        .count()
}

fn assert_completed(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after resolution"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must complete at Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Activate −12 targeting P1 in a three-player game and stop at the first
/// resolution prompt.
fn activate_minus_twelve() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let mine = scenario.add_creature(P0, "Mine", 2, 2).id();
    let chosen = scenario.add_creature(P1, "Chosen", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    let borrowed = scenario.add_creature(P0, "Borrowed", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let theirs_untargeted = scenario.add_creature(P2, "Bystander", 2, 2).id();
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&borrowed).unwrap();
        object.controller = P1;
        object.base_controller = Some(P1);
    }
    let outcome = runner.activate(teferi, 2).target_player(P1).resolve();
    let events = outcome.events().to_vec();
    Board {
        runner,
        events,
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
    let p2_library_before = board.runner.state().players[P2.0 as usize].library.clone();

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

    let step = board
        .runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(board.chosen)],
        })
        .expect("the opponent's choice is accepted");
    board.events.extend(step.events);
    assert_completed(&board.runner);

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

    let mut shuffled = shuffled_players(&board.events);
    shuffled.sort_by_key(|id| id.0);
    assert_eq!(
        shuffled,
        vec![P0, P1],
        "only the owners of shuffled permanents shuffle, once each"
    );
    assert_eq!(shuffle_resolutions(&board.events), 2);
    assert_eq!(
        board.runner.state().players[P2.0 as usize].library,
        p2_library_before,
        "bystander who owns no shuffled permanent keeps their library order"
    );
}

/// Returning a land leaves every nonland permanent to be shuffled away, and
/// each distinct owner shuffles once even when multiple permanents share an
/// owner.
#[test]
fn returning_a_land_shuffles_every_nonland_permanent() {
    let mut board = activate_minus_twelve();
    let p2_library_before = board.runner.state().players[P2.0 as usize].library.clone();
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::ChooseObjectsSelection { player: P1, .. }
    ));

    let step = board
        .runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(board.land)],
        })
        .expect("a land is a permanent");
    board.events.extend(step.events);
    assert_completed(&board.runner);

    assert_eq!(zone(&board.runner, board.land), Zone::Hand);
    assert_eq!(zone(&board.runner, board.chosen), Zone::Library);
    assert_eq!(zone(&board.runner, board.other), Zone::Library);
    assert_eq!(zone(&board.runner, board.borrowed), Zone::Library);
    assert_eq!(zone(&board.runner, board.mine), Zone::Battlefield);

    let mut shuffled = shuffled_players(&board.events);
    shuffled.sort_by_key(|id| id.0);
    assert_eq!(
        shuffled,
        vec![P0, P1],
        "P0 (one borrowed permanent) and P1 (two owned permanents) each shuffle once"
    );
    assert_eq!(shuffle_resolutions(&board.events), 2);
    assert_eq!(
        board.runner.state().players[P2.0 as usize].library,
        p2_library_before
    );
}

/// CR 400.3 + CR 701.24a: when the targeted opponent's only remaining nonland
/// permanent is borrowed from another player, only that permanent's owner
/// shuffles — the targeted opponent's library is not shuffled and keeps its
/// known order.
#[test]
fn only_the_borrowed_permanents_owner_shuffles_when_opponent_owns_none() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let borrowed = scenario.add_creature(P0, "Borrowed", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&borrowed).unwrap();
        object.controller = P1;
        object.base_controller = Some(P1);
    }
    let p1_library_before = runner.state().players[P1.0 as usize].library.clone();
    let p2_library_before = runner.state().players[P2.0 as usize].library.clone();

    let mut events = runner
        .activate(teferi, 2)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseObjectsSelection { player: P1, .. }
    ));

    let step = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(land)],
        })
        .expect("returning the land leaves only the borrowed permanent");
    events.extend(step.events);
    assert_completed(&runner);

    assert_eq!(zone(&runner, land), Zone::Hand);
    assert_eq!(zone(&runner, borrowed), Zone::Library);
    assert!(runner.state().players[P0.0 as usize]
        .library
        .contains(&borrowed));
    assert_eq!(
        shuffled_players(&events),
        vec![P0],
        "only the borrowed permanent's owner shuffles; the targeted opponent does not"
    );
    assert_eq!(shuffle_resolutions(&events), 1);
    assert_eq!(
        runner.state().players[P1.0 as usize].library,
        p1_library_before,
        "targeted opponent who owns no shuffled permanent keeps their library order"
    );
    assert_eq!(
        runner.state().players[P2.0 as usize].library,
        p2_library_before
    );
}

/// CR 400.3 + CR 701.24a: when the targeted opponent controls nonland
/// permanents owned by three different players (including duplicates for the
/// same owner), each distinct owner shuffles their library exactly once.
#[test]
fn each_distinct_owner_shuffles_once_when_shuffled_owners_differ() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let borrowed_p0_a = scenario.add_creature(P0, "Borrowed P0 A", 2, 2).id();
    let borrowed_p0_b = scenario.add_creature(P0, "Borrowed P0 B", 2, 2).id();
    let own_p1_a = scenario.add_creature(P1, "Own P1 A", 2, 2).id();
    let own_p1_b = scenario.add_creature(P1, "Own P1 B", 2, 2).id();
    let borrowed_p2 = scenario.add_creature(P2, "Borrowed P2", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    for id in [borrowed_p0_a, borrowed_p0_b, borrowed_p2] {
        let object = runner.state_mut().objects.get_mut(&id).unwrap();
        object.controller = P1;
        object.base_controller = Some(P1);
    }

    let mut events = runner
        .activate(teferi, 2)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseObjectsSelection { player: P1, .. }
    ));

    let step = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(land)],
        })
        .expect("returning the land leaves all five nonland permanents to shuffle");
    events.extend(step.events);
    assert_completed(&runner);

    for (id, owner) in [
        (borrowed_p0_a, P0),
        (borrowed_p0_b, P0),
        (own_p1_a, P1),
        (own_p1_b, P1),
        (borrowed_p2, P2),
    ] {
        assert_eq!(zone(&runner, id), Zone::Library);
        assert!(runner.state().players[owner.0 as usize]
            .library
            .contains(&id));
    }

    let mut shuffled = shuffled_players(&events);
    shuffled.sort_by_key(|id| id.0);
    assert_eq!(
        shuffled,
        vec![P0, P1, P2],
        "each of the three distinct owners shuffles once"
    );
    assert_eq!(shuffle_resolutions(&events), 3);
}

/// CR 609.3 + CR 701.24d: an opponent with no permanents chooses nothing,
/// nobody else's permanents stand in, and because "its owner's library" names
/// no owner when no nonland permanents are moved, no player shuffles.
#[test]
fn opponent_without_permanents_moves_nothing_and_shuffles_nobody() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let mine = scenario.add_creature(P0, "Mine", 2, 2).id();
    let theirs = scenario.add_creature(P2, "Bystander", 2, 2).id();
    let mut runner = scenario.build();
    let libraries_before: Vec<_> = [P0, P1, P2]
        .iter()
        .map(|p| runner.state().players[p.0 as usize].library.clone())
        .collect();

    let mut events = runner
        .activate(teferi, 2)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();

    let WaitingFor::ChooseObjectsSelection {
        player, eligible, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected the choice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P1);
    assert!(eligible.is_empty());
    let step = runner
        .act(GameAction::SelectTargets { targets: vec![] })
        .expect("an empty selection is the only legal one");
    events.extend(step.events);
    assert_completed(&runner);

    assert_eq!(zone(&runner, mine), Zone::Battlefield);
    assert_eq!(zone(&runner, theirs), Zone::Battlefield);
    assert!(
        shuffled_players(&events).is_empty(),
        "no nonland permanents moved means no owner library is named to shuffle"
    );
    assert_eq!(shuffle_resolutions(&events), 0);
    for (player, before) in [P0, P1, P2].into_iter().zip(libraries_before) {
        assert_eq!(runner.state().players[player.0 as usize].library, before);
    }
}

/// CR 701.24d: returning the targeted opponent's sole nonland permanent leaves
/// only lands on the battlefield; the mass move matches nothing, so no owner
/// library is named and no player shuffles.
#[test]
fn returning_the_only_nonland_permanent_shuffles_no_library() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi, Temporal Pilgrim", "Teferi", 15, TEFERI)
        .id();
    let sole_nonland = scenario.add_creature(P1, "Sole Nonland", 2, 2).id();
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    let libraries_before: Vec<_> = [P0, P1, P2]
        .iter()
        .map(|p| runner.state().players[p.0 as usize].library.clone())
        .collect();

    let mut events = runner
        .activate(teferi, 2)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseObjectsSelection { player: P1, .. }
    ));

    let step = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(sole_nonland)],
        })
        .expect("the sole nonland permanent is returned");
    events.extend(step.events);
    assert_completed(&runner);

    assert_eq!(zone(&runner, sole_nonland), Zone::Hand);
    assert_eq!(zone(&runner, land), Zone::Battlefield);
    assert!(
        shuffled_players(&events).is_empty(),
        "no remaining nonland permanent means no library is shuffled"
    );
    assert_eq!(shuffle_resolutions(&events), 0);
    for (player, before) in [P0, P1, P2].into_iter().zip(libraries_before) {
        assert_eq!(runner.state().players[player.0 as usize].library, before);
    }
}
