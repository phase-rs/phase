//! An answer that puts looked-at cards back in a library arranges that library.
//! When a looked-at card is no longer in it, the arrangement the answer implies
//! is not a permutation of the library, and `apply` refuses the answer with an
//! engine error and leaves the state as it was.

use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
const CONSIDER: &str = "Surveil 1. (Look at the top card of your library. You may put it into your graveyard.)\nDraw a card.";
const INDEX: &str = "Look at the top five cards of your library, then put them back in any order.";

/// Cast `name` from hand with a six-card library and stop at its first
/// resolution prompt.
fn cast_to_prompt(name: &str, is_instant: bool, oracle: &str) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, oracle)
        .id();
    for card in ["Lib 1", "Lib 2", "Lib 3", "Lib 4", "Lib 5", "Lib 6"] {
        scenario.add_card_to_library_top(P0, card);
    }
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
    runner.advance_until_stack_empty();
    runner
}

/// Move a looked-at card from the library to its owner's hand under the open
/// prompt, keeping its id, so the prompt still names it.
fn pull_from_library(runner: &mut GameRunner, card: ObjectId) {
    let state = runner.state_mut();
    remove_from_zone(state, card, Zone::Library, P0);
    add_to_zone(state, card, Zone::Hand, P0);
    state.objects.get_mut(&card).unwrap().zone = Zone::Hand;
}

fn assert_refused_unchanged(runner: &mut GameRunner, answer: Vec<ObjectId>) {
    let before = serde_json::to_value(runner.state()).unwrap();
    let result = runner.act(GameAction::SelectCards { cards: answer });
    assert!(
        matches!(&result, Err(EngineError::InvalidAction(reason)) if reason.contains("not a permutation")),
        "a non-permutation arrangement must be refused, got {result:?}"
    );
    assert_eq!(
        serde_json::to_value(runner.state()).unwrap(),
        before,
        "a refused arrangement leaves the state unchanged"
    );
}

#[test]
fn scry_answer_naming_a_card_outside_the_library_is_refused() {
    let mut runner = cast_to_prompt("Opt", true, OPT);
    let WaitingFor::ScryChoice { player, cards } = runner.state().waiting_for.clone() else {
        panic!(
            "Opt must pause at ScryChoice, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 1, "Scry 1 looks at one card");

    pull_from_library(&mut runner, cards[0]);
    assert_refused_unchanged(&mut runner, cards);
}

#[test]
fn surveil_answer_keeping_a_card_outside_the_library_is_refused() {
    let mut runner = cast_to_prompt("Consider", true, CONSIDER);
    let WaitingFor::SurveilChoice { player, cards } = runner.state().waiting_for.clone() else {
        panic!(
            "Consider must pause at SurveilChoice, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 1, "Surveil 1 looks at one card");

    pull_from_library(&mut runner, cards[0]);
    assert_refused_unchanged(&mut runner, cards);
}

#[test]
fn dig_reorder_answer_naming_a_card_outside_the_library_is_refused() {
    let mut runner = cast_to_prompt("Index", false, INDEX);
    let WaitingFor::DigChoice {
        player,
        cards,
        kept_destination,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Index must pause at DigChoice, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 5, "Index looks at the top five cards");
    assert_eq!(kept_destination, Some(Zone::Library));

    pull_from_library(&mut runner, cards[0]);
    let mut answer = cards;
    answer.reverse();
    assert_refused_unchanged(&mut runner, answer);
}
