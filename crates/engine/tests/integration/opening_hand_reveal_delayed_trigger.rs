use engine::game::deck_loading::create_object_from_card_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::start_game_with_starting_player;
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{advance_until_stack_empty_and_collect_events, shared_card_db};

const SPHINX: &str = "Sphinx of Foresight";
const TANGLE: &str = "Chancellor of the Tangle";
const DROSS: &str = "Chancellor of the Dross";
const ELVES: &str = "Llanowar Elves";

fn add_sphinx(scenario: &mut GameScenario, player: PlayerId) {
    scenario
        .add_creature_to_library_top(player, SPHINX, 4, 4)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .with_subtypes(vec!["Sphinx"])
        .from_oracle_text_with_keywords(
            &["flying"],
            "You may reveal this card from your opening hand. If you do, scry 3 at the beginning of your first upkeep.\nFlying\nAt the beginning of your upkeep, scry 1.",
        );
}

fn add_tangle(scenario: &mut GameScenario, player: PlayerId) {
    scenario
        .add_creature_to_library_top(player, TANGLE, 6, 7)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{G}{G}{G}"))
        .with_subtypes(vec!["Phyrexian", "Beast"])
        .from_oracle_text_with_keywords(
            &["reach", "vigilance"],
            "You may reveal this card from your opening hand. If you do, at the beginning of your first main phase of the game, add {G}.\nReach, vigilance",
        );
}

fn opening_game(scenario: GameScenario, starter: PlayerId, p1_cards: &[&str]) -> GameRunner {
    let db = shared_card_db().expect("printed card fixture");
    let forest = db.get_face_by_name("Forest").expect("Forest fixture");
    let mut runner = scenario.build();
    let state = runner.state_mut();
    for name in p1_cards {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("missing {name} fixture"));
        create_object_from_card_face(state, face, P1);
    }
    // Draw the entire initial libraries to guarantee the relevant opening hands.
    for player in [P0, P1] {
        while state.players[player.0 as usize].library.len() < 7 {
            create_object_from_card_face(state, forest, player);
        }
    }
    state.waiting_for = start_game_with_starting_player(state, starter).waiting_for;
    // Leave enough library cards for a first-turn draw and two overlapping
    // scry choices with distinguishable object IDs.
    for player in [P0, P1] {
        for _ in 0..5 {
            create_object_from_card_face(state, forest, player);
        }
    }
    for _ in 0..2 {
        let WaitingFor::MulliganDecision { pending, .. } = &runner.state().waiting_for else {
            panic!("expected a real opening-hand keep decision");
        };
        let player = pending[0].player;
        let state = runner.state_mut();
        state.waiting_for = engine::game::apply(
            state,
            player,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        )
        .expect("keep opening hand")
        .waiting_for;
    }
    runner
}

