//! CR 800.4a + CR 400.7: a look-at prompt (`DigChoice`) whose looked-at cards
//! leave the game with their departed owner is reconciled at the departure, and
//! the resolution goes on (CR 609.3 + CR 608.2c).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::LookEvidence;
use engine::types::zones::Zone;

use crate::support::left_the_game;

const P2: PlayerId = PlayerId(2);
const PORTENT: &str = "Look at the top three cards of target player's library, then put them back in any order. You may have that player shuffle.\nDraw a card at the beginning of the next turn's upkeep.";
const GONTI: &str = "Deathtouch\nWhen Gonti enters, look at the top four cards of target opponent's library, exile one of them face down, then put the rest on the bottom of that library in a random order. You may cast that card for as long as it remains exiled, and mana of any type can be spent to cast that spell.";

fn three_player_scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for card in ["A", "B", "C", "D", "E", "F"] {
            scenario.add_card_to_library_top(player, card);
        }
    }
    scenario
}

/// Asserts the open prompt is P0's `DigChoice` over P1's library and returns its cards.
fn assert_dig_choice(runner: &GameRunner, keep: usize, kept_destination: Zone) -> Vec<ObjectId> {
    let WaitingFor::DigChoice {
        player,
        library_owner,
        cards,
        keep_count,
        kept_destination: destination,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected a DigChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((player, library_owner), (P0, P1));
    assert_eq!(keep_count, keep);
    assert_eq!(destination, Some(kept_destination));
    cards
}

/// P0 casts Portent targeting P1 and stops at its arrangement prompt.
fn portent_at_prompt() -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = three_player_scenario();
    let portent = scenario
        .add_spell_to_hand_from_oracle(P0, "Portent", false, PORTENT)
        .id();
    let mut runner = scenario.build();
    runner.cast(portent).target_player(P1).commit();
    runner.advance_until_stack_empty();
    let cards = assert_dig_choice(&runner, 3, Zone::Library);
    assert_eq!(cards.len(), 3);
    assert_eq!(
        pending_look(&runner),
        Some(LookEvidence {
            library: P1,
            count: 3
        })
    );
    (runner, cards)
}

fn pending_look(runner: &GameRunner) -> Option<LookEvidence> {
    *runner
        .state()
        .active_ability_continuation()
        .expect("pending Portent continuation")
        .pending_look
        .get()
}

fn assert_portent_steps(runner: &GameRunner, count: u32) {
    use engine::game::derived_views::ClientGameStateRef;
    use serde_json::json;
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P0))).unwrap();
    let view = &wire["derived"]["choice_presentation"];
    let library = json!({"type":"Player","id":1});
    assert_eq!(
        view["question"],
        json!({"type":"ShuffleLibrary","library":library})
    );
    let done = if count == 0 {
        json!([])
    } else {
        json!([{"type":"LookAtTop","library":library,"count":count}])
    };
    assert_eq!(view["done_steps"], done);
    assert_eq!(view["later_steps"], json!([]));
}

#[test]
fn short_portent_delays_the_draw_until_next_upkeep() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Plains"])
        .with_library_top(P1, &["Swamp", "Mountain"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Portent", false, PORTENT)
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    runner.advance_until_stack_empty();
    let mut cards = assert_dig_choice(&runner, 2, Zone::Library);
    cards.reverse();
    runner
        .act(GameAction::SelectCards {
            cards: cards.clone(),
        })
        .unwrap();
    assert_portent_steps(&runner, 2);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_eq!(library_top(&runner, P1, 2), cards);
    assert!(runner.state().players[0].hand.is_empty());
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), 1);
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::Concede { player_id: player })
        .expect("a player can concede at any time");
}

fn library_top(runner: &GameRunner, player: PlayerId, n: usize) -> Vec<ObjectId> {
    runner
        .state()
        .library_of(player)
        .iter()
        .take(n)
        .copied()
        .collect()
}

#[test]
fn portent_finishes_when_the_looked_at_library_owner_concedes() {
    let (mut runner, cards) = portent_at_prompt();
    concede(&mut runner, P1);

    // CR 609.3 + CR 608.2c: nothing is left to put back, so the resolution goes
    // on to "You may have that player shuffle".
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    assert_portent_steps(&runner, 0);
    for card in &cards {
        assert!(left_the_game(runner.state(), *card));
    }

    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the shuffle");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().resolving_stack_entry.is_none());
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    // CR 800.4k: the departed P1's turn is skipped, so the delayed draw happens
    // at P2's upkeep.
    let hand_before = runner.state().players[0].hand.len();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P2);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), hand_before + 1);
}

#[test]
fn portent_prompt_shrinks_to_the_cards_still_in_the_library() {
    let (mut runner, cards) = portent_at_prompt();
    let (moved, c1, c2) = (cards[0], cards[1], cards[2]);
    // Constructed: by CR 400.3 ("If an object would go to any library … other
    // than its owner's, it goes to its owner's corresponding zone") a departure
    // takes all of a dig's cards or none, so one is moved out by hand.
    {
        let state = runner.state_mut();
        remove_from_zone(state, moved, Zone::Library, P1);
        add_to_zone(state, moved, Zone::Hand, P1);
        state.objects.get_mut(&moved).unwrap().zone = Zone::Hand;
    }
    concede(&mut runner, P2);
    assert_eq!(pending_look(&runner), None);

    let WaitingFor::DigChoice {
        cards: live,
        selectable_cards,
        keep_count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected a DigChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(live, vec![c1, c2]);
    assert_eq!(selectable_cards, vec![c1, c2]);
    assert_eq!(keep_count, 2);

    runner
        .act(GameAction::SelectCards {
            cards: vec![c2, c1],
        })
        .expect("the shrunk prompt accepts a permutation of the cards left");
    assert_eq!(library_top(&runner, P1, 2), vec![c2, c1]);
    assert_portent_steps(&runner, 0);
}

#[test]
fn portent_prompt_is_unchanged_when_a_bystander_concedes() {
    let (mut runner, cards) = portent_at_prompt();
    let prompt = runner.state().waiting_for.clone();
    let look = pending_look(&runner);
    concede(&mut runner, P2);
    assert_eq!(pending_look(&runner), look);

    assert_eq!(runner.state().waiting_for, prompt);
    let order = vec![cards[2], cards[0], cards[1]];
    runner
        .act(GameAction::SelectCards {
            cards: order.clone(),
        })
        .expect("the unchanged prompt accepts the arrangement");
    assert_eq!(library_top(&runner, P1, 3), order);
    assert_portent_steps(&runner, 3);
}

#[test]
fn gonti_trigger_finishes_when_the_looked_at_library_owner_concedes() {
    let mut scenario = three_player_scenario();
    let gonti = scenario
        .add_creature_to_hand_from_oracle(P0, "Gonti, Lord of Luxury", 2, 3, GONTI)
        .id();
    let mut runner = scenario.build();
    runner.cast(gonti).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .choose_first_legal_target()
        .expect("target an opponent");
    runner.advance_until_stack_empty();
    let cards = assert_dig_choice(&runner, 1, Zone::Exile);
    assert_eq!(cards.len(), 4);

    concede(&mut runner, P1);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().resolving_stack_entry.is_none());
    for card in &cards {
        assert!(left_the_game(runner.state(), *card));
        assert!(!runner.state().library_of(P1).contains(card));
    }
}
