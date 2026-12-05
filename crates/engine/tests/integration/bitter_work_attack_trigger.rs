//! Bitter Work — "Whenever you attack a player with one or more creatures with
//! power 4 or greater, draw a card."
//!
//! CR 508.1a + CR 508.3e + CR 603.2c: the head names an attacked PLAYER, so a
//! creature sent only at a planeswalker neither satisfies it nor lends its
//! power to another attacker's qualifier, and the per-attacker filter is
//! "power 4 or greater" (a 3-power creature does not qualify). "One or more"
//! needs no batch flag: CR 508.3e's event occurs once per attacked player no
//! matter how many creatures attacked them, so two qualifying attackers on the
//! same player draw once while two attacked players draw once each.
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
use engine::types::triggers::{AttackTargetFilter, TriggerMode};

const P2: PlayerId = PlayerId(2);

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

/// Reach guard for the negative rows (oracle-parser skill §9a): the same Oracle
/// text the scenario parses must produce a `YouAttack` trigger bound to the
/// attacked PLAYER, with the power-4 rider attached and WITHOUT the
/// whole-declaration batch flag. Without this, a regression that drops the head
/// to `Unknown`, loses the destination filter, or re-adds `batched` would let a
/// "does not draw" assertion pass vacuously.
fn assert_trigger_parsed() {
    let parsed = engine::parser::oracle::parse_oracle_text(
        BITTER_WORK,
        "Bitter Work",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    let trigger = parsed
        .triggers
        .iter()
        .find(|trigger| trigger.mode == TriggerMode::YouAttack)
        .unwrap_or_else(|| panic!("Bitter Work must keep a YouAttack trigger: {parsed:?}"));
    assert_eq!(
        trigger.attack_target_filter,
        Some(AttackTargetFilter::Player),
        "CR 508.3e: the attacked-player object must bind"
    );
    assert!(
        !trigger.batched,
        "CR 508.3e: the per-player fan-out is the \"one or more\" ceiling; `batched` \
         would collapse two attacked players into one firing"
    );
    assert!(
        trigger.valid_card.is_some(),
        "the power-4 rider must survive as the per-attacker gate"
    );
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

/// CR 508.1a: a 4-power attacker satisfies "one or more creatures with power 4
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

/// CR 508.1a: a 3-power attacker does not satisfy "power 4 or greater". The
/// reach guard keeps this negative from passing vacuously if the head regresses
/// to `Unknown`.
#[test]
fn power_three_attacker_does_not_draw() {
    assert_trigger_parsed();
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

/// CR 508.3e + CR 603.2c: the attack event occurs once for the attacked player
/// no matter how many creatures attacked them, so two qualifying attackers on
/// the same player draw once.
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
        "two qualifying attackers on one player are a single CR 508.3e occurrence"
    );
}

/// CR 508.3e: the head is "you attack a PLAYER" — an attack directed only at a
/// planeswalker is not a player attack, even with a qualifying 4-power
/// attacker. The reach guard proves the trigger parsed.
#[test]
fn planeswalker_only_attack_does_not_draw() {
    assert_trigger_parsed();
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

/// CR 508.3e + CR 603.2c: the trigger event is the attack on the PLAYER, and
/// the per-attacker filter applies to the creatures attacking THAT player, so a
/// 4-power creature sent at the planeswalker does not qualify the attack even
/// while a 3-power creature attacks the player. The reach guard proves the
/// trigger parsed.
#[test]
fn planeswalker_attacker_does_not_qualify_the_player_attack() {
    assert_trigger_parsed();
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

/// CR 508.3e + CR 603.2c: attacking two players in one declaration is two
/// occurrences, so the ability triggers once for EACH attacked player. The
/// whole-declaration batch (`batched`) collapses them into one firing and draws
/// once; the Akiri ruling states the required shape ("you draw just one card
/// per player you attack ... no matter how many equipped creatures you attack
/// them with beyond the first").
#[test]
fn two_attacked_players_draw_once_each() {
    assert_trigger_parsed();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let lane_p1 = scenario.add_creature(P0, "P1 lane", 4, 4).id();
    let lane_p2 = scenario.add_creature(P0, "P2 lane", 5, 5).id();
    let mut runner = scenario.build();
    let before = hand_size(&runner, P0);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (lane_p1, AttackTarget::Player(P1)),
            (lane_p2, AttackTarget::Player(P2)),
        ])
        .expect("attackers are declared");
    runner.advance_until_stack_empty();

    assert_eq!(
        hand_size(&runner, P0),
        before + 2,
        "one firing per attacked player: the P1 lane and the P2 lane each draw once"
    );
}
