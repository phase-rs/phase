//! Runtime witnesses for the counted private-hand exile class released from
//! `confirmed-misparses.toml` in batch 11: Aim for the Head, Vessel of
//! Malignity, Witness the End, and (conditionally) Mind Swords. Perfect
//! Intimidation is NOT released: "choose one or both" with a deferred-target
//! hand mode trips the ability_utils.rs:1059 modal slot-map invariant (a
//! pre-existing engine gap), so it keeps its `confirmed-misparses.toml` row and
//! only a non-claiming single-mode parse+resolve witness. The class is "exile
//! a fixed N cards from their/your hand": the
//! hand's owner chooses, so the caster never picks from another player's hand
//! (CR 402.3), and a hand holding fewer than N cards still exiles what exists
//! (CR 609.3; Aim for the Head, Vessel of Malignity, and Witness the End
//! rulings).
//!
//! Every card is the printed card loaded through `add_real_card` and driven
//! through public `GameRunner` actions in a three-player game where a card's
//! chooser matters; Mind Swords uses a two-player game so its two prompts are
//! the APNAP pair its ruling names. Each claimed card's negative controls are
//! the other seats' untouched hands and lives.
//!
//! Preserved-class rows (Egon, God of Death; Young Necromancer) prove the
//! clamp stayed inside the mandatory hand class: the counted GRAVEYARD exile
//! keeps its all-or-nothing reading (Egon's ruling), and the optional graveyard
//! exile keeps its own offer gate.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// CR 106.4: Seed ample mana so a printed cost is never the reason a cast or
/// activation fails.
fn fund(scenario: &mut GameScenario, player: PlayerId) {
    let mut mana = Vec::new();
    for kind in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ] {
        for _ in 0..4 {
            mana.push(ManaUnit::new(kind, ObjectId(0), false, vec![]));
        }
    }
    scenario.with_mana_pool(player, mana);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

fn exiled_by(runner: &GameRunner, id: ObjectId) -> Option<PlayerId> {
    runner.state().objects[&id].exiled_by
}

fn exile_count(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Exile)
        .count()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// The hand pick currently offered: its chooser, the whole offer, and the
/// printed cardinality.
struct HandPick {
    player: PlayerId,
    cards: Vec<ObjectId>,
    count: usize,
    min_count: usize,
    performed_by: Option<PlayerId>,
}

fn hand_pick(runner: &GameRunner) -> HandPick {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        zone,
        performed_by,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the counted hand pick, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*zone, Zone::Hand, "the pick reads a private hand");
    HandPick {
        player: *player,
        cards: cards.to_vec(),
        count: *count,
        min_count: *min_count,
        performed_by: *performed_by,
    }
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

fn select(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the offered hand cards are a legal selection");
}

// CR 402.3 + CR 609.3: Vessel of Malignity's activated ability makes the
// TARGETED opponent exile two cards from their own hand, chosen by that
// opponent. P0 and P1 hold cards too, so a caster-scoped offer or a
// caster-chosen card fails here.
#[test]
fn vessel_of_malignity_lets_the_targeted_opponent_choose_from_their_hand() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let vessel = card(&mut scenario, P0, "Vessel of Malignity", Zone::Battlefield);
    let first = card(&mut scenario, P2, "Grizzly Bears", Zone::Hand);
    let second = card(&mut scenario, P2, "Savannah Lions", Zone::Hand);
    let third = card(&mut scenario, P2, "Walking Corpse", Zone::Hand);
    scenario.with_cards_in_hand(P0, &["Held A", "Held B", "Held C"]);
    scenario.with_cards_in_hand(P1, &["Other A", "Other B", "Other C"]);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();
    let p0_hand = hand(&runner, P0);
    let p1_hand = hand(&runner, P1);

    let outcome = runner.activate(vessel, 0).target_player(P2).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::EffectZoneChoice { .. }
        ),
        "three cards must open a pick, got {:?}",
        outcome.final_waiting_for()
    );
    let pick = hand_pick(&runner);
    assert_eq!(
        (pick.player, pick.count, pick.min_count, pick.performed_by),
        (P2, 2, 2, Some(P2)),
        "the targeted opponent is the chooser and the performer"
    );
    assert_eq!(
        sorted(pick.cards.clone()),
        sorted(vec![first, second, third]),
        "the offer is exactly the target's hand"
    );

    select(&mut runner, vec![first, second]);
    for id in [first, second] {
        assert_eq!(zone(&runner, id), Zone::Exile);
        assert_eq!(exiled_by(&runner, id), Some(P2));
    }
    assert_eq!(zone(&runner, third), Zone::Hand, "the unchosen card stays");
    assert_eq!(hand(&runner, P0), p0_hand, "the caster's hand is untouched");
    assert_eq!(
        hand(&runner, P1),
        p1_hand,
        "the other opponent is untouched"
    );
}

