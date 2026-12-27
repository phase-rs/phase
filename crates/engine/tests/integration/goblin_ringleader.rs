//! Goblin Ringleader ("When this creature enters, reveal the top four cards of your library. Put
//! all Goblin cards revealed this way into your hand and the rest on the bottom of your library in
//! any order."), driven as the printed card from cast to priority.
//!
//! The same partition is printed on Sylvan Messenger, Grave Defiler, Kavu Howler, Enlistment
//! Officer, Tidal Courier and Garruk, Caller of Beasts with another subject. What the rows below
//! pin is the second half of the sentence: every card that is not taken goes to the bottom, below
//! the cards that were never revealed, in the order its owner names (CR 401.4).

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::LibraryPosition;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// P0 holds `hand` and enough red mana to cast it, over `library` (top first). The creature-type
/// catalog is seeded from the card database, as starting a game does.
fn table(hand: &[&str], library: &[&str]) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..12)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut add = |names: &[&str], zone| -> Vec<ObjectId> {
        names
            .iter()
            .map(|name| scenario.add_real_card(P0, name, zone, db()))
            .collect()
    };
    let hand = add(hand, Zone::Hand);
    let library = add(library, Zone::Library);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    (runner, hand, library)
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_unstable();
    ids
}

fn hand(runner: &GameRunner) -> Vec<ObjectId> {
    sorted(
        runner.state().players[P0.0 as usize]
            .hand
            .iter()
            .copied()
            .collect(),
    )
}

/// P0 is asked to order exactly `rest` on the bottom of their library, all of it.
fn assert_bottom_order_prompt(runner: &GameRunner, rest: &[ObjectId]) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        library_position,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the CR 401.4 ordering prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "the owner of the cards arranges them");
    assert_eq!(sorted(cards.clone()), sorted(rest.to_vec()));
    assert_eq!(
        (*count, *min_count, *up_to),
        (rest.len(), rest.len(), false),
        "every remaining card is placed"
    );
    assert_eq!(*library_position, Some(LibraryPosition::Bottom));
}

/// Nothing is left to resolve and P0 has priority.
fn assert_settled(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.stack.is_empty(), "stack: {:?}", state.stack);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "expected P0's priority, got {:?}",
        state.waiting_for
    );
}

/// CR 608.2c + CR 205.3m + CR 401.4: the Goblin cards among the top four go to hand — a Goblin
/// creature and the Kindred sorcery Grub's Command alike, since "Goblin card" names a subtype, which
/// kindreds share with creatures, not a card type — and P0 orders the other two under the cards that
/// were not revealed. Both orders are played, so a fixed or ignored order fails one of them. The
/// fifth card is a Goblin that was not revealed, and stays.
#[test]
fn goblins_go_to_hand_and_the_rest_to_the_bottom_in_the_chosen_order() {
    for flip in [false, true] {
        let (mut runner, spells, lib) = table(
            &["Goblin Ringleader"],
            &[
                "Forest",
                "Goblin Piker",
                "Grizzly Bears",
                "Grub's Command",
                "Raging Goblin",
                "Mountain",
            ],
        );
        runner.cast(spells[0]).resolve();
        assert_eq!(runner.state().objects[&spells[0]].zone, Zone::Battlefield);
        assert_eq!(hand(&runner), sorted(vec![lib[1], lib[3]]));
        assert_bottom_order_prompt(&runner, &[lib[0], lib[2]]);

        let mut order = vec![lib[0], lib[2]];
        if flip {
            order.reverse();
        }
        runner
            .act(GameAction::SelectCards {
                cards: order.clone(),
            })
            .expect("the owner submits their order");
        assert_settled(&runner);
        assert_eq!(
            library(&runner),
            vec![lib[4], lib[5], order[0], order[1]],
            "the rest is below the unrevealed cards, in the chosen order"
        );
        assert_eq!(hand(&runner), sorted(vec![lib[1], lib[3]]));
    }
}

