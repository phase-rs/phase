//! Regression coverage for issue #11610: Big Game Hunter.
//!
//! Big Game Hunter reads "When this creature enters, destroy target creature
//! with power 4 or greater. It can't be regenerated." and has Madness {B}. The
//! target is any creature (either player's) whose *current* power is at least
//! four (CR 208.1 + CR 115.1), so the trigger's target prompt must offer every
//! such creature and nothing with power three or less.
//!
//! Each test casts the printed card from the shared card database through
//! normal actions and inspects the targets offered at the trigger's
//! `TriggerTargetSelection` prompt. The tests cover each way a creature's
//! current power can reach four: printed, a +1/+1 counter, an anthem, an Aura,
//! a pump spell and a characteristic-defining ability, plus Big Game Hunter
//! cast for its madness cost. All of these already behave correctly, so this
//! file is regression coverage and does not by itself close #11610.

use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Build a precombat-main game in which P0 has `swamps` Swamps and Big Game
/// Hunter in hand. `setup` adds the rest of the board and returns the ids the
/// test needs. Returns the runner, the Hunter's id and `setup`'s ids.
fn build_game<T>(
    swamps: usize,
    setup: impl FnOnce(&mut GameScenario, &CardDatabase) -> T,
) -> (GameRunner, ObjectId, T) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..swamps {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let ids = setup(&mut scenario, db);
    let hunter = scenario.add_real_card(P0, "Big Game Hunter", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, hunter, ids)
}

/// Cast `spell` from P0's hand, choosing `target` if the spell asks for one,
/// and resolve the stack.
fn cast_and_resolve(runner: &mut GameRunner, spell: ObjectId, target: Option<ObjectId>) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the spell should be accepted");
    if let Some(target) = target {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "the spell should ask for its target, got {}",
            runner.waiting_for_kind()
        );
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target)],
            })
            .expect("the chosen target should be accepted");
    }
    runner.advance_until_stack_empty();
}

/// Drive the game until Big Game Hunter's enters trigger surfaces its
/// interactive `TriggerTargetSelection` prompt: pass priority, order triggers
/// by identity, and accept a pending madness cast offer for `hunter`.
fn advance_to_trigger_target_selection(runner: &mut GameRunner, hunter: ObjectId) {
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(
            guard < 16,
            "Big Game Hunter's trigger never surfaced a TriggerTargetSelection prompt; \
             last waiting_for = {}",
            runner.waiting_for_kind()
        );
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => return,
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::CastOffer { .. } => {
                // CR 702.35a: cast the exiled card for its madness cost.
                let card_id = runner.state().objects[&hunter].card_id;
                runner
                    .act(GameAction::CastSpellAsMadness {
                        object_id: hunter,
                        card_id,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("casting Big Game Hunter for its madness cost should be accepted");
            }
            _ => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass should be accepted while reaching the trigger");
            }
        }
    }
}

/// Cast Big Game Hunter from P0's hand and stop at its trigger's target prompt.
fn cast_hunter_to_target_prompt(runner: &mut GameRunner, hunter: ObjectId) {
    let card_id = runner.state().objects[&hunter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: hunter,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Big Game Hunter should be accepted");
    advance_to_trigger_target_selection(runner, hunter);
}

/// The object ids offered by the current `TriggerTargetSelection` prompt.
fn offered_object_targets(runner: &GameRunner) -> Vec<ObjectId> {
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected TriggerTargetSelection, got {}",
            runner.waiting_for_kind()
        );
    };
    target_slots
        .iter()
        .flat_map(|slot| slot.legal_targets.iter())
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect()
}

fn power(runner: &GameRunner, id: ObjectId) -> Option<i32> {
    runner.state().objects[&id].power(Reader::Outside)
}