fn reveal(runner: &mut GameRunner, player: PlayerId, name: &str, accept: bool) {
    let WaitingFor::OptionalEffectChoice {
        player: chooser,
        source_id,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected a pregame reveal offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(chooser, player);
    assert_eq!(runner.state().objects[&source_id].name, name);
    assert_eq!(runner.state().objects[&source_id].zone, Zone::Hand);
    assert!(runner.state().resolving_begin_game_abilities);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer reveal offer");
}

fn reach_phase(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..40 {
        let state = runner.state();
        if state.active_player == player && state.phase == phase {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt before {player:?}'s {phase:?}: {other:?}"),
        };
        runner.act(action).expect("advance to desired phase");
    }
    panic!("did not reach {player:?}'s {phase:?}");
}

fn scry_three(runner: &GameRunner) -> Vec<ObjectId> {
    let WaitingFor::ScryChoice { player, cards } = &runner.state().waiting_for else {
        panic!("expected scry choice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    assert_eq!(cards.len(), 3);
    cards.clone()
}

fn assert_idle_priority(runner: &GameRunner, player: PlayerId) {
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
}

#[test]
fn sphinx_waits_for_the_revealing_players_first_upkeep() {
    let mut scenario = GameScenario::new();
    add_sphinx(&mut scenario, P1);
    let mut runner = opening_game(scenario, P0, &[]);
    reveal(&mut runner, P1, SPHINX, true);
    reach_phase(&mut runner, P0, Phase::Upkeep);
    assert_idle_priority(&runner, P0);
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    reach_phase(&mut runner, P1, Phase::Upkeep);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().delayed_triggers.is_empty());
    advance_until_stack_empty_and_collect_events(&mut runner);
    let cards = scry_three(&runner);
    runner
        .act(GameAction::SelectCards { cards })
        .expect("complete scry");
    assert_idle_priority(&runner, P1);
}

#[test]
fn declining_the_sphinx_reveal_skips_the_scry() {
    let mut scenario = GameScenario::new();
    add_sphinx(&mut scenario, P1);
    let mut runner = opening_game(scenario, P0, &[]);
    reveal(&mut runner, P1, SPHINX, false);
    reach_phase(&mut runner, P1, Phase::Upkeep);
    assert_idle_priority(&runner, P1);
    assert!(runner.state().delayed_triggers.is_empty());
}

#[test]
fn tangle_adds_spendable_mana_when_its_main_phase_trigger_resolves() {
    let mut scenario = GameScenario::new();
    add_tangle(&mut scenario, P1);
    let mut runner = opening_game(scenario, P0, &[ELVES]);
    reveal(&mut runner, P1, TANGLE, true);
    reach_phase(&mut runner, P0, Phase::PreCombatMain);
    assert_idle_priority(&runner, P0);
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    // CR 605.1b: A phase-start trigger uses the stack before producing mana.
    reach_phase(&mut runner, P1, Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().players[1].mana_pool.total(), 0);
    advance_until_stack_empty_and_collect_events(&mut runner);
    assert_idle_priority(&runner, P1);
    assert_eq!(
        runner.state().players[1]
            .mana_pool
            .count_color(ManaType::Green),
        1
    );

    let elves = runner.state().players[1]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == ELVES)
        .expect("Llanowar Elves remains in the opening hand");
    let outcome = runner.cast(elves).resolve();
    assert_eq!(outcome.mana_pool_total(P1), 0);
    assert!(outcome
        .find_object(|object| object.name == ELVES && object.zone == Zone::Battlefield)
        .is_some());
    assert_idle_priority(&runner, P1);
}

#[test]
fn dross_fires_on_the_starters_first_upkeep() {
    let mut scenario = GameScenario::new();
    scenario
        .add_creature_to_library_top(P1, DROSS, 6, 6)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{B}{B}{B}"))
        .with_subtypes(vec!["Phyrexian", "Vampire"])
        .from_oracle_text_with_keywords(
        &["flying", "lifelink"],
        "You may reveal this card from your opening hand. If you do, at the beginning of the first upkeep, each opponent loses 3 life, then you gain life equal to the life lost this way.\nFlying, lifelink",
    );
    let mut runner = opening_game(scenario, P0, &[]);
    reveal(&mut runner, P1, DROSS, true);
    reach_phase(&mut runner, P0, Phase::Upkeep);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().players[0].life, 20);
    advance_until_stack_empty_and_collect_events(&mut runner);
    assert_idle_priority(&runner, P0);
    assert_eq!(runner.state().players[0].life, 17);
    assert_eq!(runner.state().players[1].life, 23);
}

#[test]
fn two_sphinxes_scry_separately_using_the_updated_library() {
    let mut scenario = GameScenario::new();
    add_sphinx(&mut scenario, P1);
    add_sphinx(&mut scenario, P1);
    let mut runner = opening_game(scenario, P0, &[]);
    reveal(&mut runner, P1, SPHINX, true);
    reveal(&mut runner, P1, SPHINX, true);
    assert_eq!(runner.state().delayed_triggers.len(), 2);
    reach_phase(&mut runner, P1, Phase::Upkeep);
    advance_until_stack_empty_and_collect_events(&mut runner);
    let first = scry_three(&runner);
    assert_eq!(runner.state().stack.len(), 1);
    let kept = vec![first[2], first[0]];
    runner
        .act(GameAction::SelectCards {
            cards: kept.clone(),
        })
        .expect("reorder two and bottom one");

    advance_until_stack_empty_and_collect_events(&mut runner);
    let second = scry_three(&runner);
    assert_eq!(second[..2], kept);
    assert!(!second.contains(&first[1]));
    runner
        .act(GameAction::SelectCards { cards: second })
        .expect("complete the second scry");
    assert_idle_priority(&runner, P1);
}

#[test]
fn pregame_reveal_offers_start_with_the_starting_seat() {
    // P1 starts to distinguish starter-first ordering from seat-index ordering.
    let mut scenario = GameScenario::new();
    add_sphinx(&mut scenario, P0);
    add_tangle(&mut scenario, P1);
    let mut runner = opening_game(scenario, P1, &[]);
    reveal(&mut runner, P1, TANGLE, false);
    reveal(&mut runner, P0, SPHINX, false);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_idle_priority(&runner, P1);
}
