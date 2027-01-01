//! A chosen mode that leaves a choice for its resolution keeps the targets of
//! the modes chosen after it (issue #8488). CR 601.2c + CR 700.2c: the targets
//! of every chosen mode are announced as the spell is cast. The untargeted picks
//! in these cards (a land, creature card or Cave to use, a card to find or exile)
//! are made on resolution (CR 608.2d).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const WITHERBLOOM_COMMAND: &str = "Choose two —\n\
    • Target player mills three cards, then you return a land card from your graveyard to your hand.\n\
    • Destroy target noncreature, nonland permanent with mana value 2 or less.\n\
    • Target creature gets -3/-1 until end of turn.\n\
    • Target opponent loses 2 life and you gain 2 life.";

const OBSCURA_CONFLUENCE: &str =
    "Choose three. You may choose the same mode more than once.\n\
    • Until end of turn, target creature loses all abilities and has base power and toughness 1/1.\n\
    • Target creature connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on that creature.)\n\
    • Target player returns a creature card from their graveyard to their hand.";

const SCOUR_FOR_SCRAP: &str = "Choose one or both —\n\
    • Search your library for an artifact card, reveal it, put it into your hand, then shuffle.\n\
    • Return target artifact card from your graveyard to your hand.";

const COSMIUM_CONFLUENCE: &str =
    "Choose three. You may choose the same mode more than once.\n\
    • Search your library for a Cave card, put it onto the battlefield tapped, then shuffle.\n\
    • Put three +1/+1 counters on a Cave you control. It becomes a 0/0 Elemental creature with haste. It's still a land.\n\
    • Destroy target enchantment.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// A free copy of a card under test in P0's hand, from its printed text.
fn free_spell(scenario: &mut GameScenario, name: &str, is_instant: bool, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, oracle)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn fund(scenario: &mut GameScenario, kind: ManaType, count: usize) {
    let mana = (0..count).map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, mana.collect());
}

fn zone(state: &GameState, id: ObjectId) -> Zone {
    state.objects[&id].zone
}

fn power_toughness(state: &GameState, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &state.objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn graveyard_size(state: &GameState, player: PlayerId) -> usize {
    state.players[player.0 as usize].graveyard.len()
}

#[track_caller]
fn assert_resolved(state: &GameState) {
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "no choice is left open, got {:?}",
        state.waiting_for
    );
}

fn select(runner: &mut GameRunner, cards: &[ObjectId]) {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("the offered objects are a legal selection");
}

