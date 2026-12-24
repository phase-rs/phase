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
//!
//! When Glorious Purpose is itself the conniver (Opalescence + Security Bypass)
//! and is blinked before its connive trigger resolves, the returned enchantment
//! is a new object at the same id (CR 400.7): its payoff still triggers and puts
//! a plan counter on itself, but "that creature" is the departed object, so the
//! returned one gets no +1/+1 counter.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastOfferKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GLORIOUS_PURPOSE: &str = "Whenever a creature you control connives, put a +1/+1 counter on that creature and a plan counter on this enchantment.\nWhen the sixth plan counter is put on this enchantment, sacrifice it. If you do, exile the top four cards of your library. You may cast any number of spells from among them without paying their mana costs. Put the rest into your hand.";
const RAFFINES_INFORMANT: &str = "When this creature enters, it connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on this creature.)";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const MURDER: &str = "Destroy target creature.";
const OPALESCENCE: &str = "Each other non-Aura enchantment is a creature in addition to its other types and has base power and base toughness each equal to its mana value.";
const SECURITY_BYPASS: &str = "Enchant creature\nAs long as enchanted creature is attacking alone, it can't be blocked.\nEnchanted creature has \"Whenever this creature deals combat damage to a player, it connives.\" (Its controller draws a card, then discards a card. If they discarded a nonland card, they put a +1/+1 counter on this creature.)";

fn plan() -> CounterType {
    CounterType::Generic("plan".into())
}

fn counters(runner: &GameRunner, id: ObjectId, counter: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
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
        runner.state().objects[&informant]
            .counters(Reader::Outside)
            .is_empty(),
        "CR 400.7: the graveyard card is a new object and gets no counter: {:?}",
        runner.state().objects[&informant].counters(Reader::Outside)
    );
    assert_settled(&runner);
}

/// R4: a blink between trigger collection and resolution makes the returned
/// Informant a new object (CR 400.7). Payoff #1 names the departed incarnation;
/// payoff #2, triggered by the returned Informant's own connive, names the new
/// one and resolves first. The counters are checked after each payoff resolves,
/// so a wrong binding cannot hide behind the same total.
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
    let payoff_one = runner.state().stack[0].id;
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
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        0,
        "CR 400.7: the returned Informant has none of the departed one's counters"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the re-entry ETB sits above payoff #1"
    );
    assert_ne!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(payoff_one),
        "the re-entry ETB is on top"
    );

    runner.pass_both_players(); // the re-entry ETB connives (auto-discard); payoff #2 triggers
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0 priority with both payoffs stacked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "payoff #2 sits above payoff #1"
    );
    assert_eq!(
        runner.state().stack[0].id,
        payoff_one,
        "payoff #1 is at the bottom"
    );
    assert_eq!(
        counters(&runner, purpose, &plan()),
        0,
        "no payoff has resolved yet"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        1,
        "CR 701.50a: the returned Informant's own connive counter"
    );

    runner.pass_both_players(); // payoff #2 resolves
    assert_eq!(runner.state().stack.len(), 1, "one payoff remains");
    assert_eq!(
        runner.state().stack[0].id,
        payoff_one,
        "payoff #2 resolved first; payoff #1 still waits"
    );
    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "payoff #2 resolved (reach guard)"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 608.2k: payoff #2 names the returned Informant and takes it from one to two"
    );

    runner.pass_both_players(); // payoff #1 resolves
    assert_eq!(
        counters(&runner, purpose, &plan()),
        2,
        "payoff #1 resolved (reach guard)"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 400.7: payoff #1 names the departed incarnation; the returned Informant stays at two"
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

/// The ids in `ids`, sorted, for order-independent set comparison.
fn sorted_ids<'a>(ids: impl IntoIterator<Item = &'a ObjectId>) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = ids.into_iter().copied().collect();
    ids.sort();
    ids
}

