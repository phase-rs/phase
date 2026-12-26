//! CR 701.17b: "A player can't mill a number of cards greater than the number of
//! cards in their library. If given the choice to do so, they can't choose to
//! take that action. If instructed to do so, they mill as many as possible."

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ANOTHER_CHANCE_TEXT: &str = "You may mill two cards. Then return up to two creature cards \
                                   from your graveyard to your hand. (To mill two cards, put the \
                                   top two cards of your library into your graveyard.)";

const SHOCK_TEXT: &str = "Shock deals 2 damage to any target.";

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

fn assert_prompted(runner: &GameRunner, chooser: PlayerId, source: ObjectId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, source_id, .. }
                if player == chooser && source_id == source
        ),
        "expected {chooser:?} to be offered the mill, got {:?}",
        runner.state().waiting_for
    );
}

/// P0 casts Another Chance with `library_cards` noncreature cards in its library.
fn cast_another_chance(library_cards: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let library = (0..library_cards)
        .map(|n| scenario.add_card_to_library_top(P0, &format!("P0 Card {n}")))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Another Chance", true, ANOTHER_CHANCE_TEXT)
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).commit().stop_at_optional().resolve();
    (runner, spell, library)
}

/// The chooser is the miller and has one card, so milling two is never offered.
#[test]
fn another_chance_offers_no_mill_past_the_choosers_library() {
    let (runner, spell, library) = cast_another_chance(1);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "milling two from a one-card library is not an option, got {:?}",
        runner.state().waiting_for
    );
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&library[0]].zone, Zone::Library);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// With two cards the mill is offered, and accepting mills both.
#[test]
fn another_chance_offers_the_mill_with_enough_cards() {
    let (mut runner, spell, library) = cast_another_chance(2);

    assert_prompted(&runner, P0, spell);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 accepts");
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    for card in library {
        assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    }
}

/// Extractor Demon's controller chooses and the target player is instructed, so
/// a one-card library is milled as far as possible.
#[test]
fn extractor_demon_offers_a_mill_the_target_player_cannot_complete() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario.add_real_card(
        P0,
        "Extractor Demon",
        Zone::Battlefield,
        shared_card_db().expect("the integration card fixture must load"),
    );
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let only = scenario.add_card_to_library_top(P1, "P1 Only Card");
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    runner
        .cast(shock)
        .target_object(bears)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);

    assert_prompted(&runner, P0, demon);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 accepts");
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&only].zone, Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&only));
}