/// CR 700.2c: mode 1 targets a player and mode 3 a creature.
#[test]
fn witherbloom_command_mills_and_shrinks_a_creature() {
    let mut scenario = main_phase();
    let baloth = card(&mut scenario, P1, "Rumbling Baloth", Zone::Battlefield);
    let courser = card(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let forest = scenario.add_land_to_graveyard(P0, "Forest").id();
    let swamp = scenario.add_land_to_graveyard(P0, "Swamp").id();
    for name in [
        "Grizzly Bears",
        "Savannah Lions",
        "Walking Corpse",
        "Ornithopter",
    ] {
        card(&mut scenario, P1, name, Zone::Library);
    }
    let command = free_spell(
        &mut scenario,
        "Witherbloom Command",
        false,
        WITHERBLOOM_COMMAND,
    );
    let mut runner = scenario.build();

    let outcome = runner
        .cast(command)
        .modes(&[0, 2])
        .target_player(P1)
        .target_object(baloth)
        .effect_zone(&[swamp])
        .resolve();

    let state = outcome.state();
    assert_resolved(state);
    assert_eq!(graveyard_size(state, P1), 3);
    assert_eq!(zone(state, swamp), Zone::Hand);
    assert_eq!(zone(state, forest), Zone::Graveyard);
    assert_eq!(power_toughness(state, baloth), (Some(1), Some(3)));
    assert_eq!(power_toughness(state, courser), (Some(3), Some(3)));
}

/// CR 700.2c: modes 1 and 4 each keep their own target player. The land comes
/// from the cards just milled.
#[test]
fn witherbloom_command_keeps_two_player_targets_on_their_modes() {
    let mut scenario = main_phase();
    let swamp = scenario.add_land_to_graveyard(P0, "Swamp").id();
    for player in [P0, P1] {
        for name in ["Grizzly Bears", "Savannah Lions", "Walking Corpse"] {
            card(&mut scenario, player, name, Zone::Library);
        }
    }
    let forest = scenario.add_land_to_library_top(P0, "Forest").id();
    let command = free_spell(
        &mut scenario,
        "Witherbloom Command",
        false,
        WITHERBLOOM_COMMAND,
    );
    let mut runner = scenario.build();

    let outcome = runner
        .cast(command)
        .modes(&[0, 3])
        .target_players(&[P0, P1])
        .effect_zone(&[forest])
        .resolve();

    let state = outcome.state();
    assert_resolved(state);
    assert_eq!(outcome.zone_count(P0, Zone::Library), 1);
    assert_eq!(outcome.zone_count(P1, Zone::Library), 3);
    assert_eq!(zone(state, forest), Zone::Hand);
    assert_eq!(zone(state, swamp), Zone::Graveyard);
    outcome.assert_life_delta(P0, 2);
    outcome.assert_life_delta(P1, -2);
}

/// CR 608.2d + CR 700.2c: the targeted opponent picks from their own hand, and
/// mode 2 keeps its creature.
#[test]
fn perfect_intimidation_exiles_two_cards_and_removes_counters() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let intimidation = card(&mut scenario, P0, "Perfect Intimidation", Zone::Hand);
    let held = ["Grizzly Bears", "Savannah Lions", "Walking Corpse"]
        .map(|name| card(&mut scenario, P2, name, Zone::Hand));
    let other_hand = ["Grizzly Bears", "Savannah Lions", "Walking Corpse"]
        .map(|name| card(&mut scenario, P1, name, Zone::Hand));
    let [courser, other_courser] = [(); 2].map(|()| {
        let id = card(&mut scenario, P2, "Centaur Courser", Zone::Battlefield);
        scenario.with_counter(id, CounterType::Plus1Plus1, 3);
        id
    });
    fund(&mut scenario, ManaType::Black, 4);
    let mut runner = scenario.build();

    let outcome = runner
        .cast(intimidation)
        .modes(&[0, 1])
        .target_player(P2)
        .target_object(courser)
        .resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected the hand pick, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!((*player, *count), (P2, 2));
    let mut offered = cards.to_vec();
    offered.sort();
    let mut expected = held.to_vec();
    expected.sort();
    assert_eq!(offered, expected, "the offer is exactly the target's hand");

    select(&mut runner, &held[..2]);
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_resolved(state);
    assert_eq!(
        held.map(|id| zone(state, id)),
        [Zone::Exile, Zone::Exile, Zone::Hand]
    );
    assert_eq!(other_hand.map(|id| zone(state, id)), [Zone::Hand; 3]);
    assert_eq!(plus_counters(state, courser), 0);
    assert_eq!(power_toughness(state, courser), (Some(3), Some(3)));
    assert_eq!(plus_counters(state, other_courser), 3);
}

/// CR 608.2b + CR 702.11c: the opponent gains hexproof in response, so the first
/// mode has no legal target and does nothing. The second mode still resolves.
#[test]
fn perfect_intimidation_skips_a_player_who_became_hexproof() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let intimidation = card(&mut scenario, P0, "Perfect Intimidation", Zone::Hand);
    let hands = [P0, P1, P2].map(|player| {
        ["Grizzly Bears", "Savannah Lions", "Walking Corpse"]
            .map(|name| card(&mut scenario, player, name, Zone::Hand))
    });
    let surge = card(&mut scenario, P1, "Surge of Salvation", Zone::Hand);
    let courser = card(&mut scenario, P2, "Centaur Courser", Zone::Battlefield);
    scenario.with_counter(courser, CounterType::Plus1Plus1, 3);
    fund(&mut scenario, ManaType::Black, 4);
    let white = ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![white]);
    let mut runner = scenario.build();

    runner
        .cast(intimidation)
        .modes(&[0, 1])
        .target_player(P1)
        .target_object(courser)
        .commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes, so P1 may respond");
    runner.cast(surge).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the response is on the stack"
    );
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_resolved(state);
    assert_eq!(zone(state, surge), Zone::Graveyard);
    assert_eq!(zone(state, intimidation), Zone::Graveyard);
    for hand in hands {
        assert_eq!(hand.map(|id| zone(state, id)), [Zone::Hand; 3]);
    }
    assert_eq!(plus_counters(state, courser), 0, "the second mode resolved");
}

/// CR 700.2d: a mode chosen twice targets a player each time.
#[test]
fn obscura_confluence_returns_two_cards_when_the_mode_repeats() {
    let mut scenario = main_phase();
    let baloth = card(&mut scenario, P1, "Rumbling Baloth", Zone::Battlefield);
    let creatures = ["Grizzly Bears", "Savannah Lions"]
        .map(|name| card(&mut scenario, P0, name, Zone::Graveyard));
    let confluence = free_spell(
        &mut scenario,
        "Obscura Confluence",
        true,
        OBSCURA_CONFLUENCE,
    );
    let mut runner = scenario.build();

    let outcome = runner
        .cast(confluence)
        .modes(&[0, 2, 2])
        .target_object(baloth)
        .target_players(&[P0, P0])
        .effect_zone(&creatures)
        .resolve();

    let state = outcome.state();
    assert_resolved(state);
    assert_eq!(power_toughness(state, baloth), (Some(1), Some(1)));
    outcome.assert_zone(&creatures, Zone::Hand);
}