/// R6: the sixth plan counter sacrifices Glorious Purpose, exiles the top
/// four, opens the free-cast window, and declining puts the rest into hand.
/// Five cards remain after connive's draw, so the top four and the bottom four
/// differ: the cards are checked by identity, and the fifth stays in the library.
#[test]
fn sixth_plan_counter_exiles_four_and_declined_cards_go_to_hand() {
    let (mut scenario, purpose, informant) =
        scenario_with(&["Lib Nonland", "Lib2", "Lib3", "Lib4", "Lib5", "Lib6"]);
    scenario.with_counter(purpose, plan(), 5);
    let mut runner = scenario.build();

    let library: Vec<ObjectId> = runner.state().players[0].library.iter().copied().collect();
    let names: Vec<&str> = library
        .iter()
        .map(|id| runner.state().objects[id].name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Lib Nonland", "Lib2", "Lib3", "Lib4", "Lib5", "Lib6"],
        "the library is the stacked cards, top first"
    );
    let drawn = library[0];
    let top_four = sorted_ids(&library[1..5]);
    let fifth = library[5];

    runner.cast(informant).resolve();

    assert!(
        runner.state().players[0]
            .graveyard
            .iter()
            .any(|&id| id == drawn),
        "connive drew the top card and discarded it"
    );
    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } => assert_eq!(
            sorted_ids(candidates),
            top_four,
            "the window offers exactly the exiled top four"
        ),
        other => panic!("expected P0 FreeCastWindow, got {other:?}"),
    }
    assert_eq!(
        runner.state().objects[&purpose].zone,
        Zone::Graveyard,
        "Glorious Purpose is sacrificed"
    );
    assert_eq!(
        sorted_ids(&runner.state().exile),
        top_four,
        "the top four are exiled"
    );
    assert_eq!(
        sorted_ids(&runner.state().players[0].library),
        vec![fifth],
        "the fifth card stays in the library"
    );

    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("declining the free-cast window is legal");

    assert_eq!(
        sorted_ids(&runner.state().players[0].hand),
        top_four,
        "the rest go into hand"
    );
    assert!(runner.state().exile.is_empty(), "nothing stays in exile");
    assert_eq!(
        sorted_ids(&runner.state().players[0].library),
        vec![fifth],
        "the fifth card is still in the library"
    );
    assert_eq!(
        counters(&runner, informant, &CounterType::Plus1Plus1),
        2,
        "CR 701.50a + CR 608.2k: connive's counter plus the payoff counter on that creature"
    );
    assert_settled(&runner);
}

/// Opalescence, Glorious Purpose (a 2/2 under Opalescence) wearing Security
/// Bypass, and Cloudshift (free) in P0's hand when `with_cloudshift`. Returns
/// the runner with layers projected and the Aura attached, plus the ids of
/// Glorious Purpose, Security Bypass, and Cloudshift.
fn blinkable_purpose_scenario(
    with_cloudshift: bool,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Lib Nonland", "Lib2"]);
    scenario
        .add_enchantment_from_oracle(P0, "Opalescence", OPALESCENCE)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::White; 2],
        });
    let purpose = scenario
        .add_enchantment_from_oracle(P0, "Glorious Purpose", GLORIOUS_PURPOSE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    let aura = scenario
        .add_enchantment_from_oracle(P0, "Security Bypass", SECURITY_BYPASS)
        .with_subtypes(vec!["Aura"])
        .id();
    let cloudshift = with_cloudshift.then(|| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    });
    let mut runner = scenario.build();

    // Project Opalescence's type and base power/toughness effects onto the board.
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::evaluate_layers(runner.state_mut());
    {
        let gp = &runner.state().objects[&purpose];
        assert!(
            gp.card_types.core_types.contains(&CoreType::Creature),
            "reach guard: Opalescence animates Glorious Purpose"
        );
        assert_eq!(
            (gp.power(Reader::Outside), gp.toughness(Reader::Outside)),
            (Some(2), Some(2)),
            "reach guard: Glorious Purpose is a 2/2 (mana value 2)"
        );
    }
    attach_to(runner.state_mut(), aura, purpose);
    assert_eq!(
        runner.state().objects[&aura]
            .attached_to
            .and_then(|target| target.as_object()),
        Some(purpose),
        "Security Bypass must be attached to Glorious Purpose"
    );
    (runner, purpose, aura, cloudshift)
}

fn drive_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("passing priority should reach declare attackers"),
            ref other => panic!("expected priority or declare attackers, got {other:?}"),
        };
    }
    panic!("did not reach declare attackers");
}

