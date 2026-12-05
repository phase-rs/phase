//! Bitter Work — "Whenever you attack a player with one or more creatures with
//! power 4 or greater, draw a card."
//!
//! CR 508.1 + CR 508.3e + CR 603.2c: the head names an attacked PLAYER, so a
//! creature sent only at a planeswalker neither satisfies it nor lends its
//! power to another attacker's qualifier; the "one or more" quantifier is
//! batched (two qualifying attackers draw once); and the per-attacker filter is
//! "power 4 or greater" (a 3-power creature does not qualify).
//!
//! Akiri, Fearless Voyager ("...with one or more equipped creatures") is the
//! same shape, so the parser test in
//! `phase-parser/src/parser/oracle_trigger_tests.rs` covers both cards; these
//! tests exercise the shared trigger.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const BITTER_WORK: &str =
    "Whenever you attack a player with one or more creatures with power 4 or greater, draw a card.";

const JACE_BELEREN: &str =
    "+2: Each player draws a card.\n-1: Target player draws a card.\n-10: Target player mills twenty cards.";

/// Number of cards in `player`'s hand right now.
fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.hand.len())
        .unwrap_or(0)
}

struct Board {
    runner: GameRunner,
    attackers: Vec<ObjectId>,
    /// P1's planeswalker, when the scenario has one.
    planeswalker: Option<ObjectId>,
}

/// Bitter Work on P0's battlefield plus P0 creatures with the given
/// power/toughness, and optionally a P1 planeswalker to attack instead of the
/// player. P0 is the active player, ready to declare attackers.
fn setup(power_and_toughness: &[(i32, i32)], with_planeswalker: bool) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let planeswalker = with_planeswalker.then(|| {
        scenario
            .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
            .id()
    });
    let attackers = power_and_toughness
        .iter()
        .enumerate()
        .map(|(index, (power, toughness))| {
            scenario
                .add_creature(P0, &format!("Attacker {index}"), *power, *toughness)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    Board {
        runner,
        attackers,
        planeswalker,
    }
}

/// Declare `attacks` and let the attack triggers settle.
fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.pass_both_players();
    runner
        .declare_attackers(attacks)
        .expect("attackers are declared");
    runner.advance_until_stack_empty();
}

/// CR 508.1: a 4-power attacker satisfies "one or more creatures with power 4
/// or greater".
#[test]
fn power_four_attacker_draws() {
    let board = setup(&[(4, 4)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "Bitter Work must draw for a 4-power attacker"
    );
}

/// CR 508.1: a 3-power attacker does not satisfy "power 4 or greater".
#[test]
fn power_three_attacker_does_not_draw() {
    let board = setup(&[(3, 3)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "Bitter Work must not draw for a 3-power attacker"
    );
}

/// CR 603.2c: "one or more" fires once per batch, not once per qualifying
/// attacker.
#[test]
fn two_qualifying_attackers_draw_once() {
    let board = setup(&[(4, 4), (5, 5)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "two qualifying attackers are one batched trigger"
    );
}

/// CR 508.3e: the head is "you attack a PLAYER" — an attack directed only at a
/// planeswalker is not a player attack, even with a qualifying 4-power
/// attacker.
#[test]
fn planeswalker_only_attack_does_not_draw() {
    let board = setup(&[(4, 4)], true);
    let mut runner = board.runner;
    let walker = board.planeswalker.expect("scenario has a planeswalker");
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &[(board.attackers[0], AttackTarget::Planeswalker(walker))],
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "an attack directed at a planeswalker is not an attack on a player"
    );
}

/// CR 508.3e: the quantifier is per attacker against the attacked PLAYER, so a
/// 4-power creature sent at the planeswalker does not qualify the attack even
/// while a 3-power creature attacks the player.
#[test]
fn planeswalker_attacker_does_not_qualify_the_player_attack() {
    let board = setup(&[(4, 4), (3, 3)], true);
    let mut runner = board.runner;
    let walker = board.planeswalker.expect("scenario has a planeswalker");
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &[
            (board.attackers[0], AttackTarget::Planeswalker(walker)),
            (board.attackers[1], AttackTarget::Player(P1)),
        ],
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "the 4-power attacker is not attacking the player, so nothing qualifies"
    );
}