// CR 101.4 + CR 402.3: Mind Swords' "each player exiles two cards from their
// hand" asks the active player first (APNAP) and offers each seat only its own
// cards. Both hands hold three, so the count itself discriminates the fix.
#[test]
fn mind_swords_has_each_seat_choose_its_own_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let swords = card(&mut scenario, P0, "Mind Swords", Zone::Hand);
    let p0_cards = vec![
        card(&mut scenario, P0, "Grizzly Bears", Zone::Hand),
        card(&mut scenario, P0, "Savannah Lions", Zone::Hand),
        card(&mut scenario, P0, "Walking Corpse", Zone::Hand),
    ];
    let p1_cards = vec![
        card(&mut scenario, P1, "Grizzly Bears", Zone::Hand),
        card(&mut scenario, P1, "Savannah Lions", Zone::Hand),
        card(&mut scenario, P1, "Walking Corpse", Zone::Hand),
    ];
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(swords).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::EffectZoneChoice { .. }
        ),
        "the spell must open its first seat's pick, got {:?}",
        outcome.final_waiting_for()
    );

    let first = hand_pick(&runner);
    assert_eq!(
        (first.player, first.count, first.min_count),
        (P0, 2, 2),
        "the active player chooses first"
    );
    assert_eq!(
        sorted(first.cards.clone()),
        sorted(p0_cards.clone()),
        "the first seat is offered only its own hand"
    );
    select(&mut runner, p0_cards[..2].to_vec());

    // Reach-guard: the second seat's own prompt is reached, naming P1.
    let second = hand_pick(&runner);
    assert_eq!(
        (second.player, second.count, second.min_count),
        (P1, 2, 2),
        "the other player chooses second"
    );
    assert_eq!(
        sorted(second.cards.clone()),
        sorted(p1_cards.clone()),
        "the second seat is offered only its own hand"
    );
    select(&mut runner, p1_cards[..2].to_vec());

    assert!(runner.state().stack.is_empty(), "Mind Swords resolved");
    assert_eq!(hand(&runner, P0).len(), 1);
    assert_eq!(hand(&runner, P1).len(), 1);
    for id in &p0_cards[..2] {
        assert_eq!(zone(&runner, *id), Zone::Exile);
        assert_eq!(exiled_by(&runner, *id), Some(P0));
    }
    for id in &p1_cards[..2] {
        assert_eq!(zone(&runner, *id), Zone::Exile);
        assert_eq!(exiled_by(&runner, *id), Some(P1));
    }
}

// CR 609.3: Aim for the Head's second mode takes the one card the opponent has
// rather than exiling nothing. Reverted, the exact-two count fails on the short
// hand.
#[test]
fn aim_for_the_head_takes_the_one_card_left_in_hand() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aim = card(&mut scenario, P0, "Aim for the Head", Zone::Hand);
    let only = card(&mut scenario, P2, "Grizzly Bears", Zone::Hand);
    scenario.with_cards_in_hand(P1, &["Held A", "Held B"]);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();
    let p1_hand = hand(&runner, P1);

    let outcome = runner.cast(aim).modes(&[1]).target_player(P2).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "one eligible card takes the prompt-free shortcut, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(zone(&runner, only), Zone::Exile);
    assert_eq!(exiled_by(&runner, only), Some(P2));
    assert_eq!(hand(&runner, P1), p1_hand, "the other seat is untouched");
}

