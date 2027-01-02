//! Regression tests for GitHub issue #13086 (Neheb, Dreadhorde Champion) and
//! the other abilities that discard and then read "that many".
//!
//! "Discard any number of cards. If you do, draw that many cards": "that many"
//! is the number discarded (CR 608.2c), not the amount of the event that made
//! the ability trigger (the combat damage, or a Saga's lore counter).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;

// Verbatim Oracle text (MTGJSON). The `\u{2014}` escapes are the printed
// em-dashes.
const NEHEB: &str = "Trample\nWhenever Neheb deals combat damage to a player or planeswalker, you may discard any number of cards. If you do, draw that many cards and add that much {R}. Until end of turn, you don't lose this mana as steps and phases end.";

const BARBED_SHOCKER: &str = "Trample, haste\nWhenever this creature deals damage to a player, that player discards all the cards in their hand, then draws that many cards.";

const FABLE: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} Create a 2/2 red Goblin Shaman creature token with \"Whenever this token attacks, create a Treasure token.\"\nII \u{2014} You may discard up to two cards. If you do, draw that many cards.\nIII \u{2014} Exile this Saga, then return it to the battlefield transformed under your control.";

/// Stage P0 with `hand` named cards and a library deep enough for any draw.
fn stage_hand_and_library(scenario: &mut GameScenario, hand: usize) -> Vec<ObjectId> {
    for _ in 0..10 {
        scenario.add_card_to_library_top(P0, "Library Card");
    }
    (0..hand)
        .map(|_| scenario.add_card_to_hand(P0, "Hand Card"))
        .collect()
}

/// Resolve the stack, accepting the "you may" and discarding `discard`.
fn resolve_discarding(runner: &mut GameRunner, discard: &[ObjectId]) {
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the discard");
            }
            WaitingFor::DiscardChoice { .. } | WaitingFor::EffectZoneChoice { .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: discard.to_vec(),
                    })
                    .expect("choose the discards");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the ability did not finish resolving");
}

fn hand_size(runner: &GameRunner) -> usize {
    runner.state().players[usize::from(P0.0)].hand.len()
}

fn library_size(runner: &GameRunner) -> usize {
    runner.state().players[usize::from(P0.0)].library.len()
}

fn red_mana(runner: &GameRunner) -> usize {
    runner.state().players[usize::from(P0.0)]
        .mana_pool
        .count_color(ManaType::Red)
}

/// Attack P1 unblocked and stop once the damage trigger is on the stack.
fn attack_until_damage_trigger(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("attack");
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return,
        }
    }
    panic!("no damage trigger");
}

fn neheb_after_discarding(discarded: usize) -> GameRunner {
    neheb_after_discarding_with(discarded, |_| {})
}

fn neheb_after_discarding_with(
    discarded: usize,
    extra: impl FnOnce(&mut GameScenario),
) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let neheb = scenario
        .add_creature_from_oracle(P0, "Neheb, Dreadhorde Champion", 5, 4, NEHEB)
        .id();
    let hand = stage_hand_and_library(&mut scenario, 3);
    extra(&mut scenario);
    let mut runner = scenario.build();
    attack_until_damage_trigger(&mut runner, neheb);
    assert_eq!(
        runner.state().players[usize::from(P1.0)].life,
        15,
        "reach guard: Neheb dealt 5 combat damage"
    );
    resolve_discarding(&mut runner, &hand[..discarded]);
    runner
}

#[test]
fn neheb_draws_and_adds_mana_for_the_cards_discarded() {
    let runner = neheb_after_discarding(2);
    assert_eq!(library_size(&runner), 8, "draws 2, not the 5 damage");
    assert_eq!(hand_size(&runner), 3);
    assert_eq!(red_mana(&runner), 2);
}

