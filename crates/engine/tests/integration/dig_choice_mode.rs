use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::game_state::{DigChoiceMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn library(runner: &mut GameRunner, owner: PlayerId) -> Vec<ObjectId> {
    let state = runner.state_mut();
    (0..6)
        .map(|index| {
            create_object(
                state,
                CardId(state.next_object_id),
                owner,
                format!("Library card {index}"),
                Zone::Library,
            )
        })
        .collect()
}

fn blue_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: vec![ManaCostShard::Blue],
    }
}

fn fund_cast(runner: &mut GameRunner, count: usize) {
    for _ in 0..count {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

fn assert_library_reorder(
    runner: &mut GameRunner,
    owner: PlayerId,
    original: &[ObjectId],
    count: usize,
) {
    let WaitingFor::DigChoice {
        player,
        library_owner,
        cards,
        mode,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a DigChoice after the look");
    };
    // CR 608.2c: The controller follows the instructions, even for Augury's targeted library.
    assert_eq!(*player, P0);
    assert_eq!(*library_owner, owner);
    assert_eq!(*mode, DigChoiceMode::ReorderAllToLibraryTop);
    assert_eq!(cards, &original[..count]);
    let mut expected = original.to_vec();
    expected[..count].reverse();
    runner
        .act(GameAction::SelectCards {
            cards: expected[..count].to_vec(),
        })
        .expect("the full permutation should resolve");
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|player| player.id == owner)
            .expect("library owner should be in the game")
            .library
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        expected,
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn index_reorders_the_whole_pile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let index = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Index",
            false,
            "Look at the top five cards of your library, then put them back in any order.",
        )
        .with_mana_cost(blue_cost(0))
        .id();
    let mut runner = scenario.build();
    let original = library(&mut runner, P0);
    fund_cast(&mut runner, 1);

    runner.cast(index).resolve();
    assert_library_reorder(&mut runner, P0, &original, 5);
}

#[test]
fn sage_owl_reorders_the_whole_pile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let owl = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Sage Owl",
            1,
            1,
            "Flying\nWhen this creature enters, look at the top four cards of your library, then put them back in any order.",
        )
        .with_mana_cost(blue_cost(1))
        .id();
    let mut runner = scenario.build();
    let original = library(&mut runner, P0);
    fund_cast(&mut runner, 2);

    runner.cast(owl).resolve();
    assert_library_reorder(&mut runner, P0, &original, 4);
}

#[test]
fn elemental_augury_reorders_the_opponents_library() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let augury = scenario
        .add_enchantment_from_oracle(
            P0,
            "Elemental Augury",
            "{3}: Look at the top three cards of target player's library, then put them back in any order.",
        )
        .id();
    let mut runner = scenario.build();
    let original = library(&mut runner, P1);
    fund_cast(&mut runner, 3);

    runner.activate(augury, 0).target_player(P1).resolve();
    assert_library_reorder(&mut runner, P1, &original, 3);
}

#[test]
fn impulse_prompts_for_one_card_to_keep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let impulse = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Impulse",
            true,
            "Look at the top four cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order.",
        )
        .with_mana_cost(blue_cost(1))
        .id();
    let mut runner = scenario.build();
    let original = library(&mut runner, P0);
    fund_cast(&mut runner, 2);

    runner.cast(impulse).resolve();
    let WaitingFor::DigChoice {
        cards,
        mode,
        keep_count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Impulse to offer a keep choice");
    };
    assert_eq!(*mode, DigChoiceMode::Select);
    assert_eq!(*keep_count, 1);
    assert_eq!(cards, &original[..4]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![original[2]],
        })
        .expect("the selected card should be kept");
    assert_eq!(runner.state().objects[&original[2]].zone, Zone::Hand);

    // CR 608.2c: the selection resolves the rest of the instruction too: the
    // three other cards end up on the bottom and the controller gets priority.
    let library = &runner.state().players[0].library;
    let mut bottom: Vec<_> = library.iter().skip(library.len() - 3).copied().collect();
    bottom.sort();
    let mut rest = vec![original[0], original[1], original[3]];
    rest.sort();
    assert_eq!(bottom, rest);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
