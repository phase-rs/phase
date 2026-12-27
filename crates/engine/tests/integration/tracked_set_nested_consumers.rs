//! phase-rs/phase#7468: an instruction publishes the objects it affected when a
//! later instruction reads them from inside a filter property (Teferi Akosa of
//! Zhalfir) or a continuous modification's value (Trench Gorger).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TRENCH_GORGER: &str = "Trample\nWhen this creature enters, you may search your library for any number of land cards, exile them, then shuffle. If you do, this creature has base power and base toughness each equal to the number of cards exiled this way.";
const RIFTSWEEPER: &str = "When this creature enters, choose target face-up exiled card. Its owner shuffles it into their library.";
const TEFERI: &str = "[+1]: Draw two cards. Then discard two cards unless you discard a creature card.\n[\u{2212}2]: You get an emblem with \"Knights you control get +1/+0 and have ward {1}.\"\n[\u{2212}3]: Tap any number of untapped creatures you control. When you do, shuffle target nonland permanent an opponent controls with mana value X or less into its owner's library, where X is the number of creatures tapped this way.";

// The Gorger rows stay within the turn Gorger entered: how long its base power
// and toughness last is not what they test.

fn add_gorger(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Trench Gorger", 6, 6, TRENCH_GORGER)
        .id()
}

/// `lands` land cards above one nonland card.
fn stock_library(scenario: &mut GameScenario, lands: usize) -> Vec<ObjectId> {
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    (0..lands)
        .map(|_| scenario.add_land_to_library_top(P0, "Forest").id())
        .collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// Casts Gorger and leaves its enters trigger on the stack.
fn cast_to_trigger(runner: &mut GameRunner, gorger: ObjectId) {
    runner.cast(gorger).commit();
    runner.pass_both_players();
    assert_eq!(zone(runner, gorger), Zone::Battlefield);
    assert_eq!(power_toughness(runner, gorger), (Some(6), Some(6)));
    assert_eq!(runner.state().stack.len(), 1, "enters trigger on the stack");
}

/// Resolves the trigger up to its "you may search".
fn resolve_to_offer(runner: &mut GameRunner) {
    runner.pass_both_players();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

fn decide_search(runner: &mut GameRunner, accept: bool) {
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the optional search is decided");
}

/// Accepts the search, checks that exactly `lands` are offered, and picks `pick`.
fn search_and_exile(runner: &mut GameRunner, lands: &[ObjectId], pick: &[ObjectId]) {
    decide_search(runner, true);
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), lands.len(), "only lands are offered");
    assert!(lands.iter().all(|land| cards.contains(land)));
    runner
        .act(GameAction::SelectCards {
            cards: pick.to_vec(),
        })
        .expect("the search selection is accepted");
    for &land in pick {
        assert_eq!(zone(runner, land), Zone::Exile);
    }
    assert_settled(runner);
}

fn gorger_board() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gorger = add_gorger(&mut scenario);
    let lands = stock_library(&mut scenario, 4);
    (scenario.build(), gorger, lands)
}

#[test]
fn gorger_base_stats_equal_the_lands_exiled() {
    let (mut runner, gorger, lands) = gorger_board();
    cast_to_trigger(&mut runner, gorger);
    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands, &lands[..3]);

    assert_eq!(zone(&runner, gorger), Zone::Battlefield);
    assert_eq!(power_toughness(&runner, gorger), (Some(3), Some(3)));
}

#[test]
fn gorger_declined_search_stays_six_six() {
    let (mut runner, gorger, lands) = gorger_board();
    cast_to_trigger(&mut runner, gorger);
    resolve_to_offer(&mut runner);
    decide_search(&mut runner, false);

    assert_settled(&runner);
    assert!(lands
        .iter()
        .all(|&land| zone(&runner, land) == Zone::Library));
    assert_eq!(zone(&runner, gorger), Zone::Battlefield);
    assert_eq!(power_toughness(&runner, gorger), (Some(6), Some(6)));
}

/// CR 107.1c + CR 704.5f: zero is a number of cards, so Gorger is 0/0.
#[test]
fn gorger_exiling_no_land_dies() {
    let (mut runner, gorger, lands) = gorger_board();
    cast_to_trigger(&mut runner, gorger);
    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands, &[]);

    assert!(lands
        .iter()
        .all(|&land| zone(&runner, land) == Zone::Library));
    assert_eq!(zone(&runner, gorger), Zone::Graveyard);
}

/// CR 608.2h: the count is fixed as the ability resolves.
#[test]
fn gorger_keeps_its_value_when_an_exiled_card_leaves_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gorger = add_gorger(&mut scenario);
    let riftsweeper = scenario
        .add_creature_to_hand_from_oracle(P0, "Riftsweeper", 2, 2, RIFTSWEEPER)
        .id();
    let lands = stock_library(&mut scenario, 4);
    let mut runner = scenario.build();
    cast_to_trigger(&mut runner, gorger);
    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands, &lands[..3]);
    assert_eq!(power_toughness(&runner, gorger), (Some(3), Some(3)));

    runner.cast(riftsweeper).target_object(lands[0]).resolve();

    assert_settled(&runner);
    assert_eq!(zone(&runner, lands[0]), Zone::Library);
    assert_eq!(power_toughness(&runner, gorger), (Some(3), Some(3)));
}

