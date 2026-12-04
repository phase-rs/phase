//! Connive payoff "that creature" referent (phase-rs/phase#8093, part 1).
//!
//! Glorious Purpose: "Whenever a creature you control connives, put a +1/+1
//! counter on that creature and a plan counter on this enchantment." The
//! trigger fires from the connive completion event (CR 701.50f), whose
//! recorded `subject` is the creature that connived. "That creature" is an
//! untargeted reference to the object named by the trigger condition
//! (CR 608.2k), so it must resolve to that conniver — and only to the exact
//! incarnation that connived: if it left the battlefield before conniving,
//! its last known information identifies the conniver (CR 701.50b), and a card
//! that has changed zones is a new object (CR 400.7) that receives nothing.
//!
//! CR 701.50a: connive draws, discards, and puts a +1/+1 counter on the
//! conniver if a nonland card was discarded — so a conniver that discards a
//! nonland card and then receives the payoff counter ends with two.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastOfferKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GLORIOUS_PURPOSE: &str = "Whenever a creature you control connives, put a +1/+1 counter on that creature and a plan counter on this enchantment.\nWhen the sixth plan counter is put on this enchantment, sacrifice it. If you do, exile the top four cards of your library. You may cast any number of spells from among them without paying their mana costs. Put the rest into your hand.";
const RAFFINES_INFORMANT: &str = "When this creature enters, it connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on this creature.)";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const MURDER: &str = "Destroy target creature.";

fn plan() -> CounterType {
    CounterType::Generic("plan".into())
}

fn counters(runner: &GameRunner, id: ObjectId, counter: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters
        .get(counter)
        .copied()
        .unwrap_or(0)
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0 priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "stack must be empty");
}

/// Glorious Purpose on P0's battlefield, Raffine's Informant (free) in P0's
/// hand, and `library` stacked top-first on P0's library.
fn scenario_with(library: &[&str]) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, library);
    let purpose = scenario
        .add_enchantment_from_oracle(P0, "Glorious Purpose", GLORIOUS_PURPOSE)
        .id();
    let informant = scenario
        .add_creature_to_hand_from_oracle(P0, "Raffine's Informant", 2, 1, RAFFINES_INFORMANT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    (scenario, purpose, informant)
}

/// R1: the auto-discard connive completion names the conniver, so "that
/// creature" receives the payoff counter on top of connive's own counter.
#[test]
fn auto_discard_connive_payoff_counters_the_conniver() {
    let (scenario, purpose, informant) = scenario_with(&["Lib Nonland"]);
    let mut runner = scenario.build();

    runner.cast(informant).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "the connive payoff trigger must resolve (reach guard)"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 701.50a + CR 608.2k: connive's counter plus the payoff counter on that creature"
    );
    assert_settled(&runner);
}

/// R2: the prompted `ConniveDiscard` completion site carries the same binding.
#[test]
fn prompted_connive_discard_payoff_counters_the_conniver() {
    let (mut scenario, purpose, informant) = scenario_with(&["Lib Nonland"]);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(informant).commit();
    runner.pass_both_players(); // the creature spell resolves; its ETB trigger goes on the stack
    runner.pass_both_players(); // the ETB trigger resolves: draw, then the discard prompt

    let library_card = runner.state().players[0]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Lib Nonland")
        .expect("connive drew the library card");
    match &runner.state().waiting_for {
        WaitingFor::ConniveDiscard {
            player: P0, cards, ..
        } => {
            assert_eq!(cards.len(), 2, "both cards in hand are offered: {cards:?}");
            assert!(cards.contains(&library_card), "{cards:?}");
            assert!(cards.contains(&cloudshift), "{cards:?}");
        }
        other => panic!("expected P0 ConniveDiscard, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![library_card],
        })
        .expect("discarding the drawn nonland card is legal");
    runner.advance_until_stack_empty();

    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "the connive payoff trigger must resolve (reach guard)"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 701.50a + CR 608.2k: connive's counter plus the payoff counter on that creature"
    );
    assert_settled(&runner);
}

/// R3: a conniver that left the battlefield before conniving still connives
/// and the payoff still triggers, but the card in the graveyard is a new
/// object and receives no counter (CR 701.50b + CR 400.7).
#[test]
fn departed_conniver_triggers_the_payoff_but_receives_no_counter() {
    let (mut scenario, purpose, informant) = scenario_with(&["Lib Nonland"]);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(informant).commit();
    runner.pass_both_players(); // the creature spell resolves; its ETB trigger goes on the stack
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the ETB connive trigger waits"
    );
    runner.cast(murder).target_objects(&[informant]).commit();
    runner.pass_both_players(); // Murder resolves
    assert_eq!(
        runner.state().objects[&informant].zone,
        Zone::Graveyard,
        "the Informant died before its ETB trigger resolved"
    );
    runner.pass_both_players(); // the ETB trigger resolves: LKI connive, auto-discard
    runner.pass_both_players(); // the Glorious Purpose trigger resolves

    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "the departed creature still connived, so the payoff resolved (reach guard)"
    );
    assert!(
        runner.state().objects[&informant].counters.is_empty(),
        "CR 400.7: the graveyard card is a new object and gets no counter: {:?}",
        runner.state().objects[&informant].counters
    );
    assert_settled(&runner);
}

