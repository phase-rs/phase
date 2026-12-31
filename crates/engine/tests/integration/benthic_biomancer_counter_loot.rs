//! Benthic Biomancer — a loot that triggers on +1/+1 counters put on itself.
//!
//! Oracle text (MTGJSON `AtomicCards.json`, verbatim):
//!   "{1}{U}: Adapt 1. (If this creature has no +1/+1 counters on it, put a
//!    +1/+1 counter on it.)
//!    Whenever one or more +1/+1 counters are put on this creature, draw a
//!    card, then discard a card."
//!
//! Every test uses the printed card from the integration fixture and drives
//! public actions only (activate, cast, pass priority, choose the discard):
//!   - CR 701.46a: Adapt puts a counter only while the creature has none, so a
//!     second activation puts no counter and triggers nothing.
//!   - The trigger reads "one or more", so one placement that puts two
//!     counters triggers it once; CR 603.2c: the ability triggers once each
//!     time that event occurs, so two separate placements are two loots.
//!   - CR 608.2c: the draw happens before the discard, so the discard prompt
//!     already offers the drawn card.
//!   - "+1/+1 counters": a -1/-1 counter put on it triggers nothing.
//!   - "on this creature": counters put on another creature trigger nothing.
//!   - CR 122.6: a creature that enters with counters has had counters put on
//!     it (the card's 2019-01-25 ruling), so it loots on entry.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BIOMANCER: &str = "Benthic Biomancer";
/// "Put two +1/+1 counters on target creature. It gains vigilance until end of
/// turn." ({3}): one event that puts two counters.
const EXPANDED_ANATOMY: &str = "Expanded Anatomy";
/// "Each other non-Human creature you control enters with an additional +1/+1
/// counter on it." Biomancer is a Merfolk Wizard Mutant.
const GRUMGULLY: &str = "Grumgully, the Generous";
/// "Sacrifice this creature: Put a -1/-1 counter on target creature."
const FUME_SPITTER: &str = "Fume Spitter";
/// A vanilla 2/2 that receives counters instead of Biomancer.
const GRIZZLY_BEARS: &str = "Grizzly Bears";

/// A card already in hand, so every discard prompt offers a real choice.
const KEEPER: &str = "Island";
const LIBRARY: [&str; 4] = ["Forest", "Swamp", "Mountain", "Plains"];

fn hand(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn graveyard_len(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].graveyard.len()
}

/// A scenario in P0's precombat main phase with `islands` Islands, one card in
/// hand and a four-card library. `setup` adds the cards under test.
fn scenario(islands: usize, setup: impl FnOnce(&mut GameScenario)) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..islands {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    scenario.with_cards_in_hand(P0, &[KEEPER]);
    scenario.with_library_top(P0, &LIBRARY);
    setup(&mut scenario);
    scenario.build()
}

/// One resolved loot: the card it drew, which the driver then discarded.
struct Loot {
    drawn: ObjectId,
}

