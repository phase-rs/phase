//! Runtime regression for #2349 — Fertile Thicket reveal-to-top.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const THICKET: &str = "This land enters tapped.\nWhen this land enters, you may look at the top five cards of your library. If you do, reveal up to one basic land card from among them, then put that card on top of your library and the rest on the bottom in any order.\n{T}: Add {G}.";

#[test]
fn fertile_thicket_keeps_revealed_basic_land_on_top_and_rest_on_bottom() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let [other4, other3] = std::array::from_fn(|_| {
        scenario
            .add_creature_to_library_top(P0, "Trained Armodon", 3, 3)
            .id()
    });
    let basic_land = scenario
        .add_land_to_library_top(P0, "Forest")
        .as_basic()
        .id();
    let [other2, other1] = std::array::from_fn(|_| {
        scenario
            .add_creature_to_library_top(P0, "Trained Armodon", 3, 3)
            .id()
    });
    let object_id = scenario
        .add_land_to_hand(P0, "Fertile Thicket")
        .from_oracle_text(THICKET)
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::PlayLand { object_id, card_id })
        .unwrap();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::DigChoice {
        player: P0,
        cards,
        selectable_cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a keep choice")
    };

    assert_eq!(
        cards.as_slice(),
        [other1, other2, basic_land, other3, other4]
    );
    assert_eq!(selectable_cards.as_slice(), [basic_land]);

    // Submit the keep-selection: the revealed Forest.
    runner
        .act(GameAction::SelectCards {
            cards: vec![basic_land],
        })
        .expect("selecting the revealed basic land should succeed");
    let order = [other4, other3, other2, other1];
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DigBottomOrder { player: P0, cards, .. } if cards.as_slice() == [other1, other2, other3, other4])
    );
    runner
        .act(GameAction::SelectCards {
            cards: order.to_vec(),
        })
        .unwrap();

    let state = runner.state();
    let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();

    // Fertile Thicket puts the chosen basic on top. CR 401.4 gives the owner
    // the order of the bottom pile.
    assert_eq!(library[0], basic_land);
    assert_eq!(&library[1..], order);
    assert_eq!(state.objects[&basic_land].zone, Zone::Library);
    assert!(!state.players[0].hand.contains(&basic_land));

    // CR 701.20d + CR 401.2: reordering ends the reveal for both piles.
    let caster_view = filter_state_for_viewer(state, P0);
    let opponent_view = filter_state_for_viewer(state, P1);
    for &id in &[basic_land, other1, other2, other3, other4] {
        assert!(
            !state.revealed_cards.contains(&id),
            "the reordered card {id:?} must stop being revealed; revealed_cards = {:?}",
            state.revealed_cards
        );
        assert_eq!(
            caster_view.objects[&id].name, "Hidden Card",
            "the reordered card {id:?} must not stay visible to its own controller"
        );
        assert_eq!(
            opponent_view.objects[&id].name, "Hidden Card",
            "the reordered card {id:?} must not stay visible to the opponent"
        );
    }
}