/// R4: a blink between trigger collection and resolution makes the returned
/// Informant a new object (CR 400.7). The first payoff names the departed
/// incarnation and does nothing; the second names the returned one.
#[test]
fn blinked_conniver_only_receives_the_payoff_naming_its_new_incarnation() {
    let (mut scenario, purpose, informant) = scenario_with(&["Lib Nonland", "Lib2"]);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(informant).commit();
    runner.pass_both_players(); // the creature spell resolves; its ETB trigger goes on the stack
    runner.pass_both_players(); // the ETB trigger resolves: draw, then the discard prompt
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ConniveDiscard { player: P0, .. }
        ),
        "expected P0 ConniveDiscard, got {:?}",
        runner.state().waiting_for
    );
    let library_card = runner.state().players[0]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Lib Nonland")
        .expect("connive drew the library card");
    runner
        .act(GameAction::SelectCards {
            cards: vec![library_card],
        })
        .expect("discarding the drawn nonland card is legal");
    assert_eq!(runner.state().stack.len(), 1, "payoff #1 is on the stack");
    let first_incarnation = runner.state().objects[&informant].incarnation;

    runner
        .cast(cloudshift)
        .target_objects(&[informant])
        .commit();
    runner.pass_both_players(); // Cloudshift resolves; the re-entry ETB trigger goes on the stack
    assert_ne!(
        runner.state().objects[&informant].incarnation,
        first_incarnation,
        "CR 400.7: the returned Informant is a new object at the same id"
    );
    runner.pass_both_players(); // the re-entry ETB connives (auto-discard); payoff #2 triggers
    runner.pass_both_players(); // payoff #2 resolves
    runner.pass_both_players(); // payoff #1 resolves

    assert_eq!(
        counters(&runner, purpose, &plan()),
        2,
        "both payoff triggers resolve (reach guard)"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 400.7: own connive counter plus payoff #2; payoff #1 names the departed incarnation"
    );
    assert_settled(&runner);
}

/// R5: each of P0's Glorious Purposes binds the same conniver; P1's does not
/// trigger, because the conniver is not a creature P1 controls.
#[test]
fn each_controllers_payoff_binds_the_same_conniver() {
    let (mut scenario, purpose, informant) = scenario_with(&["Lib Nonland"]);
    let second_purpose = scenario
        .add_enchantment_from_oracle(P0, "Glorious Purpose", GLORIOUS_PURPOSE)
        .id();
    let opponent_purpose = scenario
        .add_enchantment_from_oracle(P1, "Glorious Purpose", GLORIOUS_PURPOSE)
        .id();
    let mut runner = scenario.build();

    runner.cast(informant).commit();
    runner.pass_both_players(); // the creature spell resolves; its ETB trigger goes on the stack
    runner.pass_both_players(); // the ETB trigger resolves: connive (auto-discard)
                                // The two identical P0 payoffs need no ordering prompt (measured); P1's
                                // does not trigger, so exactly two payoffs wait on the stack.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0 priority with both payoffs stacked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 2, "both P0 payoffs are stacked");
    runner.pass_both_players(); // P0 payoff resolves
    runner.pass_both_players(); // the other P0 payoff resolves

    assert_eq!(counters(&runner, purpose, &plan()), 1, "P0 payoff #1");
    assert_eq!(
        counters(&runner, second_purpose, &plan()),
        1,
        "P0 payoff #2"
    );
    assert_eq!(
        counters(&runner, opponent_purpose, &plan()),
        0,
        "P1's Glorious Purpose does not trigger on P0's creature"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        3,
        "CR 608.2k: connive's counter plus one from each of P0's payoffs"
    );
    assert_settled(&runner);
}

/// R6: the sixth plan counter sacrifices Glorious Purpose, exiles the top
/// four, opens the free-cast window, and declining puts the rest into hand.
#[test]
fn sixth_plan_counter_exiles_four_and_declined_cards_go_to_hand() {
    let (mut scenario, purpose, informant) =
        scenario_with(&["Lib Nonland", "Lib2", "Lib3", "Lib4", "Lib5"]);
    scenario.with_counter(purpose, plan(), 5);
    let mut runner = scenario.build();

    runner.cast(informant).resolve();

    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } => assert_eq!(candidates.len(), 4, "{candidates:?}"),
        other => panic!("expected P0 FreeCastWindow, got {other:?}"),
    }
    assert_eq!(
        runner.state().objects[&purpose].zone,
        Zone::Graveyard,
        "Glorious Purpose is sacrificed"
    );
    assert_eq!(runner.state().exile.len(), 4, "the top four are exiled");

    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("declining the free-cast window is legal");

    assert_eq!(
        runner.state().players[0].hand.len(),
        4,
        "the rest go into hand"
    );
    assert!(runner.state().exile.is_empty(), "nothing stays in exile");
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 701.50a + CR 608.2k: connive's counter plus the payoff counter on that creature"
    );
    assert_settled(&runner);
}
