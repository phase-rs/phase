//! Issue #12452: Jolene, the Plunder Queen's "Whenever a player attacks one or
//! more of your opponents" also triggered on an attack against her controller.
//!
//! https://github.com/phase-rs/phase/issues/12452
//!
//! CR references:
//!   - CR 508.3e: "Whenever [a player] attacks [another player]" is about
//!     creatures attacking that player, not a planeswalker or battle.
//!   - CR 102.3: a teammate is not an opponent.
//!   - CR 603.2c: the set of opponents is one occurrence however many of them
//!     are attacked.
//!   - CR 805.10b: a team declares attackers together, so one declaration can
//!     hold two attacking players.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const JOLENE: &str = "Whenever a player attacks one or more of your opponents, that attacking player creates a Treasure token.\nIf you would create one or more Treasure tokens, instead create those tokens plus an additional Treasure token.\nSacrifice five Treasures: Put five +1/+1 counters on Jolene.";
const BREENA: &str = "Flying\nWhenever a player attacks one of your opponents, if that opponent has more life than another of your opponents, that attacking player draws a card and you put two +1/+1 counters on a creature you control.";
const COMBAT_CALLIGRAPHER: &str = "Flying\nInklings can't attack you or planeswalkers you control.\nWhenever a player attacks one of your opponents, that attacking player creates a tapped 2/1 white and black Inkling creature token with flying that's attacking that opponent.";
const ELLIE_BRICK_MASTER: &str = "Distract the Horde — Whenever a player attacks one of your opponents, that attacking player creates a tapped 1/1 black Fungus Zombie creature token named Cordyceps Infected that's attacking that opponent.\nPartner—Survivors (You can have two commanders if both have this ability.)";

fn add_jolene(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Jolene, the Plunder Queen", 2, 2, JOLENE)
        .id()
}

fn make_active(runner: &mut GameRunner, player: PlayerId) {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
}

fn order_triggers(runner: &mut GameRunner) {
    while let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order triggers");
    }
}

/// Make `attacker` the active player, declare `attacks`, and put the triggers
/// on the stack.
fn declare(runner: &mut GameRunner, attacker: PlayerId, attacks: &[(ObjectId, AttackTarget)]) {
    if attacker != P0 {
        make_active(runner, attacker);
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("declare attackers");
    // CR 805.10b: a teammate who can still act on the team's declaration is
    // prompted next; an empty share leaves `attacks` as the whole declaration.
    while let WaitingFor::DeclareAttackers { .. } = &runner.state().waiting_for {
        runner
            .declare_attackers(&[])
            .expect("teammate stages an empty share");
    }
    order_triggers(runner);
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .map(|combat| combat.attackers.len()),
        Some(attacks.len()),
        "reach guard: the attack is declared"
    );
}

fn triggers_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .count()
}

fn drain(runner: &mut GameRunner) {
    for _ in 0..64 {
        order_triggers(runner);
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state while draining the stack: {other:?}"),
        }
    }
    panic!("the stack did not drain");
}

fn treasures(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.is_token
                && object.controller == player
                && object.name.eq_ignore_ascii_case("Treasure Token")
        })
        .count()
}

/// P0 controls Jolene at a free-for-all table; `attacker` sends one creature at
/// each of `defenders`, in that order.
fn jolene_board(players: u8, attacker: PlayerId, defenders: &[PlayerId]) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(players, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let jolene = add_jolene(&mut scenario);
    let attacks: Vec<(ObjectId, AttackTarget)> = defenders
        .iter()
        .map(|&defender| {
            (
                scenario.add_creature(attacker, "Hill Giant", 3, 3).id(),
                AttackTarget::Player(defender),
            )
        })
        .collect();
    let mut runner = scenario.build();
    declare(&mut runner, attacker, &attacks);
    (runner, jolene)
}

/// CR 508.3e: Jolene's controller is not one of her opponents.
#[test]
fn attacking_only_the_controller_does_not_trigger() {
    let (mut runner, jolene) = jolene_board(3, P1, &[P0]);
    assert_eq!(triggers_from(&runner, jolene), 0);
    drain(&mut runner);
    assert_eq!(treasures(&runner, P1), 0);
    assert_eq!(treasures(&runner, P0), 0);
}

/// CR 111.2: the attacking player creates the Treasure.
#[test]
fn attacking_an_opponent_gives_the_attacker_a_treasure() {
    let (mut runner, jolene) = jolene_board(3, P1, &[P2]);
    assert_eq!(triggers_from(&runner, jolene), 1);
    drain(&mut runner);
    assert_eq!(treasures(&runner, P1), 1);
    assert_eq!(treasures(&runner, P0), 0);
}