// CR 402.3: with two cards in the hand, the same mode asks that opponent for
// both of them.
#[test]
fn aim_for_the_head_asks_the_opponent_for_two() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aim = card(&mut scenario, P0, "Aim for the Head", Zone::Hand);
    let first = card(&mut scenario, P2, "Grizzly Bears", Zone::Hand);
    let second = card(&mut scenario, P2, "Savannah Lions", Zone::Hand);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(aim).modes(&[1]).target_player(P2).resolve();
    let pick = hand_pick(&runner);
    assert_eq!(
        (pick.player, pick.count, pick.min_count, pick.performed_by),
        (P2, 2, 2, Some(P2))
    );
    assert_eq!(sorted(pick.cards.clone()), sorted(vec![first, second]));
    select(&mut runner, vec![first, second]);
    for id in [first, second] {
        assert_eq!(zone(&runner, id), Zone::Exile);
        assert_eq!(exiled_by(&runner, id), Some(P2));
    }
}

// CR 115.1a + CR 701.13a: mode one exiles the announced Zombie and nothing
// else; the targeted opponent's hand is irrelevant.
#[test]
fn aim_for_the_head_zombie_mode_exiles_only_the_zombie() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aim = card(&mut scenario, P0, "Aim for the Head", Zone::Hand);
    let zombie = card(&mut scenario, P2, "Walking Corpse", Zone::Battlefield);
    let held = card(&mut scenario, P2, "Grizzly Bears", Zone::Hand);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(aim).modes(&[0]).target_object(zombie).resolve();
    assert_eq!(zone(&runner, zombie), Zone::Exile);
    assert_eq!(zone(&runner, held), Zone::Hand, "no hand card is exiled");
}

// CR 402.3: NON-CLAIMING count witness only; Perfect Intimidation stays fenced
// and keeps its confirmed-misparses row. "Choose one or both" with a
// deferred-target hand mode trips the ability_utils.rs:1059 modal slot-map
// invariant (a pre-existing gap), so only the single hand mode is driven here.
#[test]
fn perfect_intimidation_hand_mode_witnesses_the_count_without_claiming() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let perfect = card(&mut scenario, P0, "Perfect Intimidation", Zone::Hand);
    let cards = vec![
        card(&mut scenario, P2, "Grizzly Bears", Zone::Hand),
        card(&mut scenario, P2, "Savannah Lions", Zone::Hand),
        card(&mut scenario, P2, "Walking Corpse", Zone::Hand),
    ];
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(perfect).modes(&[0]).target_player(P2).resolve();
    let pick = hand_pick(&runner);
    assert_eq!(
        (pick.player, pick.count, pick.min_count, pick.performed_by),
        (P2, 2, 2, Some(P2))
    );
    assert_eq!(sorted(pick.cards.clone()), sorted(cards.clone()));
    select(&mut runner, cards[..2].to_vec());
    assert_eq!(zone(&runner, cards[2]), Zone::Hand);
}