/// CR 608.2c + CR 700.2d: each copy of a repeated mode asks its own target player,
/// in the order the modes were chosen.
#[test]
fn obscura_confluence_repeated_mode_asks_each_target_player_in_turn() {
    let mut scenario = main_phase();
    let [mine, theirs] = [P0, P1].map(|player| {
        ["Grizzly Bears", "Savannah Lions", "Centaur Courser"]
            .map(|name| card(&mut scenario, player, name, Zone::Graveyard))
    });
    let confluence = free_spell(
        &mut scenario,
        "Obscura Confluence",
        true,
        OBSCURA_CONFLUENCE,
    );
    let mut runner = scenario.build();

    runner
        .cast(confluence)
        .modes(&[2, 2, 2])
        .target_players(&[P1, P0, P1])
        .resolve();
    let prompts = [
        (P1, theirs.to_vec(), theirs[1]),
        (P0, mine.to_vec(), mine[2]),
        (P1, vec![theirs[0], theirs[2]], theirs[0]),
    ];
    for (chooser, expected, pick) in prompts {
        let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
            panic!("expected a pick, got {:?}", runner.state().waiting_for);
        };
        let mut offered = cards.to_vec();
        offered.sort();
        assert_eq!((*player, offered), (chooser, expected));
        select(&mut runner, &[pick]);
        assert_eq!(zone(runner.state(), pick), Zone::Hand);
    }
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_resolved(state);
    assert_eq!(
        theirs.map(|id| zone(state, id)),
        [Zone::Hand, Zone::Hand, Zone::Graveyard]
    );
    assert_eq!(
        mine.map(|id| zone(state, id)),
        [Zone::Graveyard, Zone::Graveyard, Zone::Hand]
    );
}

/// CR 700.2c: mode 1 searches and mode 2, itself a zone change, targets a card.
#[test]
fn scour_for_scrap_searches_and_returns_an_artifact() {
    let mut scenario = main_phase();
    let relic = card(&mut scenario, P0, "Darksteel Relic", Zone::Graveyard);
    let mind_stone = card(&mut scenario, P0, "Mind Stone", Zone::Graveyard);
    let ornithopter = card(&mut scenario, P0, "Ornithopter", Zone::Library);
    let scour = free_spell(&mut scenario, "Scour for Scrap", true, SCOUR_FOR_SCRAP);
    let mut runner = scenario.build();

    let outcome = runner
        .cast(scour)
        .modes(&[0, 1])
        .target_object(relic)
        .search_first_legal()
        .resolve();

    assert_resolved(outcome.state());
    outcome.assert_zone(&[relic, ornithopter], Zone::Hand);
    outcome.assert_zone(&[mind_stone], Zone::Graveyard);
}