/// CR 701.20a + CR 401.4 + CR 701.20d: all four cards are shown to the opponent and the fifth is
/// not; the order the rest goes back in is not revealed, and a reordered card stops being revealed.
/// The ordering prompt sent to the opponent holds placeholders instead of card ids, and once the
/// cards are placed the opponent sees neither them nor their order.
#[test]
fn the_reveal_is_public_and_the_bottom_order_is_not() {
    let (mut runner, spells, lib) = table(
        &["Goblin Ringleader"],
        &[
            "Forest",
            "Goblin Piker",
            "Grizzly Bears",
            "Shock",
            "Mountain",
        ],
    );
    runner.cast(spells[0]).resolve();
    assert_bottom_order_prompt(&runner, &[lib[0], lib[2], lib[3]]);

    let opponent = filter_state_for_viewer(runner.state(), P1);
    for id in [lib[0], lib[1], lib[2], lib[3]] {
        assert_eq!(
            opponent.objects[&id].name,
            runner.state().objects[&id].name,
            "a revealed card stays shown while the ability resolves"
        );
    }
    assert_eq!(opponent.objects[&lib[4]].name, HIDDEN_CARD_NAME);
    let WaitingFor::EffectZoneChoice { cards, .. } = &opponent.waiting_for else {
        panic!("the opponent sees that P0 is ordering cards");
    };
    assert_eq!(*cards, vec![ObjectId(0); 3]);

    runner
        .act(GameAction::SelectCards {
            cards: vec![lib[3], lib[0], lib[2]],
        })
        .expect("the owner submits their order");
    assert_settled(&runner);
    assert_eq!(library(&runner), vec![lib[4], lib[3], lib[0], lib[2]]);
    let opponent = filter_state_for_viewer(runner.state(), P1);
    for id in library(&runner) {
        assert_eq!(opponent.objects[&id].name, HIDDEN_CARD_NAME);
    }
    let shown: Vec<ObjectId> = opponent.players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(
        shown,
        sorted(library(&runner)),
        "the opponent's view lists the hidden cards by id, not in library order"
    );
}

/// CR 702.73a: a card with changeling is a Goblin card, so it is taken; the one card left has no
/// order to choose and goes straight to the bottom.
#[test]
fn a_changeling_is_taken_and_a_single_remaining_card_needs_no_order() {
    let (mut runner, spells, lib) = table(
        &["Goblin Ringleader"],
        &[
            "Forest",
            "Woodland Changeling",
            "Goblin Piker",
            "Raging Goblin",
            "Mountain",
        ],
    );
    runner.cast(spells[0]).resolve();
    assert_settled(&runner);
    assert_eq!(hand(&runner), sorted(vec![lib[1], lib[2], lib[3]]));
    assert_eq!(library(&runner), vec![lib[4], lib[0]]);
}

/// With no Goblin card among the four, nothing is taken and all four are ordered. Three cards of a
/// four-card reveal would leave one on top.
#[test]
fn with_no_goblin_all_four_cards_are_ordered_on_the_bottom() {
    let (mut runner, spells, lib) = table(
        &["Goblin Ringleader"],
        &[
            "Forest",
            "Grizzly Bears",
            "Shock",
            "Lightning Bolt",
            "Mountain",
        ],
    );
    runner.cast(spells[0]).resolve();
    assert_bottom_order_prompt(&runner, &lib[..4]);
    let order = vec![lib[2], lib[0], lib[3], lib[1]];
    runner
        .act(GameAction::SelectCards {
            cards: order.clone(),
        })
        .expect("the owner submits their order");
    assert_settled(&runner);
    assert!(hand(&runner).is_empty());
    assert_eq!(library(&runner)[0], lib[4]);
    assert_eq!(library(&runner)[1..], order);
}

/// CR 608.2c: "revealed this way" names this ability's own reveal. The first Ringleader empties a
/// two-card library of Goblins, one of which is then cast; the second Ringleader reveals nothing,
/// so the Goblin on the battlefield is not returned to hand by the earlier reveal.
#[test]
fn a_second_ringleader_over_an_empty_library_moves_nothing() {
    let (mut runner, spells, lib) = table(
        &["Goblin Ringleader", "Goblin Ringleader"],
        &["Raging Goblin", "Goblin Piker"],
    );
    runner.cast(spells[0]).resolve();
    assert_settled(&runner);
    assert_eq!(hand(&runner), sorted(vec![spells[1], lib[0], lib[1]]));
    assert!(library(&runner).is_empty());

    runner.cast(lib[0]).resolve();
    assert_eq!(runner.state().objects[&lib[0]].zone, Zone::Battlefield);
    runner.cast(spells[1]).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&spells[1]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&lib[0]].zone, Zone::Battlefield);
    assert_eq!(hand(&runner), vec![lib[1]]);
    assert!(library(&runner).is_empty());
}
