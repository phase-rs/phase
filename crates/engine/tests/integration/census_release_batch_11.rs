//! Runtime witnesses for the counted private-hand exile class released from
//! `confirmed-misparses.toml` in batch 11: Aim for the Head, Vessel of
//! Malignity, and Witness the End. Perfect Intimidation and Mind Swords are NOT
//! released and keep their `confirmed-misparses.toml` rows. Perfect
//! Intimidation's "choose one or both" with a deferred-target hand mode trips
//! the ability_utils.rs:1059 modal slot-map invariant (a pre-existing engine
//! gap), so only a non-claiming single-mode parse+resolve witness is kept here.
//! Mind Swords is fenced because its per-seat fan-out delivers the first seat's
//! exile before the second seat chooses, which the review read against CR
//! 101.4's simultaneous-choice requirement; only its counted hand pick is
//! guarded by the non-claiming parse test in `imperative.rs`. The released
//! class is "exile a fixed N cards from their/your hand": the hand's owner
//! chooses, so the caster never picks from another player's hand (CR 402.3),
//! and a hand holding fewer than N cards still exiles what exists (CR 609.3;
//! Aim for the Head, Vessel of Malignity, and Witness the End rulings).
//!
//! Every card is the printed card loaded through `add_real_card` and driven
//! through public `GameRunner` actions in a three-player game where a card's
//! chooser matters. Each claimed card's negative controls are the other seats'
//! untouched hands and lives.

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