#[test]
fn each_gorger_counts_its_own_exiled_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = add_gorger(&mut scenario);
    let second = add_gorger(&mut scenario);
    let lands = stock_library(&mut scenario, 5);
    let mut runner = scenario.build();

    cast_to_trigger(&mut runner, first);
    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands, &lands[..3]);
    cast_to_trigger(&mut runner, second);
    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands[3..], &lands[3..]);

    assert_eq!(power_toughness(&runner, second), (Some(2), Some(2)));
    assert_eq!(power_toughness(&runner, first), (Some(3), Some(3)));
}

#[test]
fn gorger_trigger_still_exiles_after_gorger_dies() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gorger = add_gorger(&mut scenario);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let lands = stock_library(&mut scenario, 4);
    let mut runner = scenario.build();
    cast_to_trigger(&mut runner, gorger);

    runner.cast(murder).target_object(gorger).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, gorger), Zone::Graveyard);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the trigger is still waiting"
    );

    resolve_to_offer(&mut runner);
    search_and_exile(&mut runner, &lands, &lands[..2]);
    assert_eq!(zone(&runner, gorger), Zone::Graveyard);
}

struct TeferiBoard {
    runner: GameRunner,
    teferi: ObjectId,
    tappers: [ObjectId; 3],
}

/// Teferi and three untapped creatures for P0; `opposing` fills P1's side.
fn teferi_board<T>(opposing: impl FnOnce(&mut GameScenario) -> T) -> (TeferiBoard, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let teferi = scenario
        .add_planeswalker_from_oracle(P0, "Teferi Akosa of Zhalfir", "Teferi", 4, TEFERI)
        .id();
    let tappers = [
        scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P0, "Raging Goblin", 1, 1).id(),
        scenario.add_creature(P0, "Llanowar Elves", 1, 1).id(),
    ];
    let extra = opposing(&mut scenario);
    let board = TeferiBoard {
        runner: scenario.build(),
        teferi,
        tappers,
    };
    (board, extra)
}

/// Activates the −3 and taps the first `count` creatures.
fn tap_for_teferi(board: &mut TeferiBoard, count: usize) {
    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.teferi,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the -3 activates");
    board.runner.pass_both_players();
    let WaitingFor::EffectZoneChoice { cards, .. } = &board.runner.state().waiting_for else {
        panic!(
            "expected the tap choice, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert!(board.tappers.iter().all(|id| cards.contains(id)));
    board
        .runner
        .act(GameAction::SelectCards {
            cards: board.tappers[..count].to_vec(),
        })
        .expect("the tap selection is accepted");
    for (index, id) in board.tappers.iter().enumerate() {
        assert_eq!(board.runner.state().objects[id].tapped, index < count);
    }
}

/// Checks the reflexive ability's legal targets, then shuffles `chosen` away.
fn shuffle_target(
    runner: &mut GameRunner,
    legal: &[ObjectId],
    illegal: &[ObjectId],
    chosen: ObjectId,
) {
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected the reflexive target choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let offered = &target_slots[0].legal_targets;
    for &id in legal {
        assert!(offered.contains(&TargetRef::Object(id)), "{offered:?}");
    }
    for &id in illegal {
        assert!(!offered.contains(&TargetRef::Object(id)), "{offered:?}");
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .expect("the target is accepted");
    runner.pass_both_players();
    assert_settled(runner);
    assert_eq!(zone(runner, chosen), Zone::Library);
}

fn add_opposing_creature(
    scenario: &mut GameScenario,
    name: &str,
    size: i32,
    shards: Vec<ManaCostShard>,
    generic: u32,
) -> ObjectId {
    scenario
        .add_creature(P1, name, size, size)
        .with_mana_cost(ManaCost::Cost { shards, generic })
        .id()
}

#[test]
fn teferi_bounds_the_target_by_the_creatures_tapped() {
    let (mut board, (elves, bears, courser)) = teferi_board(|scenario| {
        (
            add_opposing_creature(scenario, "Llanowar Elves", 1, vec![ManaCostShard::Green], 0),
            add_opposing_creature(scenario, "Grizzly Bears", 2, vec![ManaCostShard::Green], 1),
            add_opposing_creature(
                scenario,
                "Nessian Courser",
                3,
                vec![ManaCostShard::Green],
                2,
            ),
        )
    });
    tap_for_teferi(&mut board, 2);

    shuffle_target(&mut board.runner, &[elves, bears], &[courser], bears);
}

/// CR 603.12: tapping none still triggers the reflexive ability, with X = 0.
#[test]
fn teferi_tapping_none_bounds_the_target_at_zero() {
    let (mut board, (first, second, bears)) = teferi_board(|scenario| {
        let mut thopter = || {
            scenario
                .add_creature(P1, "Ornithopter", 0, 2)
                .as_artifact_creature()
                .with_mana_cost(ManaCost::generic(0))
                .id()
        };
        let (first, second) = (thopter(), thopter());
        let bears =
            add_opposing_creature(scenario, "Grizzly Bears", 2, vec![ManaCostShard::Green], 1);
        (first, second, bears)
    });
    tap_for_teferi(&mut board, 0);

    shuffle_target(&mut board.runner, &[first, second], &[bears], first);
}
