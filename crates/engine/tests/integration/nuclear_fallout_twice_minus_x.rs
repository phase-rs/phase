//! Nuclear Fallout: "Each creature gets twice -X/-X until end of turn. Each
//! player gets X rad counters."
//!
//! CR 107.3i: both sentences read the X announced for {X}{B}{B}. CR 613.4c: the
//! first one modifies power and toughness by twice that amount.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;

const NUCLEAR_FALLOUT: &str = "Each creature gets twice -X/-X until end of turn. \
                               Each player gets X rad counters.";
const P2: PlayerId = PlayerId(2);

struct Board {
    runner: GameRunner,
    fallout: ObjectId,
    /// Caster's 3/3.
    small: ObjectId,
    /// Opponent's 6/6.
    large: ObjectId,
    /// Third player's 1/9.
    wall: ObjectId,
}

/// Three players, one creature each, and exactly enough mana for the given X.
fn board(x: u32) -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..x + 2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    for player in [P0, P1, P2] {
        for _ in 0..5 {
            scenario.add_card_to_library_top(player, "Plains");
        }
    }
    let small = scenario.add_creature(P0, "Small", 3, 3).id();
    let large = scenario.add_creature(P1, "Large", 6, 6).id();
    let wall = scenario.add_creature(P2, "Wall", 1, 9).id();
    let mut spell =
        scenario.add_spell_to_hand_from_oracle(P0, "Nuclear Fallout", false, NUCLEAR_FALLOUT);
    spell.with_mana_cost(parse_mtgjson_mana_cost("{X}{B}{B}"));
    let fallout = spell.id();
    Board {
        runner: scenario.build(),
        fallout,
        small,
        large,
        wall,
    }
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn rad_counters(runner: &GameRunner) -> Vec<u32> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.player_counter(&PlayerCounterKind::Rad))
        .collect()
}

#[test]
fn every_creature_shrinks_by_twice_x_and_every_player_gets_x_rad_counters() {
    let mut board = board(2);
    let _ = board.runner.cast(board.fallout).x(2).resolve();

    assert_eq!(zone(&board.runner, board.small), Zone::Graveyard);
    assert_eq!(pt(&board.runner, board.large), (Some(2), Some(2)));
    // CR 107.1b: a creature's power can be less than zero.
    assert_eq!(pt(&board.runner, board.wall), (Some(-3), Some(5)));
    assert_eq!(rad_counters(&board.runner), [2, 2, 2]);
}

#[test]
fn x_of_zero_changes_nothing() {
    let mut board = board(0);
    let _ = board.runner.cast(board.fallout).x(0).resolve();

    assert_eq!(zone(&board.runner, board.fallout), Zone::Graveyard);
    assert_eq!(pt(&board.runner, board.small), (Some(3), Some(3)));
    assert_eq!(pt(&board.runner, board.large), (Some(6), Some(6)));
    assert_eq!(rad_counters(&board.runner), [0, 0, 0]);

    // The same cast at X = 1 does shrink it, so the zero above is the amount
    // and not an ignored sentence.
    let mut one = self::board(1);
    let _ = one.runner.cast(one.fallout).x(1).resolve();
    assert_eq!(pt(&one.runner, one.large), (Some(4), Some(4)));
}

/// CR 611.2c: the set of creatures is fixed when the spell resolves, so a
/// creature that enters later in the turn keeps its printed size.
#[test]
fn a_creature_entering_later_is_unaffected() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [ManaType::Black; 4]
            .into_iter()
            .chain([ManaType::Green; 4])
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let dreadmaw = scenario
        .add_creature(P1, "Colossal Dreadmaw", 6, 6)
        .trample()
        .id();
    let baloth = scenario
        .add_creature_to_hand(P0, "Rumbling Baloth", 4, 4)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}{G}"))
        .id();
    let fallout = scenario
        .add_spell_to_hand_from_oracle(P0, "Nuclear Fallout", false, NUCLEAR_FALLOUT)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{B}{B}"))
        .id();

    let mut runner = scenario.build();
    let _ = runner.cast(fallout).x(2).resolve();
    assert_eq!(pt(&runner, dreadmaw), (Some(2), Some(2)));

    runner
        .cast(baloth)
        .resolve()
        .assert_zone(&[baloth], Zone::Battlefield);
    assert_eq!(pt(&runner, baloth), (Some(4), Some(4)));
    assert_eq!(pt(&runner, dreadmaw), (Some(2), Some(2)));
}

/// CR 514.2: "until end of turn" ends in the cleanup step; the rad counters stay.
#[test]
fn the_reduction_ends_with_the_turn_and_the_counters_stay() {
    let mut board = board(2);
    let _ = board.runner.cast(board.fallout).x(2).resolve();
    assert_eq!(pt(&board.runner, board.large), (Some(2), Some(2)));
    assert_eq!(pt(&board.runner, board.wall), (Some(-3), Some(5)));
    let turn = board.runner.state().turn_number;
    for _ in 0..40 {
        if board.runner.state().turn_number != turn {
            break;
        }
        board.runner.pass_both_players();
    }

    assert_ne!(board.runner.state().turn_number, turn);
    assert_eq!(pt(&board.runner, board.large), (Some(6), Some(6)));
    assert_eq!(pt(&board.runner, board.wall), (Some(1), Some(9)));
    assert_eq!(rad_counters(&board.runner), [2, 2, 2]);
}