#[test]
fn big_game_hunter_offers_every_creature_with_power_4_or_greater() {
    let (mut runner, hunter, (opp_wurm, hill_giant, own_wurm)) = build_game(3, |s, db| {
        (
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
            // The Hunter may target any creature, including its controller's.
            s.add_real_card(P0, "Craw Wurm", Zone::Battlefield, db),
        )
    });

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&opp_wurm),
        "Big Game Hunter must offer the opponent's 6/4 Craw Wurm"
    );
    assert!(
        offered.contains(&own_wurm),
        "Big Game Hunter must offer its controller's own 6/4 Craw Wurm"
    );
    assert!(
        !offered.contains(&hill_giant),
        "Big Game Hunter must not offer the 3/3 Hill Giant (power < 4)"
    );
    assert!(
        !offered.contains(&hunter),
        "Big Game Hunter must not offer itself (power 1 < 4)"
    );
}

#[test]
fn big_game_hunter_destroys_the_chosen_creature() {
    // Two legal targets keep the prompt interactive instead of auto-chosen.
    let (mut runner, hunter, (opp_wurm, own_wurm)) = build_game(3, |s, db| {
        (
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P0, "Craw Wurm", Zone::Battlefield, db),
        )
    });

    cast_hunter_to_target_prompt(&mut runner, hunter);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(opp_wurm)],
        })
        .expect("selecting the opponent's Craw Wurm should be accepted");
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.objects[&opp_wurm].zone,
        Zone::Graveyard,
        "the chosen Craw Wurm should be destroyed"
    );
    assert_eq!(
        state.objects[&own_wurm].zone,
        Zone::Battlefield,
        "the unchosen Craw Wurm should remain on the battlefield"
    );
    assert_eq!(
        state.objects[&hunter].zone,
        Zone::Battlefield,
        "Big Game Hunter should remain on the battlefield"
    );
}

/// CR 613.4c: a +1/+1 counter raises a 3/3 to a current power of four.
#[test]
fn big_game_hunter_offers_a_creature_whose_power_comes_from_a_counter() {
    let (mut runner, hunter, (pumped, plain, other)) = build_game(3, |s, db| {
        let pumped = s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
        s.with_counter(pumped, CounterType::Plus1Plus1, 1);
        (
            pumped,
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
        )
    });
    assert_eq!(
        power(&runner, pumped),
        Some(4),
        "reach: the counter applies"
    );

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&pumped),
        "a 3/3 with a +1/+1 counter has current power 4 and must be offered"
    );
    assert!(
        offered.contains(&other),
        "the 6/4 Craw Wurm must be offered"
    );
    assert!(
        !offered.contains(&plain),
        "the Hill Giant without a counter (power 3) must not be offered"
    );
}

/// CR 613.4c: Glorious Anthem's +1/+1 raises the opponent's 3/3 to 4/4, while
/// their 2/2 becomes only a 3/3.
#[test]
fn big_game_hunter_offers_a_creature_whose_power_comes_from_an_anthem() {
    let (mut runner, hunter, (giant, bears, wurm)) = build_game(3, |s, db| {
        s.add_real_card(P1, "Glorious Anthem", Zone::Battlefield, db);
        (
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
        )
    });
    assert_eq!(power(&runner, giant), Some(4), "reach: the anthem applies");

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&giant),
        "the anthem-pumped 4/4 Hill Giant must be offered"
    );
    assert!(offered.contains(&wurm), "the 7/5 Craw Wurm must be offered");
    assert!(
        !offered.contains(&bears),
        "the anthem-pumped 3/3 Grizzly Bears must not be offered"
    );
}

/// CR 613.4c: Rancor's +2/+0 raises the opponent's 2/2 to a 4/2.
#[test]
fn big_game_hunter_offers_a_creature_whose_power_comes_from_an_aura() {
    let (mut runner, hunter, (enchanted, plain, wurm, rancor)) = build_game(3, |s, db| {
        s.add_real_card(P0, "Forest", Zone::Battlefield, db);
        (
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P0, "Rancor", Zone::Hand, db),
        )
    });
    cast_and_resolve(&mut runner, rancor, Some(enchanted));
    assert_eq!(power(&runner, enchanted), Some(4), "reach: Rancor applies");

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&enchanted),
        "the Grizzly Bears enchanted with Rancor (4/2) must be offered"
    );
    assert!(offered.contains(&wurm), "the 6/4 Craw Wurm must be offered");
    assert!(
        !offered.contains(&plain),
        "the unenchanted 2/2 Grizzly Bears must not be offered"
    );
}