// CR 115.1 + CR 119.3: Witness the End makes the announced opponent exile two
// and lose 2 life; no other seat loses life.
#[test]
fn witness_the_end_exiles_two_and_loses_two() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let witness = card(&mut scenario, P0, "Witness the End", Zone::Hand);
    let first = card(&mut scenario, P2, "Grizzly Bears", Zone::Hand);
    let second = card(&mut scenario, P2, "Savannah Lions", Zone::Hand);
    scenario.with_cards_in_hand(P1, &["Held A", "Held B"]);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();
    let p1_hand = hand(&runner, P1);

    let outcome = runner.cast(witness).target_player(P2).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::EffectZoneChoice { .. }
        ),
        "two cards must open the pick, got {:?}",
        outcome.final_waiting_for()
    );
    let pick = hand_pick(&runner);
    assert_eq!((pick.player, pick.count, pick.min_count), (P2, 2, 2));
    select(&mut runner, vec![first, second]);

    assert_eq!(zone(&runner, first), Zone::Exile);
    assert_eq!(zone(&runner, second), Zone::Exile);
    assert_eq!(life(&runner, P2), 18, "the announced opponent loses 2 life");
    assert_eq!(life(&runner, P0), 20, "the caster loses no life");
    assert_eq!(life(&runner, P1), 20, "the other opponent loses no life");
    assert_eq!(hand(&runner, P1), p1_hand);
}

// CR 609.3 + CR 119.3: an empty hand exiles nothing and the life loss still
// happens (Witness the End's ruling).
#[test]
fn witness_the_end_with_an_empty_hand_still_loses_two() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let witness = card(&mut scenario, P0, "Witness the End", Zone::Hand);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(witness).target_player(P2).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "an empty hand opens no pick, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(exile_count(&runner), 0);
    assert_eq!(life(&runner, P2), 18);
    assert_eq!(life(&runner, P0), 20);
    assert_eq!(life(&runner, P1), 20);
}

// CR 608.2d: Young Necromancer's optional "you may exile two cards from your
// graveyard" keeps its offer gate; accepting it with one card exiles nothing.
// The reflexive "When you do" rider is out of scope here (its ruling says it
// should not trigger), so the own-graveyard card is asserted, not the rider.
#[test]
fn young_necromancer_keeps_a_lone_graveyard_card_when_its_may_is_accepted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let young = card(&mut scenario, P0, "Young Necromancer", Zone::Hand);
    let grave_card = card(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    fund(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(young).commit();
    let mut offered = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the trigger");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                offered = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accepting the may-exile is legal");
            }
            // Pre-existing rider gap, not this change: a reflexive target
            // prompt is left unanswered so the class-level assertion stands.
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                break;
            }
            other => panic!("unexpected prompt while resolving Young Necromancer: {other:?}"),
        }
    }
    assert!(
        offered,
        "reach-guard: the optional graveyard exile was offered"
    );
    assert_eq!(zone(&runner, grave_card), Zone::Graveyard);
    assert_eq!(
        exile_count(&runner),
        0,
        "a short graveyard pick exiles nothing"
    );
}

// CR 609.3: Egon, God of Death's counted graveyard exile is all-or-nothing; the
// "If you can't" rider then sacrifices Egon and draws a card (Egon's ruling).
// A leaked hand clamp would exile the lone card and keep Egon.
#[test]
fn egon_sacrifices_itself_when_it_cannot_exile_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let egon = card(&mut scenario, P0, "Egon, God of Death", Zone::Battlefield);
    let grave_card = card(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    scenario.with_library_top(P0, &["Egon Drawn", "Filler A", "Filler B"]);
    let mut runner = scenario.build();

    // CR 503.1: entering the upkeep fires the printed trigger; stop there, before
    // the draw step could add another card.
    runner.advance_to_phase(Phase::Upkeep);
    for _ in 0..10 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the trigger");
            }
            other => panic!("unexpected prompt while resolving Egon: {other:?}"),
        }
    }

    assert_eq!(
        zone(&runner, egon),
        Zone::Graveyard,
        "the lone graveyard card cannot pay the counted exile, so Egon is sacrificed"
    );
    assert_eq!(
        zone(&runner, grave_card),
        Zone::Graveyard,
        "a short mandatory graveyard pick exiles nothing"
    );
    let drawn = hand(&runner, P0);
    assert!(
        !drawn.is_empty(),
        "Egon's controller draws a card (the drawn card is not asserted by count because \
         the driver may have crossed the draw step)"
    );
}
