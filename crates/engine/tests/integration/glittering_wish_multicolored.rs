//! Wishes offer the cards outside the game that have the quality they name.
//! CR 709.4 + CR 712.8a: a split card counts as both halves, a double-faced card
//! as its front face.

use std::sync::Arc;

use engine::database::ComboTable;
use engine::game::deck_loading::{resolve_player_deck_list, PlayerDeckList};
use engine::game::scenario::{GameScenario, P0};
use engine::types::events::GameEvent;
use engine::types::game_state::{OutsideGameChoiceSource, PlayerDeckPool, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// P0's deck with only `sideboard`, outside the game.
fn deck_pool(sideboard: &[&str]) -> PlayerDeckPool {
    let db = shared_card_db().expect("integration card fixture");
    let deck = resolve_player_deck_list(
        db,
        &ComboTable::default(),
        &PlayerDeckList {
            sideboard: sideboard.iter().map(|name| name.to_string()).collect(),
            ..Default::default()
        },
    );
    assert_eq!(deck.sideboard.len(), sideboard.len(), "every card resolves");
    PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(deck.sideboard),
        ..Default::default()
    }
}

/// Casts the wish with `sideboard` outside the game and returns the names of the
/// sideboard entries it offers.
fn offered(wish: &str, oracle_text: &str, sideboard: &[&str]) -> Vec<String> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, wish, false, oracle_text)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![deck_pool(sideboard)];
    runner.cast(spell).commit().accept_optional().resolve();

    let WaitingFor::OutsideGameChoice { choices, .. } = &runner.state().waiting_for else {
        panic!("{wish} offers nothing: {:?}", runner.state().waiting_for);
    };
    choices
        .iter()
        .map(|choice| match &choice.source {
            OutsideGameChoiceSource::Sideboard { card, .. } => card.name.clone(),
            other => panic!("not a sideboard card: {other:?}"),
        })
        .collect()
}

/// CR 105.2b + CR 709.4b: Destined // Lead is a black half and a green half, so the
/// card is multicolored although neither half is.
#[test]
fn glittering_wish_offers_exactly_the_multicolored_cards() {
    assert_eq!(
        offered(
            "Glittering Wish",
            "You may reveal a multicolored card you own from outside the game and put it into your hand. Exile Glittering Wish.",
            &["Watchwolf", "Destined // Lead", "Llanowar Elves", "Sol Ring"],
        ),
        ["Watchwolf", "Destined"]
    );
}

/// CR 709.4c + CR 712.8a: Destined // Lead is an instant and a sorcery. Bala Ged
/// Sanctuary has a sorcery front face. Search for Blex has a creature front face.
#[test]
fn burning_wish_reads_the_whole_card() {
    assert_eq!(
        offered(
            "Burning Wish",
            "You may reveal a sorcery card you own from outside the game and put it into your hand. Exile Burning Wish.",
            &["Pyroclasm", "Destined // Lead", "Bala Ged Sanctuary", "Search for Blex", "Lightning Bolt"],
        ),
        ["Pyroclasm", "Destined", "Bala Ged Sanctuary"]
    );
}

/// CR 709.4b: Beck // Call is white because Call's mana cost is, although Beck is
/// only green and blue. The wish is synthetic: no supported printed wish names a single
/// color. The nearest printed card is Wizened Arbiter.
#[test]
fn synthetic_white_wish_offers_a_split_card_with_one_white_half() {
    assert_eq!(
        offered(
            "Synthetic White Wish",
            "You may reveal a white card you own from outside the game and put it into your hand.",
            &["Beck // Call", "Savannah Lions", "Llanowar Elves"],
        ),
        ["Beck", "Savannah Lions"]
    );
}

/// CR 701.12a: with no card in hand the exchange can't be completed, so the white card
/// stays outside the game. The exchange isn't supported yet, so the trigger does nothing
/// and asks nothing; `accept_optional` accepts the "you may" if it is ever offered.
#[test]
fn wizened_arbiter_with_an_empty_hand_brings_in_no_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let arbiter = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Wizened Arbiter",
            2,
            1,
            "When Wizened Arbiter enters, you may reveal a white card you own from outside the game. If you do, exchange that card with a card in your hand.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![deck_pool(&["Savannah Lions"])];
    let outcome = runner.cast(arbiter).commit().accept_optional().resolve();

    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { player: P0 }
        ),
        "{:?}",
        outcome.final_waiting_for()
    );
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::StackResolved { object_id, .. } if *object_id != arbiter
        )),
        "the enters trigger resolved"
    );
    let state = outcome.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&arbiter].zone, Zone::Battlefield);
    assert!(state.players[0].hand.is_empty());
    assert!(state.outside_game_cards_brought_in.is_empty());
}
