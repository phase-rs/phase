//! Sphinx's Tutelage: "If two nonland cards that share a color were milled this
//! way, repeat this process." (CR 608.2c). The type word narrows which of the
//! milled cards (CR 701.17a) are compared.

use super::support::shared_card_db;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::{PlayerId, TargetRef};

const P2: PlayerId = PlayerId(2);

const TUTELAGE: &str = "Whenever you draw a card, target opponent mills two cards. If two nonland cards that share a color were milled this way, repeat this process.\n{5}{U}: Draw a card, then discard a card.";

/// P0 draws once in the draw step and targets P1, whose library is `p1_top`
/// (top first). Asserts that exactly the first `milled` of them were milled.
fn assert_milled(p1_top: &[&str], milled: usize) {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Untap);
    scenario.add_enchantment_from_oracle(P0, "Sphinx's Tutelage", TUTELAGE);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let cards: Vec<ObjectId> = p1_top
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Library, db))
        .collect();
    let bystander = scenario.add_real_card(P2, "Forest", Zone::Library, db);
    let mut runner = scenario.build();

    runner.advance_to_upkeep();
    runner.advance_to_phase(Phase::Draw);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());

    for (index, id) in cards.iter().enumerate() {
        let expected = if index < milled {
            Zone::Graveyard
        } else {
            Zone::Library
        };
        assert_eq!(
            runner.state().objects[id].zone,
            expected,
            "card {index} of {p1_top:?}"
        );
    }
    assert_eq!(runner.state().objects[&bystander].zone, Zone::Library);
}

#[test]
fn tutelage_parses_without_unimplemented() {
    let parsed = parse_oracle_text(
        TUTELAGE,
        "Sphinx's Tutelage",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    assert!(!parsed.triggers.is_empty());
    let debug = format!("{parsed:?}");
    assert!(!debug.contains("Unimplemented"), "{debug}");
}

#[test]
fn tutelage_repeats_for_a_shared_color_and_stops_without_one() {
    assert_milled(
        &[
            "Grizzly Bears",
            "Centaur Courser",
            "Hill Giant",
            "Grizzly Bears",
            "Forest",
            "Forest",
        ],
        4,
    );
}

#[test]
fn tutelage_does_not_count_a_land_that_shares_a_color() {
    assert_milled(&["Dryad Arbor", "Grizzly Bears", "Forest", "Forest"], 2);
}

#[test]
fn tutelage_does_not_repeat_for_two_colorless_cards() {
    assert_milled(&["Ornithopter", "Ornithopter", "Forest", "Forest"], 2);
}