/// CR 701.23b: the search may find nothing; mode 2 still returns its target.
#[test]
fn scour_for_scrap_returns_its_target_when_the_search_finds_nothing() {
    let mut scenario = main_phase();
    let relic = card(&mut scenario, P0, "Darksteel Relic", Zone::Graveyard);
    let ornithopter = card(&mut scenario, P0, "Ornithopter", Zone::Library);
    let scour = free_spell(&mut scenario, "Scour for Scrap", true, SCOUR_FOR_SCRAP);
    let mut runner = scenario.build();

    runner
        .cast(scour)
        .modes(&[0, 1])
        .target_object(relic)
        .resolve();
    let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("expected the search, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, cards.to_vec()), (P0, vec![ornithopter]));
    assert_eq!(zone(runner.state(), relic), Zone::Graveyard);
    select(&mut runner, &[]);
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_resolved(state);
    assert_eq!(zone(state, ornithopter), Zone::Library);
    assert_eq!(zone(state, relic), Zone::Hand);
}

/// CR 608.2d: each Cave is chosen on resolution, so only the enchantment is a
/// target.
#[test]
fn cosmium_confluence_chooses_caves_and_destroys_the_target() {
    let mut scenario = main_phase();
    let caves = [(); 2].map(|()| card(&mut scenario, P0, "Captivating Cave", Zone::Battlefield));
    let [anthem, other_anthem] =
        [(); 2].map(|()| card(&mut scenario, P1, "Glorious Anthem", Zone::Battlefield));
    let confluence = free_spell(
        &mut scenario,
        "Cosmium Confluence",
        false,
        COSMIUM_CONFLUENCE,
    );
    let mut runner = scenario.build();

    runner
        .cast(confluence)
        .modes(&[1, 1, 2])
        .target_object(anthem)
        .resolve();
    for cave in caves {
        let WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected the Cave choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!((*player, *count), (P0, 1));
        let mut offered = cards.to_vec();
        offered.sort();
        assert_eq!(offered, caves);
        select(&mut runner, &[cave]);
    }
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_resolved(state);
    for cave in caves {
        assert_eq!(plus_counters(state, cave), 3);
        assert_eq!(power_toughness(state, cave), (Some(3), Some(3)));
    }
    assert_eq!(zone(state, anthem), Zone::Graveyard);
    assert_eq!(zone(state, other_anthem), Zone::Battlefield);
}

/// CR 608.2d: with one Cave the choice is forced, and both modes use it.
#[test]
fn cosmium_confluence_uses_the_only_cave_twice() {
    let mut scenario = main_phase();
    let cave = card(&mut scenario, P0, "Captivating Cave", Zone::Battlefield);
    let [anthem, other_anthem] =
        [(); 2].map(|()| card(&mut scenario, P1, "Glorious Anthem", Zone::Battlefield));
    let confluence = free_spell(
        &mut scenario,
        "Cosmium Confluence",
        false,
        COSMIUM_CONFLUENCE,
    );
    let mut runner = scenario.build();

    let outcome = runner
        .cast(confluence)
        .modes(&[1, 1, 2])
        .target_object(anthem)
        .resolve();

    let state = outcome.state();
    assert_resolved(state);
    assert_eq!(plus_counters(state, cave), 6);
    assert_eq!(power_toughness(state, cave), (Some(6), Some(6)));
    assert_eq!(zone(state, anthem), Zone::Graveyard);
    assert_eq!(zone(state, other_anthem), Zone::Battlefield);
}

/// CR 608.2b: mode 3's target is gone, so only mode 1 happens.
#[test]
fn witherbloom_command_skips_a_later_target_that_left() {
    let mut scenario = main_phase();
    let courser = card(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let other_courser = card(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let forest = scenario.add_land_to_graveyard(P0, "Forest").id();
    let swamp = scenario.add_land_to_graveyard(P0, "Swamp").id();
    for name in [
        "Grizzly Bears",
        "Savannah Lions",
        "Walking Corpse",
        "Ornithopter",
    ] {
        card(&mut scenario, P0, name, Zone::Library);
    }
    let bolt = card(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    fund(&mut scenario, ManaType::Red, 1);
    let command = free_spell(
        &mut scenario,
        "Witherbloom Command",
        false,
        WITHERBLOOM_COMMAND,
    );
    let mut runner = scenario.build();

    let mut committed = runner
        .cast(command)
        .modes(&[0, 2])
        .target_player(P0)
        .target_object(courser)
        .commit();
    let outcome = committed
        .cast(bolt)
        .target_object(courser)
        .effect_zone(&[swamp])
        .resolve();

    let state = outcome.state();
    assert_eq!(
        zone(state, courser),
        Zone::Graveyard,
        "the Bolt resolved first"
    );
    assert_resolved(state);
    assert_eq!(outcome.zone_count(P0, Zone::Library), 1);
    assert_eq!(zone(state, swamp), Zone::Hand);
    assert_eq!(zone(state, forest), Zone::Graveyard);
    assert_eq!(power_toughness(state, other_courser), (Some(3), Some(3)));
}

/// CR 609.3: P0 has no land card to return, and mode 3 still happens.
#[test]
fn witherbloom_command_shrinks_its_target_without_a_land_to_return() {
    let mut scenario = main_phase();
    let baloth = card(&mut scenario, P1, "Rumbling Baloth", Zone::Battlefield);
    let courser = card(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    for name in ["Grizzly Bears", "Savannah Lions", "Walking Corpse"] {
        card(&mut scenario, P1, name, Zone::Library);
    }
    let forest = scenario.add_land_to_library_top(P1, "Forest").id();
    let command = free_spell(
        &mut scenario,
        "Witherbloom Command",
        false,
        WITHERBLOOM_COMMAND,
    );
    let mut runner = scenario.build();

    let outcome = runner
        .cast(command)
        .modes(&[0, 2])
        .target_player(P1)
        .target_object(baloth)
        .resolve();

    let state = outcome.state();
    assert_resolved(state);
    assert_eq!(graveyard_size(state, P1), 3);
    assert_eq!(outcome.zone_count(P0, Zone::Hand), 0);
    assert_eq!(zone(state, forest), Zone::Graveyard);
    assert_eq!(zone(state, courser), Zone::Graveyard);
    assert_eq!(power_toughness(state, baloth), (Some(1), Some(3)));
}