/// CR 603.2c: two attacked opponents are one occurrence for the set.
#[test]
fn attacking_two_opponents_triggers_once() {
    let (mut runner, jolene) = jolene_board(4, P1, &[P2, P3]);
    assert_eq!(triggers_from(&runner, jolene), 1);
    drain(&mut runner);
    assert_eq!(treasures(&runner, P1), 1);
}

#[test]
fn attacking_the_controller_and_an_opponent_triggers_once() {
    for defenders in [[P0, P2], [P2, P0]] {
        let (mut runner, jolene) = jolene_board(3, P1, &defenders);
        assert_eq!(triggers_from(&runner, jolene), 1, "{defenders:?}");
        drain(&mut runner);
        assert_eq!(treasures(&runner, P1), 1, "{defenders:?}");
    }
}

/// CR 508.3e: a planeswalker an opponent controls is not that player.
#[test]
fn attacking_an_opponents_planeswalker_does_not_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let jolene = add_jolene(&mut scenario);
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let walker = scenario
        .add_creature(P2, "Test Planeswalker", 0, 0)
        .as_planeswalker_with_loyalty("Test", 5)
        .id();
    let mut runner = scenario.build();

    declare(
        &mut runner,
        P1,
        &[(giant, AttackTarget::Planeswalker(walker))],
    );
    assert_eq!(triggers_from(&runner, jolene), 0);
    drain(&mut runner);
    assert_eq!(treasures(&runner, P1), 0);
}

/// CR 805.10b + CR 603.2c: in one combined declaration, each attacking player is
/// its own occurrence, however many opponents that player attacks.
#[test]
fn two_headed_giant_triggers_once_per_attacking_player() {
    for reversed in [false, true] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let jolene = add_jolene(&mut scenario);
        let first = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let second = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let teammate = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();

        let mut attacks = vec![
            (first, AttackTarget::Player(P2)),
            (second, AttackTarget::Player(P3)),
            (teammate, AttackTarget::Player(P3)),
        ];
        if reversed {
            attacks.reverse();
        }
        declare(&mut runner, P0, &attacks);
        assert_eq!(
            triggers_from(&runner, jolene),
            2,
            "reversed = {reversed}: one firing per attacking player"
        );
        drain(&mut runner);
        assert_eq!(
            treasures(&runner, P0),
            2,
            "reversed = {reversed}: Jolene's controller adds one Treasure"
        );
        assert_eq!(treasures(&runner, P1), 1, "reversed = {reversed}");
    }
}

/// CR 102.3: a teammate is not an opponent.
#[test]
fn two_headed_giant_attack_on_the_controllers_team_does_not_trigger() {
    for (attacker, defender, expected) in [(P2, P1, 0), (P0, P2, 1)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let jolene = add_jolene(&mut scenario);
        let giant = scenario.add_creature(attacker, "Hill Giant", 3, 3).id();
        let mut runner = scenario.build();

        declare(
            &mut runner,
            attacker,
            &[(giant, AttackTarget::Player(defender))],
        );
        assert_eq!(
            triggers_from(&runner, jolene),
            expected,
            "{attacker:?} attacks {defender:?}"
        );
    }
}

/// CR 603.2c: "one of your opponents" stays one occurrence per attacked
/// opponent.
#[test]
fn singular_opponent_heads_still_trigger_per_attacked_opponent() {
    for (name, oracle) in [
        ("Breena, the Demagogue", BREENA),
        ("Combat Calligrapher", COMBAT_CALLIGRAPHER),
        ("Ellie, Brick Master", ELLIE_BRICK_MASTER),
    ] {
        let mut scenario = GameScenario::new_n_player(4, 7);
        scenario.at_phase(Phase::PreCombatMain);
        // Breena's "if" holds for both attacked opponents.
        scenario.with_life(P1, 10);
        scenario.with_life(P2, 40);
        scenario.with_life(P3, 30);
        let source = scenario
            .add_creature_from_oracle(P0, name, 3, 3, oracle)
            .id();
        let x = scenario.add_creature(P1, "Giant X", 3, 3).id();
        let y = scenario.add_creature(P1, "Giant Y", 3, 3).id();
        let mut runner = scenario.build();

        declare(
            &mut runner,
            P1,
            &[(x, AttackTarget::Player(P2)), (y, AttackTarget::Player(P3))],
        );
        assert_eq!(triggers_from(&runner, source), 2, "{name}");
    }
}

/// CR 508.3e: "a player" includes Jolene's controller.
#[test]
fn the_controllers_own_attack_triggers_once() {
    let (mut runner, jolene) = jolene_board(3, P0, &[P1, P2]);
    assert_eq!(triggers_from(&runner, jolene), 1);
    drain(&mut runner);
    assert_eq!(treasures(&runner, P0), 2);
}