/// Pass priority until the stack is empty, answering each discard prompt.
/// Panics on any other prompt.
///
/// CR 608.2c: the trigger draws, then discards, so each discard prompt must
/// already offer exactly one card that was in the library when the driver
/// started (the card the loot drew). The prompt also offers the card already
/// in hand, so the choice is real; the driver discards the drawn card, which
/// does not depend on the order of the offered cards.
///
/// The draw and the discard are one resolution, and no player has priority
/// while an ability resolves (CR 117.2e), so every card drawn so far has been
/// discarded by the next priority.
fn resolve_stack(runner: &mut GameRunner) -> Vec<Loot> {
    let library_at_start = library(runner);
    let mut loots = Vec::new();
    for _ in 0..64 {
        if let WaitingFor::Priority { .. } = runner.state().waiting_for {
            assert_eq!(
                library(runner).len() + loots.len(),
                library_at_start.len(),
                "CR 117.2e: no priority between the draw and the discard"
            );
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return loots,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                up_to,
                ..
            } => {
                assert_eq!(player, P0, "the controller loots");
                assert_eq!(count, 1, "discard exactly one card");
                assert!(!up_to, "the discard is not optional");
                let drawn: Vec<ObjectId> = cards
                    .iter()
                    .copied()
                    .filter(|card| library_at_start.contains(card))
                    .collect();
                assert_eq!(
                    drawn.len(),
                    1,
                    "CR 608.2c: the card drawn first is offered, got {cards:?}"
                );
                assert!(
                    cards.len() >= 2,
                    "the prompt offers a real choice, got {cards:?}"
                );
                let drawn = drawn[0];
                runner
                    .act(GameAction::SelectCards { cards: vec![drawn] })
                    .expect("discard the drawn card");
                loots.push(Loot { drawn });
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

fn activate_adapt(runner: &mut GameRunner, biomancer: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: biomancer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Adapt 1");
}

fn counters(runner: &GameRunner, creature: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&creature]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn plus_counters(runner: &GameRunner, creature: ObjectId) -> u32 {
    counters(runner, creature, CounterType::Plus1Plus1)
}

fn assert_looted(runner: &GameRunner, loot: &Loot) {
    assert_eq!(
        runner.state().objects[&loot.drawn].zone,
        Zone::Graveyard,
        "CR 701.9a: the discarded card goes to its owner's graveyard"
    );
}

#[test]
fn adapt_loots_once_and_a_second_adapt_puts_no_counter() {
    let db = shared_card_db().expect("printed integration card database");
    let mut biomancer = None;
    let mut runner = scenario(4, |scenario| {
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Battlefield, db));
    });
    let biomancer = biomancer.unwrap();
    let (hand_len, library_len) = (hand(&runner).len(), library(&runner).len());

    activate_adapt(&mut runner, biomancer);
    let loots = resolve_stack(&mut runner);

    assert_eq!(plus_counters(&runner, biomancer), 1, "CR 701.46a: adapt 1");
    assert_eq!(loots.len(), 1, "one placement, one loot");
    assert_looted(&runner, &loots[0]);
    assert_eq!(hand(&runner).len(), hand_len, "drew one, discarded one");
    assert_eq!(library(&runner).len(), library_len - 1);

    // CR 701.46a: with a +1/+1 counter already on it, Adapt puts none, so
    // nothing is put on Biomancer and nothing triggers.
    activate_adapt(&mut runner, biomancer);
    let loots = resolve_stack(&mut runner);

    assert_eq!(plus_counters(&runner, biomancer), 1);
    assert_eq!(loots.len(), 0, "no counters put, no trigger");
    assert_eq!(library(&runner).len(), library_len - 1);
}

#[test]
fn two_counters_from_one_spell_loot_once() {
    let db = shared_card_db().expect("printed integration card database");
    let (mut biomancer, mut anatomy) = (None, None);
    let mut runner = scenario(3, |scenario| {
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Battlefield, db));
        anatomy = Some(scenario.add_real_card(P0, EXPANDED_ANATOMY, Zone::Hand, db));
    });
    let (biomancer, anatomy) = (biomancer.unwrap(), anatomy.unwrap());
    let library_len = library(&runner).len();
    let graveyard = graveyard_len(&runner);

    runner.cast(anatomy).target_object(biomancer).commit();
    let loots = resolve_stack(&mut runner);

    assert_eq!(
        plus_counters(&runner, biomancer),
        2,
        "reach guard: both counters were put on Biomancer"
    );
    assert_eq!(
        loots.len(),
        1,
        "\"one or more\": one placement of two counters is one trigger event"
    );
    assert_looted(&runner, &loots[0]);
    assert_eq!(library(&runner).len(), library_len - 1, "drew one card");
    assert_eq!(
        graveyard_len(&runner),
        graveyard + 2,
        "Expanded Anatomy and the discarded card"
    );
}

#[test]
fn separate_placements_each_loot() {
    let db = shared_card_db().expect("printed integration card database");
    let (mut biomancer, mut anatomy) = (None, None);
    let mut runner = scenario(5, |scenario| {
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Battlefield, db));
        anatomy = Some(scenario.add_real_card(P0, EXPANDED_ANATOMY, Zone::Hand, db));
    });
    let (biomancer, anatomy) = (biomancer.unwrap(), anatomy.unwrap());
    let library_len = library(&runner).len();

    activate_adapt(&mut runner, biomancer);
    assert_eq!(resolve_stack(&mut runner).len(), 1, "the Adapt placement");
    runner.cast(anatomy).target_object(biomancer).commit();
    assert_eq!(
        resolve_stack(&mut runner).len(),
        1,
        "CR 603.2c: the second placement triggers again"
    );

    assert_eq!(plus_counters(&runner, biomancer), 3);
    assert_eq!(
        library(&runner).len(),
        library_len - 2,
        "two loots drew two"
    );
}

