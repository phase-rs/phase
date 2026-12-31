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
fn strategic_planning_prompts_for_one_card_to_keep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let planning = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Strategic Planning",
            false,
            "Look at the top three cards of your library. Put one of them into your hand and the rest into your graveyard.",
        )
        .with_mana_cost(blue_cost(1))
        .id();
    let mut runner = scenario.build();
    let original = library(&mut runner, P0);
    fund_cast(&mut runner, 2);

    runner.cast(planning).resolve();
    let WaitingFor::DigChoice {
        cards,
        mode,
        keep_count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Strategic Planning to offer a keep choice");
    };
    assert_eq!(*mode, DigChoiceMode::Select);
    assert_eq!(*keep_count, 1);
    assert_eq!(cards, &original[..3]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![original[1]],
        })
        .expect("the selected card should be kept");

    // CR 608.2c: the keep is the last choice the instruction leaves open, so
    // the kept card is in hand, the other two are in the graveyard, and the
    // controller has priority again.
    let state = runner.state();
    assert_eq!(state.objects[&original[1]].zone, Zone::Hand);
    assert_eq!(state.objects[&original[0]].zone, Zone::Graveyard);
    assert_eq!(state.objects[&original[2]].zone, Zone::Graveyard);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn thassas_oracle_one_card_look_still_selects() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // One blue pip makes X=1 while the library holds two cards, so the look
    // is a whole pile of one that the "up to" keep may still decline.
    scenario
        .add_creature(P0, "Blue Devotion", 1, 1)
        .with_mana_cost(blue_cost(0));
    let below = scenario.add_card_to_library_top(P0, "Below Look Window");
    let looked = scenario.add_card_to_library_top(P0, "Looked At");
    let oracle = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Thassa's Oracle",
            1,
            3,
            "When this creature enters, look at the top X cards of your library, where X is your devotion to blue. Put up to one of them on top of your library and the rest on the bottom of your library in a random order. If X is greater than or equal to the number of cards in your library, you win the game.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(oracle).resolve();
    let WaitingFor::DigChoice {
        cards,
        mode,
        keep_count,
        up_to,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!("expected Thassa's Oracle to offer its up-to-one choice");
    };
    // CR 608.2c: "up to one" leaves keeping nothing open, so a one-card look
    // is still a selection, not a whole-pile reorder.
    assert_eq!(*mode, DigChoiceMode::Select);
    assert_eq!(*keep_count, 1);
    assert!(*up_to);
    assert_eq!(cards, &vec![looked]);

    // Keeping nothing sends the looked-at card under the other one, which a
    // whole-pile reorder could not express.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the optional top card resolves");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(
        state.players[0].library.iter().copied().collect::<Vec<_>>(),
        vec![below, looked]
    );
    // CR 608.2c: declining the keep leaves no further choice open, so the
    // trigger finishes and the controller has priority again.
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}
