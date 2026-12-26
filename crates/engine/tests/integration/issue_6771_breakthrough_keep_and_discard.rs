//! Issue #6771 — Breakthrough drew four cards and discarded nothing.
//!
//! "Choose X cards in your hand and discard the rest" keeps X cards of the
//! player's choice and discards all others, so the engine asks for the
//! `hand - X` cards to discard (CR 701.9b). Monomania is the same instruction
//! with a keep count of one, chosen by a target player.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BREAKTHROUGH_ORACLE: &str =
    "Draw four cards, then choose X cards in your hand and discard the rest.";
const MONOMANIA_ORACLE: &str = "Target player chooses a card in their hand and discards the rest.";

fn mana(color: ManaType, amount: u32) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[usize::from(player.0)]
        .hand
        .iter()
        .copied()
        .collect()
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {}",
        runner.waiting_for_kind()
    );
}

struct Breakthrough {
    runner: GameRunner,
    spell: ObjectId,
    /// The one card in P0's hand besides Breakthrough.
    held: ObjectId,
}

/// P0 holds Breakthrough and one other card and has exactly four library cards
/// and Magmakin Artillerist; P1 holds six cards.
fn breakthrough_board(x: u32) -> Breakthrough {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_real_card(P0, "Magmakin Artillerist", Zone::Battlefield, db);
    let held = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    for name in ["Forest", "Divination", "Grizzly Bears", "Counterspell"] {
        scenario.add_real_card(P0, name, Zone::Library, db);
    }
    for _ in 0..6 {
        scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Breakthrough", false, BREAKTHROUGH_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Blue, x + 1));

    Breakthrough {
        runner: scenario.build(),
        spell,
        held,
    }
}

#[test]
fn breakthrough_keeps_x_cards_and_discards_the_rest() {
    let Breakthrough {
        mut runner,
        spell,
        held,
    } = breakthrough_board(2);
    let opponent_hand = hand(&runner, P1);

    runner.cast(spell).x(2).resolve();

    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected DiscardChoice, got {}", runner.waiting_for_kind());
    };
    let in_hand = hand(&runner, P0);
    assert_eq!(player, P0);
    assert_eq!(count, 3);
    assert!(!up_to);
    assert_eq!(in_hand.len(), 5, "the drawn cards are in hand");
    assert_eq!(cards.len(), 5);
    assert!(in_hand.iter().all(|card| cards.contains(card)));

    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: cards[..2].to_vec(),
            })
            .is_err(),
        "exactly three cards must be discarded"
    );

    let drawn: Vec<ObjectId> = in_hand.iter().copied().filter(|&c| c != held).collect();
    let discarded = vec![held, drawn[0], drawn[1]];
    runner
        .act(GameAction::SelectCards {
            cards: discarded.clone(),
        })
        .expect("discard three cards");
    runner.advance_until_stack_empty();

    for &card in &discarded {
        assert_eq!(zone_of(&runner, card), Zone::Graveyard);
    }
    let kept = hand(&runner, P0);
    assert_eq!(kept.len(), 2);
    assert!(drawn[2..].iter().all(|card| kept.contains(card)));
    assert_eq!(hand(&runner, P1), opponent_hand);
    assert_eq!(runner.life(P1), 17, "Magmakin saw three real discards");
    assert_settled(&runner);
}

#[test]
fn breakthrough_with_x_zero_discards_the_whole_hand() {
    let Breakthrough {
        mut runner, spell, ..
    } = breakthrough_board(0);

    // The cast driver stops at any `DiscardChoice`, so settling proves that no
    // prompt was raised.
    runner.cast(spell).x(0).resolve();

    assert_settled(&runner);
    assert!(hand(&runner, P0).is_empty());
    // The five discarded cards and Breakthrough itself.
    assert_eq!(runner.state().players[0].graveyard.len(), 6);
    assert_eq!(runner.life(P1), 15);
}

#[test]
fn breakthrough_keeps_a_hand_of_x_or_fewer_whole() {
    // Reach guard: one below the hand size still asks for one discard.
    let Breakthrough {
        mut runner, spell, ..
    } = breakthrough_board(4);
    runner.cast(spell).x(4).resolve();
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected DiscardChoice, got {}", runner.waiting_for_kind());
    };
    assert_eq!((player, count), (P0, 1));
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[0]],
        })
        .expect("discard one card");
    runner.advance_until_stack_empty();
    assert_eq!(hand(&runner, P0).len(), 4);
    assert_eq!(runner.life(P1), 19);
    assert_settled(&runner);

    for x in [5, 6] {
        let Breakthrough {
            mut runner, spell, ..
        } = breakthrough_board(x);

        runner.cast(spell).x(x).resolve();

        assert_settled(&runner);
        assert_eq!(hand(&runner, P0).len(), 5, "X = {x}");
        assert_eq!(runner.life(P1), 20, "X = {x}");
    }
}

/// P0 casts Monomania holding five other cards; P1 holds `target_hand` cards.
fn monomania_board(target_hand: usize) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    for _ in 0..5 {
        scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    }
    for _ in 0..target_hand {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Monomania", false, MONOMANIA_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 3,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Black, 5));

    (scenario.build(), spell)
}

#[test]
fn monomania_target_player_keeps_one_card() {
    let (mut runner, spell) = monomania_board(4);
    let target_hand = hand(&runner, P1);

    runner.cast(spell).target_player(P1).resolve();

    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected DiscardChoice, got {}", runner.waiting_for_kind());
    };
    assert_eq!((player, count), (P1, 3));
    assert_eq!(cards.len(), 4);
    let caster_hand = hand(&runner, P0);
    runner
        .act(GameAction::SelectCards {
            cards: target_hand[1..].to_vec(),
        })
        .expect("discard three cards");
    runner.advance_until_stack_empty();

    assert_eq!(hand(&runner, P1), vec![target_hand[0]]);
    assert_eq!(caster_hand.len(), 5);
    assert_eq!(hand(&runner, P0), caster_hand);
    assert_settled(&runner);
}

/// Ruling (2011-09-22): "If there are one or zero cards in the player's hand,
/// they will discard no cards."
#[test]
fn monomania_discards_nothing_from_a_hand_of_one_or_none() {
    for size in [1, 0] {
        let (mut runner, spell) = monomania_board(size);
        let target_hand = hand(&runner, P1);

        runner.cast(spell).target_player(P1).resolve();

        assert_settled(&runner);
        assert_eq!(hand(&runner, P1), target_hand, "hand of {size}");
        assert_eq!(hand(&runner, P0).len(), 5);
    }
}