fn drive_until_trigger_stacked(runner: &mut GameRunner) {
    for _ in 0..64 {
        if !runner.state().stack.is_empty() {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("passing priority should advance combat"),
            WaitingFor::DeclareBlockers { .. } => runner
                .act(GameAction::DeclareBlockers {
                    assignments: vec![],
                })
                .expect("defender should be able to declare no blockers"),
            WaitingFor::OrderTriggers { triggers, .. } => runner
                .act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .expect("default trigger order should be accepted"),
            ref other => panic!("unexpected wait state while advancing combat: {other:?}"),
        };
    }
    panic!("the Security Bypass connive trigger never reached the stack");
}

/// Attack alone with Glorious Purpose and stop once its granted connive
/// trigger is on the stack after combat damage.
fn attack_until_connive_trigger(runner: &mut GameRunner, purpose: ObjectId) {
    drive_to_declare_attackers(runner);
    runner
        .declare_attackers(&[(purpose, AttackTarget::Player(P1))])
        .expect("Opalescence's Glorious Purpose can attack alone");
    drive_until_trigger_stacked(runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "exactly the connive trigger is stacked"
    );
    assert_eq!(
        runner.state().stack[0].source_id,
        purpose,
        "the granted connive trigger belongs to Glorious Purpose"
    );
    assert_eq!(
        runner.state().players[1].life,
        18,
        "the unblockable 2/2 dealt combat damage to P1"
    );
}

/// R7: Glorious Purpose is itself the conniver and is blinked in response to
/// its connive trigger. The departed object connives by last known information
/// (CR 701.50b) and the payoff still triggers (CR 701.50f), putting a plan
/// counter on the returned enchantment. "That creature" names the departed
/// object, so the returned one, a new object at the same id (CR 400.7), gets
/// no +1/+1 counter (CR 608.2k).
#[test]
fn blinked_purpose_gets_no_counter_from_its_departed_selfs_connive() {
    let (mut runner, purpose, aura, cloudshift) = blinkable_purpose_scenario(true);
    let cloudshift = cloudshift.expect("Cloudshift is in hand");
    attack_until_connive_trigger(&mut runner, purpose);
    let first_incarnation = runner.state().objects[&purpose].incarnation;

    runner.cast(cloudshift).target_objects(&[purpose]).commit();
    runner.pass_both_players(); // Cloudshift resolves
    assert_ne!(
        runner.state().objects[&purpose].incarnation,
        first_incarnation,
        "CR 400.7: the returned Glorious Purpose is a new object at the same id"
    );
    assert_eq!(
        runner.state().objects[&purpose].zone,
        Zone::Battlefield,
        "Cloudshift returned Glorious Purpose"
    );
    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Graveyard,
        "Security Bypass fell off the departed Glorious Purpose"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the connive trigger still waits"
    );

    runner.pass_both_players(); // the connive trigger resolves: LKI connive, auto-discard
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the departed Glorious Purpose connived, so the payoff triggered"
    );
    assert!(
        runner.state().players[0]
            .graveyard
            .iter()
            .any(|id| runner.state().objects[id].name == "Lib Nonland"),
        "connive discarded the drawn nonland card"
    );
    runner.pass_both_players(); // the payoff resolves

    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "the payoff resolved and put a plan counter on this enchantment (reach guard)"
    );
    assert_eq!(
        counters(&runner, purpose, &CounterType::Plus1Plus1),
        0,
        "CR 400.7 + CR 701.50b: that creature is the departed object; the returned one gets nothing"
    );
    assert_settled(&runner);
}

/// R8: the same board without Cloudshift. Glorious Purpose connives itself and
/// stays, so it gets connive's own counter (CR 701.50a) and the payoff's.
#[test]
fn purpose_that_connives_itself_gets_both_counters() {
    let (mut runner, purpose, _aura, _) = blinkable_purpose_scenario(false);
    attack_until_connive_trigger(&mut runner, purpose);
    runner.advance_until_stack_empty();

    assert_eq!(
        counters(&runner, purpose, &plan()),
        1,
        "the payoff resolved (reach guard)"
    );
    assert_eq!(
        counters(&runner, purpose, &CounterType::Plus1Plus1),
        2,
        "CR 701.50a + CR 608.2k: connive's counter plus the payoff counter on that creature"
    );
    assert_settled(&runner);
}