#[test]
fn neheb_adds_mana_for_cards_discarded_when_the_draw_is_doubled() {
    let runner = neheb_after_discarding_with(2, |scenario| {
        scenario
            .add_creature(P0, "Thought Reflection", 0, 0)
            .as_enchantment()
            .from_oracle_text("If you would draw a card, draw two cards instead.");
    });
    assert_eq!(
        library_size(&runner),
        6,
        "reach guard: the draw was doubled"
    );
    assert_eq!(
        red_mana(&runner),
        2,
        "mana follows the discard, not the draw"
    );
}

#[test]
fn neheb_discarding_nothing_draws_and_adds_nothing() {
    let runner = neheb_after_discarding(0);
    assert_eq!(library_size(&runner), 10);
    assert_eq!(hand_size(&runner), 3);
    assert_eq!(red_mana(&runner), 0);
}

#[test]
fn barbed_shocker_player_draws_for_the_cards_they_discarded() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shocker = scenario
        .add_creature_from_oracle(P0, "Barbed Shocker", 2, 2, BARBED_SHOCKER)
        .id();
    for _ in 0..10 {
        scenario.add_card_to_library_top(P1, "Library Card");
    }
    for _ in 0..3 {
        scenario.add_card_to_hand(P1, "Hand Card");
    }
    let mut runner = scenario.build();
    attack_until_damage_trigger(&mut runner, shocker);
    resolve_discarding(&mut runner, &[]);

    let defender = &runner.state().players[usize::from(P1.0)];
    assert_eq!(
        defender.graveyard.len(),
        3,
        "reach guard: the hand was discarded"
    );
    assert_eq!(defender.hand.len(), 3, "draws 3, not the 2 damage");
    assert_eq!(defender.library.len(), 7);
}

#[test]
fn fable_chapter_two_draws_for_the_cards_discarded() {
    let mut scenario = GameScenario::new();
    let saga = scenario
        .add_creature(P0, "Fable of the Mirror-Breaker", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(FABLE)
        .id();
    let hand = stage_hand_and_library(&mut scenario, 3);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&saga)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 1);
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    let library_before = library_size(&runner);
    let hand_before = hand_size(&runner);

    resolve_discarding(&mut runner, &hand[..2]);

    assert_eq!(library_before - library_size(&runner), 2, "draws 2");
    assert_eq!(hand_size(&runner), hand_before);
}

/// CR 701.9a: a card whose trip to the graveyard is replaced was still discarded.
#[test]
fn neheb_counts_discards_that_are_exiled_instead() {
    let runner = neheb_after_discarding_with(2, |scenario| {
        scenario
            .add_creature(P0, "Rest in Peace", 0, 0)
            .as_enchantment()
            .from_oracle_text(
                "If a card or token would be put into a graveyard from anywhere, exile it instead.",
            );
    });
    assert!(
        runner.state().players[usize::from(P0.0)]
            .graveyard
            .is_empty(),
        "reach guard: the discards were exiled"
    );
    assert_eq!(library_size(&runner), 8);
    assert_eq!(red_mana(&runner), 2);
}

/// Each resolution counts its own discard, not what an earlier one discarded.
#[test]
fn neheb_with_double_strike_counts_each_discard_separately() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let text = format!("Double strike\n{NEHEB}");
    let neheb = scenario
        .add_creature_from_oracle(P0, "Neheb, Dreadhorde Champion", 5, 4, &text)
        .id();
    let hand = stage_hand_and_library(&mut scenario, 3);
    let mut runner = scenario.build();
    attack_until_damage_trigger(&mut runner, neheb);
    resolve_discarding(&mut runner, &hand[..2]);
    assert_eq!(library_size(&runner), 8, "first trigger draws 2");

    for _ in 0..32 {
        if !runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(
        runner.state().players[usize::from(P1.0)].life,
        10,
        "reach guard: the second strike dealt damage"
    );
    resolve_discarding(&mut runner, &hand[2..]);
    assert_eq!(library_size(&runner), 7, "second trigger draws 1");
}