/// CR 613.4c: Giant Growth's +3/+3 until end of turn raises the opponent's 2/2
/// to a 5/5 for the rest of the turn.
#[test]
fn big_game_hunter_offers_a_creature_pumped_by_a_spell_this_turn() {
    let (mut runner, hunter, (pumped, plain, wurm, growth)) = build_game(3, |s, db| {
        s.add_real_card(P0, "Forest", Zone::Battlefield, db);
        (
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P0, "Giant Growth", Zone::Hand, db),
        )
    });
    cast_and_resolve(&mut runner, growth, Some(pumped));
    assert_eq!(
        power(&runner, pumped),
        Some(5),
        "reach: Giant Growth applies"
    );

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&pumped),
        "the Grizzly Bears pumped by Giant Growth (5/5) must be offered"
    );
    assert!(offered.contains(&wurm), "the 6/4 Craw Wurm must be offered");
    assert!(
        !offered.contains(&plain),
        "the unpumped 2/2 Grizzly Bears must not be offered"
    );
}

/// CR 208.2 + CR 613.4a: Tarmogoyf's power is defined by a characteristic-
/// defining ability. With creature, instant, land and sorcery cards in
/// graveyards it is a 4/5.
#[test]
fn big_game_hunter_offers_a_creature_whose_power_comes_from_a_cda() {
    let (mut runner, hunter, (goyf, wurm)) = build_game(3, |s, db| {
        s.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
        s.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
        s.add_real_card(P1, "Swamp", Zone::Graveyard, db);
        s.add_real_card(P1, "Overrun", Zone::Graveyard, db);
        (
            s.add_real_card(P1, "Tarmogoyf", Zone::Battlefield, db),
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
        )
    });
    assert_eq!(power(&runner, goyf), Some(4), "reach: the CDA applies");

    cast_hunter_to_target_prompt(&mut runner, hunter);
    let offered = offered_object_targets(&runner);

    assert!(offered.contains(&goyf), "the 4/5 Tarmogoyf must be offered");
    assert!(offered.contains(&wurm), "the 6/4 Craw Wurm must be offered");
}

/// CR 702.35a: Big Game Hunter discarded to Psychic Frog's ability is exiled,
/// cast for its madness cost {B}, and its enters trigger offers the same
/// targets as a hand cast.
#[test]
fn big_game_hunter_cast_for_madness_offers_creatures_with_power_4_or_greater() {
    let (mut runner, hunter, (frog, opp_wurm, own_wurm, hill_giant)) = build_game(1, |s, db| {
        let frog = s.add_real_card(P0, "Psychic Frog", Zone::Battlefield, db);
        // A second card in hand keeps the discard choice interactive.
        s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        (
            frog,
            s.add_real_card(P1, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P0, "Craw Wurm", Zone::Battlefield, db),
            s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
        )
    });

    // Psychic Frog: "Discard a card: Put a +1/+1 counter on this creature."
    runner
        .act(GameAction::ActivateAbility {
            source_id: frog,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Psychic Frog's discard ability should be activatable");
    runner
        .act(GameAction::SelectCards {
            cards: vec![hunter],
        })
        .expect("discarding Big Game Hunter should pay the cost");

    advance_to_trigger_target_selection(&mut runner, hunter);
    assert_eq!(
        runner.state().objects[&hunter].zone,
        Zone::Battlefield,
        "reach: Big Game Hunter was cast for its madness cost and entered"
    );
    let offered = offered_object_targets(&runner);

    assert!(
        offered.contains(&opp_wurm),
        "the opponent's 6/4 Craw Wurm must be offered"
    );
    assert!(
        offered.contains(&own_wurm),
        "the controller's own 6/4 Craw Wurm must be offered"
    );
    assert!(
        !offered.contains(&hill_giant),
        "the 3/3 Hill Giant must not be offered"
    );
    assert!(
        !offered.contains(&frog),
        "Psychic Frog (power below 4) must not be offered"
    );
}