#[test]
fn counters_on_another_creature_do_not_loot() {
    let db = shared_card_db().expect("printed integration card database");
    let (mut biomancer, mut anatomy, mut bear) = (None, None, None);
    let mut runner = scenario(3, |scenario| {
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Battlefield, db));
        anatomy = Some(scenario.add_real_card(P0, EXPANDED_ANATOMY, Zone::Hand, db));
        bear = Some(scenario.add_real_card(P0, GRIZZLY_BEARS, Zone::Battlefield, db));
    });
    let (biomancer, anatomy, bear) = (biomancer.unwrap(), anatomy.unwrap(), bear.unwrap());
    let library_len = library(&runner).len();

    runner.cast(anatomy).target_object(bear).commit();
    let loots = resolve_stack(&mut runner);

    assert_eq!(
        plus_counters(&runner, bear),
        2,
        "reach guard: the counters were put on the other creature"
    );
    assert_eq!(plus_counters(&runner, biomancer), 0);
    assert_eq!(loots.len(), 0, "the trigger watches only this creature");
    assert_eq!(library(&runner).len(), library_len);
}

#[test]
fn entering_with_a_counter_loots() {
    let db = shared_card_db().expect("printed integration card database");
    let mut biomancer = None;
    let mut runner = scenario(1, |scenario| {
        scenario.add_real_card(P0, GRUMGULLY, Zone::Battlefield, db);
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Hand, db));
    });
    let biomancer = biomancer.unwrap();
    let library_len = library(&runner).len();

    runner.cast(biomancer).commit();
    let loots = resolve_stack(&mut runner);

    assert_eq!(runner.state().objects[&biomancer].zone, Zone::Battlefield);
    assert_eq!(
        plus_counters(&runner, biomancer),
        1,
        "reach guard: it entered with Grumgully's additional counter"
    );
    assert_eq!(
        loots.len(),
        1,
        "CR 122.6: entering with a counter puts it on the creature"
    );
    assert_looted(&runner, &loots[0]);
    assert_eq!(library(&runner).len(), library_len - 1);
}

#[test]
fn a_minus_counter_does_not_loot() {
    let db = shared_card_db().expect("printed integration card database");
    let (mut biomancer, mut anatomy, mut spitter) = (None, None, None);
    let mut runner = scenario(3, |scenario| {
        biomancer = Some(scenario.add_real_card(P0, BIOMANCER, Zone::Battlefield, db));
        anatomy = Some(scenario.add_real_card(P0, EXPANDED_ANATOMY, Zone::Hand, db));
        spitter = Some(scenario.add_real_card(P0, FUME_SPITTER, Zone::Battlefield, db));
    });
    let (biomancer, anatomy, spitter) = (biomancer.unwrap(), anatomy.unwrap(), spitter.unwrap());

    // Two +1/+1 counters first, so Biomancer survives the -1/-1 counter.
    runner.cast(anatomy).target_object(biomancer).commit();
    assert_eq!(resolve_stack(&mut runner).len(), 1, "the +1/+1 placement");
    let library_len = library(&runner).len();

    runner
        .act(GameAction::ActivateAbility {
            source_id: spitter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Fume Spitter");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for else {
        panic!(
            "Fume Spitter asks for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(biomancer)),
        })
        .expect("target Benthic Biomancer");
    let loots = resolve_stack(&mut runner);

    // Reach guard: CR 704.5q removes one +1/+1 and one -1/-1 counter, so one
    // +1/+1 counter left proves the -1/-1 counter was put on Biomancer.
    assert_eq!(plus_counters(&runner, biomancer), 1);
    assert_eq!(counters(&runner, biomancer, CounterType::Minus1Minus1), 0);
    assert_eq!(loots.len(), 0, "only +1/+1 counters trigger it");
    assert_eq!(library(&runner).len(), library_len);
}
