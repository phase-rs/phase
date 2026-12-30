//! Wishes offer the cards outside the game that have the quality they name.
//! CR 709.4 + CR 712.6a: a split card counts as both halves, a double-faced card
//! as its front face.

use std::sync::Arc;

use engine::database::ComboTable;
use engine::game::deck_loading::{resolve_player_deck_list, PlayerDeckList};
use engine::game::scenario::{GameScenario, P0};
use engine::types::game_state::{OutsideGameChoiceSource, PlayerDeckPool, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

use crate::support::shared_card_db;

/// Casts the wish, a sorcery or a creature with the given power and toughness, with
/// `sideboard` outside the game and returns the names of the sideboard entries it offers.
fn offered(
    wish: &str,
    creature: Option<(i32, i32)>,
    oracle_text: &str,
    sideboard: &[&str],
) -> Vec<String> {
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

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut card = match creature {
        Some((power, toughness)) => {
            scenario.add_creature_to_hand_from_oracle(P0, wish, power, toughness, oracle_text)
        }
        None => scenario.add_spell_to_hand_from_oracle(P0, wish, false, oracle_text),
    };
    let spell = card.with_mana_cost(ManaCost::zero()).id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(deck.sideboard),
        ..Default::default()
    }];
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
            None,
            "You may reveal a multicolored card you own from outside the game and put it into your hand. Exile Glittering Wish.",
            &["Watchwolf", "Destined // Lead", "Llanowar Elves", "Sol Ring"],
        ),
        ["Watchwolf", "Destined"]
    );
}

/// CR 709.4c + CR 712.6a: Destined // Lead is an instant and a sorcery. Bala Ged
/// Sanctuary is the land face of a card whose front face is a sorcery.
#[test]
fn burning_wish_reads_the_whole_card() {
    assert_eq!(
        offered(
            "Burning Wish",
            None,
            "You may reveal a sorcery card you own from outside the game and put it into your hand. Exile Burning Wish.",
            &["Pyroclasm", "Destined // Lead", "Bala Ged Sanctuary", "Lightning Bolt"],
        ),
        ["Pyroclasm", "Destined", "Bala Ged Sanctuary"]
    );
}

/// CR 709.4b: Beck // Call is white because Call's mana cost is, although Beck is
/// only green and blue.
#[test]
fn wizened_arbiter_offers_a_split_card_with_one_white_half() {
    assert_eq!(
        offered(
            "Wizened Arbiter",
            Some((2, 1)),
            "When Wizened Arbiter enters, you may reveal a white card you own from outside the game. If you do, exchange that card with a card in your hand.",
            &["Beck // Call", "Savannah Lions", "Llanowar Elves"],
        ),
        ["Beck", "Savannah Lions"]
    );
}
