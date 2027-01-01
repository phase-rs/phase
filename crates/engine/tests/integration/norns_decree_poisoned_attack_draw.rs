//! Norn's Decree end to end through the real attack and combat pipeline.
//!
//! Oracle text: "Whenever one or more creatures an opponent controls deal
//! combat damage to you, that opponent gets a poison counter.\nWhenever a
//! player attacks, if one or more players being attacked are poisoned, the
//! attacking player draws a card."
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 122.1f: a player with one or more poison counters is "poisoned".
//!   - CR 508.1b + CR 508.6: a player is being attacked when a creature is
//!     declared attacking that player; attacking a planeswalker does not attack
//!     its controller.
//!   - CR 508.3d + CR 506.2: "Whenever [a player] attacks" triggers once per
//!     declaration, for any player including the Decree's controller; "the
//!     attacking player" is the active player who declared the attackers.
//!   - CR 109.5: "you" is the Decree's controller, so combat damage to another
//!     player does not trigger the first ability.
//!   - CR 120.2a + CR 120.2b: only damage dealt in combat is combat damage;
//!     damage from an activated ability does not trigger it.
//!   - CR 603.4: the intervening "if" is checked when the trigger event occurs
//!     and again as the ability resolves.
//!   - CR 120.1 + CR 510.2 + CR 603.2c: simultaneous combat damage to a player
//!     is one batched event; "that opponent" is the controller of the creatures
//!     that dealt it.
//!   - CR 603.10: the trigger condition, and so "that opponent", is read from
//!     the objects as they were immediately after the damage event; a later
//!     control change does not move it.
//!   - CR 603.2c + CR 102.3 + CR 810.10: in Two-Headed Giant each opposing
//!     controller's creatures are a separate occurrence; each opponent gets its
//!     own counter, shared by its team.
//!   - CR 510.2 + CR 614.9 + CR 603.2c: the same per-controller split drives
//!     Nelly Borca, Impulsive Accuser, the other printed "one or more creatures
//!     an opponent controls deal combat damage" card: a redirected blocker's
//!     damage and an attacker's damage to one player are one event holding one
//!     occurrence per controller.

use engine::game::combat::AttackTarget;
use engine::game::players::{team_life_total, team_poison_total};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CombatDamageAssignmentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const NORNS_DECREE_ORACLE: &str = "Whenever one or more creatures an opponent controls deal \
combat damage to you, that opponent gets a poison counter.\nWhenever a player attacks, if one or \
more players being attacked are poisoned, the attacking player draws a card.";

const JACE_BELEREN_ORACLE: &str = "[+2]: Each player draws a card.\n[\u{2212}1]: Target player \
draws a card.\n[\u{2212}10]: Target player mills twenty cards.";

const WALL_OF_WOOD_ORACLE: &str = "Defender (This creature can't attack.)";

const PRODIGAL_PYROMANCER_ORACLE: &str = "{T}: This creature deals 1 damage to any target.";

const RAY_OF_COMMAND_ORACLE: &str = "Untap target creature an opponent controls and gain control \
of it until end of turn. That creature gains haste until end of turn. When you lose control of the \
creature, tap it.";

/// A `player_count`-player game at P0's precombat main with Norn's Decree on
/// `decree_controller`'s battlefield, a library for every player, and
/// `attacker_count` vanilla Grizzly Bears for P1.
fn build(
    player_count: u8,
    decree_controller: PlayerId,
    attacker_count: usize,
) -> (GameScenario, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(player_count, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..player_count {
        scenario.with_library_top(PlayerId(seat), &["Library card A", "Library card B"]);
    }
    scenario.add_enchantment_from_oracle(decree_controller, "Norn's Decree", NORNS_DECREE_ORACLE);
    let attackers = (0..attacker_count)
        .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
        .collect();
    (scenario, attackers)
}

fn set_poison(runner: &mut GameRunner, player: PlayerId, counters: u32) {
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|seat| seat.id == player)
        .expect("seat")
        .poison_counters = counters;
}

fn poison(runner: &GameRunner, player: PlayerId) -> u32 {
    runner
        .state()
        .players
        .iter()
        .find(|seat| seat.id == player)
        .expect("seat")
        .poison_counters
}

fn hand_sizes(runner: &GameRunner) -> Vec<usize> {
    runner
        .state()
        .players
        .iter()
        .map(|seat| seat.hand.len())
        .collect()
}

/// Hand the turn to P1 and pass priority until it declares attackers.
fn reach_p1_attack_declaration(runner: &mut GameRunner) {
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    for _ in 0..16 {
        if let WaitingFor::DeclareAttackers { player, .. } = &runner.state().waiting_for {
            assert_eq!(*player, P1, "P1 declares attackers");
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to declare attackers");
    }
    panic!(
        "did not reach attacker declaration: {:?}",
        runner.state().waiting_for
    );
}

fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    reach_p1_attack_declaration(runner);
    runner
        .declare_attackers(attacks)
        .expect("P1's attack declaration should succeed");
}

/// Resolve every trigger the declaration put on the stack, then assert the
/// game is back at a priority window with nothing pending.
fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the stack drains");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no stuck prompt: {:?}",
        runner.state().waiting_for
    );
}

/// Drive the rest of combat with no blocks until the combat damage triggers
/// have resolved, then assert the game is in the postcombat main phase with an
/// empty stack and a player holding priority. Any other prompt, a rejected
/// pass, or a combat that does not end within the bound fails the test, so no
/// caller can read life or poison from a combat that stopped part way.
fn resolve_combat(runner: &mut GameRunner) {
    const MAX_ACTIONS: usize = 60;
    for _ in 0..MAX_ACTIONS {
        if runner.state().phase == Phase::PostCombatMain && runner.state().stack.is_empty() {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blocks");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority through combat should succeed");
            }
            other => panic!("unexpected prompt during combat: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat ran to the postcombat main phase within {MAX_ACTIONS} actions: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "every combat trigger resolved: {:?}",
        runner.stack_names()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "a player holds priority after combat: {:?}",
        runner.state().waiting_for
    );
}

/// CR 603.4: an intervening-if attack trigger "triggers only if" its condition
/// is true when the declaration happens. Read right after the declaration,
/// before any trigger resolves: a player holds priority, so every trigger the
/// declaration created is on the stack (CR 117.5), and exactly `expected` of
/// them are Norn's Decree's.
fn assert_decree_attack_triggers(runner: &GameRunner, expected: usize) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration's triggers are on the stack, none pending: {:?}",
        runner.state().waiting_for
    );
    let decree_triggers = runner
        .stack_names()
        .iter()
        .filter(|name| name.as_str() == "Norn's Decree")
        .count();
    assert_eq!(
        decree_triggers, expected,
        "Norn's Decree attack triggers right after the declaration"
    );
}

/// R1: P1 attacks a poisoned P0 in a three-player game; Norn's Decree belongs
/// to P2. The attacking player (P1) draws exactly one card; nobody else does.
#[test]
fn norns_decree_attacking_a_poisoned_player_draws_the_attacker_a_card() {
    let (scenario, attackers) = build(3, P2, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);

    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);

    let after = hand_sizes(&runner);
    assert_eq!(after[1], before[1] + 1, "the attacking player draws a card");
    assert_eq!(after[0], before[0], "the attacked player does not draw");
    assert_eq!(after[2], before[2], "the Decree's controller does not draw");
}

/// R2: two attackers in one declaration is still one attack by one player
/// (CR 508.3d): P1 draws exactly one card, and the batch names P1 as the
/// attacking player.
#[test]
fn norns_decree_two_attackers_draw_the_attacking_player_exactly_one_card() {
    let (scenario, attackers) = build(3, P2, 2);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 2);
    let before = hand_sizes(&runner);

    declare(
        &mut runner,
        &[
            (attackers[0], AttackTarget::Player(P0)),
            (attackers[1], AttackTarget::Player(P0)),
        ],
    );
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);

    let after = hand_sizes(&runner);
    assert_eq!(after[1], before[1] + 1, "the attacking player draws once");
    assert_eq!(after[0], before[0], "the attacked player does not draw");
    assert_eq!(after[2], before[2], "the Decree's controller does not draw");
}

/// R3: the poisoned player must be one of the players being attacked. P2 is
/// poisoned but not attacked: no draw. Paired: P1 attacks the poisoned P2
/// while P0 is unpoisoned: P1 draws.
#[test]
fn norns_decree_requires_the_poisoned_player_to_be_attacked() {
    let (scenario, attackers) = build(3, P2, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P2, 3);
    let before = hand_sizes(&runner);
    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    assert_decree_attack_triggers(&runner, 0);
    settle(&mut runner);
    assert_eq!(
        hand_sizes(&runner),
        before,
        "an unpoisoned attacked player draws the attacker nothing"
    );

    let (scenario, attackers) = build(3, P2, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P2, 3);
    let before = hand_sizes(&runner);
    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P2))]);
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);
    let after = hand_sizes(&runner);
    assert_eq!(
        after[1],
        before[1] + 1,
        "attacking the poisoned player draws the attacker a card"
    );
    assert_eq!(after[0], before[0]);
    assert_eq!(after[2], before[2]);
}

/// R4: attacking only a planeswalker does not attack its controller
/// (CR 508.6). P0 is poisoned and controls Jace Beleren; P1 attacks only the
/// planeswalker: no player is being attacked, so nobody draws. Paired: the
/// same board attacking P0 directly draws P1 a card.
#[test]
fn norns_decree_planeswalker_only_attack_does_not_count_its_controller() {
    let (mut scenario, attackers) = build(3, P2, 1);
    let jace = scenario
        .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN_ORACLE)
        .id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);

    declare(
        &mut runner,
        &[(attackers[0], AttackTarget::Planeswalker(jace))],
    );
    assert_decree_attack_triggers(&runner, 0);
    settle(&mut runner);

    assert_eq!(
        hand_sizes(&runner),
        before,
        "a planeswalker-only attack attacks no poisoned player"
    );

    let (mut scenario, attackers) = build(3, P2, 1);
    scenario.add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN_ORACLE);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);
    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);
    assert_eq!(
        hand_sizes(&runner)[1],
        before[1] + 1,
        "reach guard: attacking the poisoned P0 itself draws P1 a card"
    );
}

/// R5: the intervening-if is rechecked on resolution (CR 603.4). The trigger
/// goes on the stack while P0 is poisoned; P0 loses every poison counter
/// before it resolves, so P1 draws nothing.
#[test]
fn norns_decree_rechecks_the_poisoned_condition_on_resolution() {
    let (scenario, attackers) = build(3, P2, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);

    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    // Reach guard: the attack trigger fired while P0 was poisoned.
    assert_decree_attack_triggers(&runner, 1);
    set_poison(&mut runner, P0, 0);
    settle(&mut runner);

    assert_eq!(
        hand_sizes(&runner),
        before,
        "the condition is false on resolution, so the ability does nothing"
    );
}

/// R6: the two-player game: P1 attacks the poisoned P0, who controls the
/// Decree, and P1 draws.
#[test]
fn norns_decree_two_player_attack_on_poisoned_opponent_draws() {
    let (scenario, attackers) = build(2, P0, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);

    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);

    let after = hand_sizes(&runner);
    assert_eq!(after[1], before[1] + 1, "the attacking player draws");
    assert_eq!(after[0], before[0]);
}

/// R7: the first trigger. Two of P1's creatures deal combat damage to P0, the
/// Decree's controller, in one combat damage step: one batched event, so P1
/// ("that opponent") gets exactly one poison counter and nobody else gets any.
#[test]
fn norns_decree_combat_damage_poisons_the_attacking_opponent_once() {
    let (scenario, attackers) = build(3, P0, 2);
    let mut runner = scenario.build();
    let p0_life = runner.life(P0);

    declare(
        &mut runner,
        &[
            (attackers[0], AttackTarget::Player(P0)),
            (attackers[1], AttackTarget::Player(P0)),
        ],
    );
    resolve_combat(&mut runner);

    assert_eq!(
        runner.life(P0),
        p0_life - 4,
        "reach guard: both attackers dealt combat damage to P0"
    );
    assert_eq!(poison(&runner, P1), 1, "the damage sources' controller");
    assert_eq!(poison(&runner, P0), 0, "never the damaged player");
    assert_eq!(poison(&runner, P2), 0, "never an uninvolved player");
}

/// R8: "you" is the Decree's controller (CR 109.5). In a three-player game
/// the Decree belongs to P2 and P1's Grizzly Bears deal combat damage to P0:
/// the damaged player is not the Decree's controller, so nobody gets a poison
/// counter. Paired: the same attack with the Decree on P0 poisons P1.
#[test]
fn norns_decree_combat_damage_to_another_player_poisons_nobody() {
    let (scenario, attackers) = build(3, P2, 1);
    let mut runner = scenario.build();
    let p0_life = runner.life(P0);

    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    resolve_combat(&mut runner);

    assert_eq!(
        runner.life(P0),
        p0_life - 2,
        "reach guard: the Grizzly Bears dealt combat damage to P0"
    );
    assert_eq!(poison(&runner, P0), 0);
    assert_eq!(poison(&runner, P1), 0, "P2 was not dealt the damage");
    assert_eq!(poison(&runner, P2), 0);

    let (scenario, attackers) = build(3, P0, 1);
    let mut runner = scenario.build();
    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    resolve_combat(&mut runner);
    assert_eq!(
        poison(&runner, P1),
        1,
        "reach guard: the same hit on the Decree's controller poisons P1"
    );
}

/// R9: only combat damage counts (CR 120.2a + CR 120.2b: damage from an
/// ability is not combat damage; issue #8127). P1's Prodigal Pyromancer deals 1 noncombat damage to P0, the
/// Decree's controller, with its activated ability: P0 loses the life and
/// nobody gets a poison counter. Paired: the same Pyromancer dealing combat
/// damage to P0 poisons P1.
#[test]
fn norns_decree_noncombat_damage_from_an_opponents_creature_poisons_nobody() {
    let (mut scenario, _) = build(2, P0, 0);
    let pyromancer = scenario
        .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER_ORACLE)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let p0_life = runner.life(P0);

    runner.activate(pyromancer, 0).target_player(P0).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.life(P0),
        p0_life - 1,
        "reach guard: the Pyromancer dealt 1 damage to P0"
    );
    assert_eq!(poison(&runner, P1), 0, "noncombat damage gives no counter");
    assert_eq!(poison(&runner, P0), 0);

    let (mut scenario, _) = build(2, P0, 0);
    let pyromancer = scenario
        .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER_ORACLE)
        .id();
    let mut runner = scenario.build();
    let p0_life = runner.life(P0);
    declare(&mut runner, &[(pyromancer, AttackTarget::Player(P0))]);
    resolve_combat(&mut runner);
    assert_eq!(
        runner.life(P0),
        p0_life - 1,
        "reach guard: the Pyromancer dealt 1 combat damage to P0"
    );
    assert_eq!(
        poison(&runner, P1),
        1,
        "reach guard: the same creature's combat damage poisons P1"
    );
}

/// R11: "a player" includes the Decree's controller (CR 508.3d). P1 controls
/// the Decree and attacks the poisoned P0 with its own Grizzly Bears, so P1
/// draws a card.
#[test]
fn norns_decree_its_controller_attacking_a_poisoned_player_draws() {
    let (scenario, attackers) = build(2, P1, 1);
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    let before = hand_sizes(&runner);

    declare(&mut runner, &[(attackers[0], AttackTarget::Player(P0))]);
    assert_decree_attack_triggers(&runner, 1);
    settle(&mut runner);

    let after = hand_sizes(&runner);
    assert_eq!(after[1], before[1] + 1, "the Decree's controller draws");
    assert_eq!(after[0], before[0]);
}

const HERO_OF_BLADEHOLD_ORACLE: &str = "Battle cry (Whenever this creature attacks, each other \
attacking creature gets +1/+0 until end of turn.)\nWhenever this creature attacks, create two 1/1 \
white Soldier creature tokens that are tapped and attacking.";

/// R12: "the attacking player" is the player who declared the attack
/// (CR 506.2 + CR 508.3d), fixed by the declaration. P1 controls the Decree
/// and attacks the poisoned P0 with Hero of Bladehold alone. P1 orders the
/// Decree's trigger to resolve last; the Hero's tokens enter attacking P0.
/// With the Decree's trigger on the stack, P0 takes the Hero with Ray of
/// Command (removing it from combat, CR 506.4). The tokens still attack the
/// poisoned P0, so the intervening if holds on resolution (CR 603.4), and P1
/// draws, not P0.
#[test]
fn norns_decree_stolen_single_attacker_still_draws_the_declaring_player() {
    let (mut scenario, _) = build(2, P1, 0);
    let hero = scenario
        .add_creature(P1, "Hero of Bladehold", 3, 4)
        .from_oracle_text_with_keywords(&["Battle cry"], HERO_OF_BLADEHOLD_ORACLE)
        .id();
    let ray_of_command = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P0, 1);
    declare(&mut runner, &[(hero, AttackTarget::Player(P0))]);

    for _ in 0..40 {
        if runner.stack_names() == vec!["Norn's Decree".to_string()]
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                // Index 0 is placed first and resolves last (CR 405.3).
                let decree = triggers
                    .iter()
                    .position(|trigger| trigger.source_name == "Norn's Decree")
                    .expect("the Decree's attack trigger is pending");
                let order = std::iter::once(decree)
                    .chain((0..triggers.len()).filter(|&index| index != decree))
                    .collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order the Decree's trigger last");
            }
            WaitingFor::EntryAttackTargetChoice { .. } => {
                runner
                    .act(GameAction::ChooseEntryAttackTarget {
                        target: AttackTarget::Player(P0),
                    })
                    .expect("the Soldier tokens attack P0");
            }
            _ => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the Hero's triggers");
            }
        }
    }
    let soldiers_attacking = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.name == "Soldier Token" && obj.tapped)
        .count();
    assert_eq!(
        soldiers_attacking, 2,
        "reach guard: the Hero's Soldier tokens entered tapped and attacking"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, hero);
    // Measured after Ray of Command left P0's hand, with the Decree's
    // trigger still on the stack.
    let before = hand_sizes(&runner);
    settle(&mut runner);

    let after = hand_sizes(&runner);
    assert_eq!(after[1], before[1] + 1, "the declaring player draws");
    assert_eq!(
        after[0], before[0],
        "not the stolen attacker's new controller"
    );
}

/// Drive combat, declaring `blocks` (blocker, attacker), until the combat
/// damage trigger is on the stack in the combat damage step. A trampler
/// assigns each blocker its lethal minimum and the rest to the player.
fn reach_combat_damage_trigger(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
    for _ in 0..60 {
        if runner.state().phase == Phase::CombatDamage && !runner.state().stack.is_empty() {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: blocks.to_vec(),
                    })
                    .expect("declare blocks");
            }
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                ..
            } => {
                let assignments: Vec<(ObjectId, u32)> = blockers
                    .iter()
                    .map(|slot| (slot.blocker_id, slot.lethal_minimum))
                    .collect();
                let assigned: u32 = assignments.iter().map(|(_, amount)| amount).sum();
                runner
                    .act(GameAction::AssignCombatDamage {
                        mode: CombatDamageAssignmentMode::Normal,
                        assignments,
                        trample_damage: total_damage - assigned,
                        controller_damage: 0,
                    })
                    .expect("assign lethal to blockers, the rest tramples over");
            }
            _ => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to combat damage");
            }
        }
    }
    panic!(
        "the combat damage trigger never reached the stack: {:?}",
        runner.state().waiting_for
    );
}

/// With the combat damage trigger on the stack, P0 casts the real Ray of
/// Command on `stolen` and lets it resolve, leaving the trigger on the stack.
fn steal_with_ray_of_command(runner: &mut GameRunner, ray_of_command: ObjectId, stolen: ObjectId) {
    while matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1) {
        runner.act(GameAction::PassPriority).expect("P1 passes");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority with the trigger on the stack: {:?}",
        runner.state().waiting_for
    );
    let mana = [(ManaType::Blue, 1), (ManaType::Colorless, 3)];
    for (ty, count) in mana {
        for _ in 0..count {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(ty, ObjectId(0), false, vec![]));
        }
    }
    let stack_before = runner.state().stack.len();
    runner
        .cast(ray_of_command)
        .target_objects(&[stolen])
        .commit();
    assert_eq!(
        runner.state().stack.len(),
        stack_before + 1,
        "Ray of Command is on the stack above the trigger"
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        runner.state().objects[&stolen].controller,
        P0,
        "reach guard: Ray of Command took control of the attacker"
    );
    assert_eq!(
        runner.stack_names(),
        vec!["Norn's Decree".to_string()],
        "reach guard: the combat damage trigger is still waiting"
    );
}

/// A two-player game with the Decree on P0's side, P1's `attacker_count`
/// Bears attacking P0, and the real Ray of Command in P0's hand.
fn build_steal_after_damage(attacker_count: usize) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let (mut scenario, attackers) = build(2, P0, attacker_count);
    let ray_of_command = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = scenario.build();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P0)))
        .collect();
    declare(&mut runner, &attacks);
    (runner, attackers, ray_of_command)
}

/// R10: "that opponent" is fixed by the damage event (CR 603.10). P1's Bear
/// deals combat damage to P0; with the trigger on the stack P0 takes the Bear
/// with Ray of Command. The Bear dealt the damage as P1's attacker (a control
/// change removes it from combat, CR 506.4), so P1 still gets the poison
/// counter and P0 gets none.
#[test]
fn norns_decree_stolen_attacker_still_poisons_the_attacking_opponent() {
    let (mut runner, attackers, ray_of_command) = build_steal_after_damage(1);
    let p0_life = runner.life(P0);
    reach_combat_damage_trigger(&mut runner, &[]);
    assert_eq!(
        runner.life(P0),
        p0_life - 2,
        "reach guard: the Bear dealt combat damage to P0"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, attackers[0]);
    settle(&mut runner);

    assert_eq!(poison(&runner, P1), 1, "the controller at the damage event");
    assert_eq!(poison(&runner, P0), 0, "not the creature's new controller");
}

/// R10 (two attackers): one of the two Bears that dealt the batched combat
/// damage is stolen before the trigger resolves. Both sources were P1's when
/// they dealt the damage, so P1 still gets exactly one poison counter.
#[test]
fn norns_decree_one_stolen_attacker_of_two_still_poisons_the_attacking_opponent() {
    let (mut runner, attackers, ray_of_command) = build_steal_after_damage(2);
    let p0_life = runner.life(P0);
    reach_combat_damage_trigger(&mut runner, &[]);
    assert_eq!(
        runner.life(P0),
        p0_life - 4,
        "reach guard: both Bears dealt combat damage to P0"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, attackers[0]);
    assert_eq!(
        runner.state().objects[&attackers[1]].controller,
        P1,
        "reach guard: the other Bear stays with P1"
    );
    settle(&mut runner);

    assert_eq!(poison(&runner, P1), 1, "the controller at the damage event");
    assert_eq!(
        poison(&runner, P0),
        0,
        "not the stolen Bear's new controller"
    );
}

const GEIST_OF_SAINT_TRAFT_ORACLE: &str = "Hexproof (This creature can't be the target of spells \
or abilities your opponents control.)\nWhenever Geist of Saint Traft attacks, create a 4/4 white \
Angel creature token with flying that's tapped and attacking. Exile that token at end of combat.";

/// A two-player game with the Decree and Wall of Wood on P0's side, the real
/// Geist of Saint Traft attacking P0 for P1, and the real Ray of Command in
/// P0's hand. Returns the runner at P1's declared attack plus the Geist, the
/// Wall and Ray of Command.
fn build_geist_attack() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, _) = build(2, P0, 0);
    let geist = scenario
        .add_creature_from_oracle(
            P1,
            "Geist of Saint Traft",
            2,
            2,
            GEIST_OF_SAINT_TRAFT_ORACLE,
        )
        .id();
    let wall = scenario
        .add_creature(P0, "Wall of Wood", 0, 3)
        .from_oracle_text_with_keywords(&["Defender"], WALL_OF_WOOD_ORACLE)
        .id();
    let ray_of_command = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = scenario.build();
    declare(&mut runner, &[(geist, AttackTarget::Player(P0))]);
    (runner, geist, wall, ray_of_command)
}

/// Resolve the Geist's attack trigger and return the Angel token it created
/// tapped and attacking (CR 508.4: never declared as an attacker).
fn geist_angel_token(runner: &mut GameRunner) -> ObjectId {
    assert_eq!(
        runner.stack_names(),
        vec!["Geist of Saint Traft".to_string()],
        "reach guard: the Geist's attack trigger is on the stack"
    );
    runner.advance_until_stack_empty();
    let angels: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.is_token && obj.name == "Angel Token" && obj.controller == P1 && obj.tapped
        })
        .collect();
    assert_eq!(angels.len(), 1, "the Geist created one tapped Angel token");
    angels[0]
}

/// R10c: a creature put onto the battlefield attacking has no declaration
/// record; its controller at the damage event is still the damage record's
/// (CR 510.2 + CR 603.10). P0's Wall blocks the Geist, so only P1's Angel
/// token deals combat damage to P0; P0 then takes the token with Ray of
/// Command before the trigger resolves. P1 gets the poison counter, not P0.
#[test]
fn norns_decree_stolen_attacking_token_still_poisons_the_attacking_opponent() {
    let (mut runner, geist, wall, ray_of_command) = build_geist_attack();
    let angel = geist_angel_token(&mut runner);
    let p0_life = runner.life(P0);
    reach_combat_damage_trigger(&mut runner, &[(wall, geist)]);
    assert_eq!(
        runner.life(P0),
        p0_life - 4,
        "reach guard: only the Angel token dealt combat damage to P0"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, angel);
    settle(&mut runner);

    assert_eq!(poison(&runner, P1), 1, "the controller at the damage event");
    assert_eq!(poison(&runner, P0), 0, "not the token's new controller");
}

/// R10c (mixed pair): the declared Geist and its Angel token both deal combat
/// damage to P0 in one batched event; the token is stolen before the trigger
/// resolves. Both sources were P1's at the damage event, so P1 gets exactly
/// one poison counter.
#[test]
fn norns_decree_stolen_token_beside_declared_attacker_still_poisons_once() {
    let (mut runner, geist, _wall, ray_of_command) = build_geist_attack();
    let angel = geist_angel_token(&mut runner);
    let p0_life = runner.life(P0);
    reach_combat_damage_trigger(&mut runner, &[]);
    assert_eq!(
        runner.life(P0),
        p0_life - 6,
        "reach guard: the Geist and the Angel token both dealt combat damage to P0"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, angel);
    assert_eq!(
        runner.state().objects[&geist].controller,
        P1,
        "reach guard: the Geist stays with P1"
    );
    settle(&mut runner);

    assert_eq!(poison(&runner, P1), 1, "the controller at the damage event");
    assert_eq!(poison(&runner, P0), 0, "not the token's new controller");
}

const JADE_MONOLITH_ORACLE: &str = "{1}: The next time a source of your choice would deal damage \
to target creature this turn, that source deals that damage to you instead.";

const COLOSSAL_DREADMAW_ORACLE: &str = "Trample (This creature can deal excess combat damage to \
the player or planeswalker it's attacking.)";

/// R10d: one source's two combat damage legs to one player in one step
/// converge into one damage event once their replacements settle (CR 510.2 +
/// CR 120.4b), so the batch carries one summed entry and one damage record.
/// P0's Jade Monolith redirects the Colossal Dreadmaw's lethal
/// share to P0's blocking Wall onto P0 (CR 614.1a), and the trample excess
/// also goes to P0 (CR 702.19b). P0 then takes the Dreadmaw with Ray of
/// Command; "that opponent" is still P1, the controller at the damage event
/// (CR 603.10), so P1 gets the poison counter and P0 gets none.
#[test]
fn norns_decree_stolen_trampler_with_redirected_share_still_poisons_the_attacking_opponent() {
    let (mut scenario, _) = build(2, P0, 0);
    let dreadmaw = scenario
        .add_creature(P1, "Colossal Dreadmaw", 6, 6)
        .from_oracle_text_with_keywords(&["Trample"], COLOSSAL_DREADMAW_ORACLE)
        .id();
    let wall = scenario
        .add_creature(P0, "Wall of Wood", 0, 3)
        .from_oracle_text_with_keywords(&["Defender"], WALL_OF_WOOD_ORACLE)
        .id();
    let jade_monolith = scenario
        .add_artifact_from_oracle(P0, "Jade Monolith", JADE_MONOLITH_ORACLE)
        .id();
    let ray_of_command = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = scenario.build();

    // P0 sets up the redirection shield on the Wall, choosing the Dreadmaw.
    let _ = runner.state_mut().add_mana_to_pool(
        P0,
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
    );
    let activation = runner
        .activate(jade_monolith, 0)
        .target_object(wall)
        .resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = activation.final_waiting_for()
    else {
        panic!(
            "Jade Monolith stops at its source choice, got {:?}",
            activation.final_waiting_for()
        );
    };
    assert_eq!(*player, P0);
    assert!(options.contains(&dreadmaw), "the Dreadmaw is offered");
    runner
        .act(GameAction::ChooseDamageSource { source: dreadmaw })
        .expect("the Dreadmaw binds the redirection");

    declare(&mut runner, &[(dreadmaw, AttackTarget::Player(P0))]);
    let p0_life = runner.life(P0);
    reach_combat_damage_trigger(&mut runner, &[(wall, dreadmaw)]);
    assert_eq!(
        runner.life(P0),
        p0_life - 6,
        "reach guard: the redirected share and the trample excess both hit P0"
    );
    let legs: Vec<u32> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| {
            record.is_combat
                && record.source_id == dreadmaw
                && record.target == TargetRef::Player(P0)
        })
        .map(|record| record.amount)
        .collect();
    assert_eq!(
        legs,
        [6],
        "reach guard: the converged legs wrote one summed record"
    );
    let summed = runner.state().stack.iter().any(|entry| {
        matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::CombatDamageDealtToPlayer { source_amounts, .. }),
                ..
            } if source_amounts.as_slice() == [(dreadmaw, 6)]
        )
    });
    assert!(
        summed,
        "reach guard: the batched event carries one summed entry for the Dreadmaw"
    );

    steal_with_ray_of_command(&mut runner, ray_of_command, dreadmaw);
    settle(&mut runner);

    assert_eq!(poison(&runner, P1), 1, "the controller at the damage event");
    assert_eq!(poison(&runner, P0), 0, "not the Dreadmaw's new controller");
}

/// A Two-Headed Giant game (P0+P1 against P2+P3) at precombat main with
/// Norn's Decree on P0's battlefield and a vanilla 2/2 Grizzly Bears for each
/// entry of `bear_controllers`. Team B (P2 active) is made the active team so
/// both of its players' creatures can attack in one combat (CR 805.10a).
fn build_two_headed_giant(bear_controllers: &[PlayerId]) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..4 {
        scenario.with_library_top(PlayerId(seat), &["Library card A", "Library card B"]);
    }
    scenario.add_enchantment_from_oracle(P0, "Norn's Decree", NORNS_DECREE_ORACLE);
    let bears = bear_controllers
        .iter()
        .map(|&controller| {
            scenario
                .add_creature(controller, "Grizzly Bears", 2, 2)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };
    (runner, bears)
}

/// Drive one Two-Headed Giant combat in which every Bear attacks P0 unblocked,
/// until the combat damage triggers have resolved in the postcombat main
/// phase. CR 805.5b: a shared team passes priority together. Returns whether
/// the attack was declared and the stack drained in the postcombat main phase.
fn run_two_headed_giant_combat(runner: &mut GameRunner, bears: &[ObjectId]) -> bool {
    runner.advance_to_combat();
    let mut attacked = false;
    for _ in 0..200 {
        if runner.state().phase == Phase::PostCombatMain && runner.state().stack.is_empty() {
            return attacked;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } if !attacked => {
                attacked = true;
                let declaration: Vec<_> = bears
                    .iter()
                    .map(|&bear| (bear, AttackTarget::Player(P0)))
                    .collect();
                runner
                    .declare_attackers(&declaration)
                    .expect("team B declares its Bears attacking P0");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            other => panic!("unexpected prompt during combat: {other:?}"),
        }
    }
    false
}

/// V1: Two-Headed Giant. P2's and P3's Bears both deal combat damage to P0,
/// the Decree's controller, in one combat damage step. "One or more creatures
/// an opponent controls" is one occurrence per opponent (CR 603.2c; Coveted
/// Jewel ruling: it "triggers for each of them"), so P2 and P3 each get one
/// poison counter, shared by their team (CR 810.10 + CR 810.10a), and P0's
/// team gets none.
#[test]
fn norns_decree_two_headed_giant_poisons_each_damaging_opponent() {
    let (mut runner, bears) = build_two_headed_giant(&[P2, P3]);
    let team_life = team_life_total(runner.state(), P0);

    assert!(
        run_two_headed_giant_combat(&mut runner, &bears),
        "reach guard: combat ran to the postcombat main phase"
    );

    assert_eq!(
        team_life_total(runner.state(), P0),
        team_life - 4,
        "reach guard: both Bears dealt combat damage to P0"
    );
    assert_eq!(poison(&runner, P0), 0, "never the damaged player");
    assert_eq!(
        poison(&runner, P1),
        0,
        "never the damaged player's teammate"
    );
    assert_eq!(poison(&runner, P2), 1, "P2's creature dealt damage");
    assert_eq!(poison(&runner, P3), 1, "P3's creature dealt damage");
    assert_eq!(
        team_poison_total(runner.state(), P2),
        2,
        "the opposing team shares both counters"
    );
}

/// V2: one opponent's creatures stay one occurrence. Two of P2's Bears deal
/// combat damage to P0 in one step, so P2 gets exactly one poison counter.
#[test]
fn norns_decree_two_headed_giant_one_opponents_creatures_poison_once() {
    let (mut runner, bears) = build_two_headed_giant(&[P2, P2]);
    let team_life = team_life_total(runner.state(), P0);

    assert!(
        run_two_headed_giant_combat(&mut runner, &bears),
        "reach guard: combat ran to the postcombat main phase"
    );

    assert_eq!(
        team_life_total(runner.state(), P0),
        team_life - 4,
        "reach guard: both Bears dealt combat damage to P0"
    );
    assert_eq!(poison(&runner, P2), 1, "one occurrence for one opponent");
    assert_eq!(poison(&runner, P3), 0, "P3's creatures dealt no damage");
    assert_eq!(poison(&runner, P0), 0);
    assert_eq!(poison(&runner, P1), 0);
}

const NELLY_BORCA_NAME: &str = "Nelly Borca, Impulsive Accuser";

const NELLY_BORCA_ORACLE: &str = "Vigilance\nWhenever Nelly Borca attacks, suspect target \
creature. Then goad all suspected creatures. (A suspected creature has menace and can't block.)\n\
Whenever one or more creatures an opponent controls deal combat damage to one or more of your \
opponents, you and the controller of those creatures each draw a card.";

/// A three-player game (no Norn's Decree) at P0's precombat main with Nelly
/// Borca on P0's battlefield, two Grizzly Bears attacking P2 for P1, and P2's
/// own Grizzly Bears and Jade Monolith. Returns the runner at P1's declared attack plus
/// P1's two attackers, P2's Bears and P2's Jade Monolith.
fn build_nelly_borca_attack() -> (GameRunner, [ObjectId; 2], ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, NELLY_BORCA_NAME, 2, 4)
        .from_oracle_text_with_keywords(&["Vigilance"], NELLY_BORCA_ORACLE);
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let second = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let blocker = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let jade_monolith = scenario
        .add_artifact_from_oracle(P2, "Jade Monolith", JADE_MONOLITH_ORACLE)
        .id();
    let mut runner = scenario.build();
    declare(
        &mut runner,
        &[
            (first, AttackTarget::Player(P2)),
            (second, AttackTarget::Player(P2)),
        ],
    );
    (runner, [first, second], blocker, jade_monolith)
}

/// Pass priority until `player` holds it. Fails on any other prompt.
fn pass_until_priority_holder(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to the next player");
            }
            ref other => panic!("unexpected prompt before {player:?} gets priority: {other:?}"),
        }
    }
    panic!(
        "{player:?} never got priority: {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority until the declare blockers step's prompt, then declare
/// `blocks` (blocker, attacker).
fn declare_blocks(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: blocks.to_vec(),
                    })
                    .expect("declare blocks");
                return;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to the declare blockers step");
            }
            ref other => panic!("unexpected prompt before blocks: {other:?}"),
        }
    }
    panic!("never reached blocks: {:?}", runner.state().waiting_for);
}

/// Pass priority into the combat damage step until its damage triggers are
/// put on the stack, ordering them in the order offered. Fails on any other
/// prompt or if the combat damage step yields no trigger.
fn reach_combat_damage_triggers(runner: &mut GameRunner) {
    for _ in 0..40 {
        if runner.state().phase == Phase::CombatDamage
            && !runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the combat damage triggers");
            }
            WaitingFor::Priority { .. } => {
                assert!(
                    runner.state().phase != Phase::PostCombatMain,
                    "combat ended without a combat damage trigger"
                );
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to combat damage");
            }
            other => panic!("unexpected prompt before combat damage: {other:?}"),
        }
    }
    panic!(
        "the combat damage triggers never reached the stack: {:?}",
        runner.state().waiting_for
    );
}

/// The source amounts of each Nelly Borca trigger on the stack, one entry per
/// trigger, each sorted by source.
fn nelly_borca_occurrences(runner: &GameRunner) -> Vec<Vec<(ObjectId, u32)>> {
    let mut occurrences: Vec<Vec<(ObjectId, u32)>> = runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_name,
                trigger_event,
                ..
            } if source_name == NELLY_BORCA_NAME => {
                let Some(GameEvent::CombatDamageDealtToPlayer {
                    player_id,
                    source_amounts,
                    ..
                }) = trigger_event
                else {
                    panic!("Nelly Borca's trigger event is combat damage to a player: {trigger_event:?}");
                };
                assert_eq!(*player_id, P2, "the damaged opponent is P2");
                let mut sources = source_amounts.clone();
                sources.sort();
                Some(sources)
            }
            _ => None,
        })
        .collect();
    occurrences.sort();
    occurrences
}

/// F1: Nelly Borca's printed trigger, "Whenever one or more creatures an
/// opponent controls deal combat damage to one or more of your opponents, you
/// and the controller of those creatures each draw a card." In a three-player
/// game P0 controls Nelly; P1 attacks P2 with two Grizzly Bears and P2 blocks
/// one with its own Bears. P2's Jade Monolith redirects its blocker's combat
/// damage from the blocked attacker to P2 (CR 614.9: the same damage, another
/// recipient). Combat damage is dealt simultaneously (CR 510.2), so P2 is dealt
/// combat damage in one event by creatures of two opponents of P0: P1's
/// unblocked Bears and P2's own blocker. That event holds one occurrence per
/// controller (CR 603.2c), so Nelly triggers twice, once naming each
/// controller's sources.
///
/// The assertions stop at trigger creation: the split decides how many times
/// the ability triggers. The draw itself is not asserted, because the parser
/// does not yet read "you and the controller of those creatures each draw a
/// card" (it is `Unimplemented`, so Nelly Borca is not a supported card).
#[test]
fn nelly_borca_combat_damage_from_two_opponents_creatures_triggers_once_per_controller() {
    let (mut runner, [unblocked, blocked], blocker, jade_monolith) = build_nelly_borca_attack();
    declare_blocks(&mut runner, &[(blocker, blocked)]);

    // P2 sets up the redirection on the blocked attacker, choosing its own
    // blocker as the source.
    pass_until_priority_holder(&mut runner, P2);
    let _ = runner.state_mut().add_mana_to_pool(
        P2,
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
    );
    let activation = runner
        .activate(jade_monolith, 0)
        .target_object(blocked)
        .resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = activation.final_waiting_for()
    else {
        panic!(
            "Jade Monolith stops at its source choice, got {:?}",
            activation.final_waiting_for()
        );
    };
    assert_eq!(*player, P2);
    assert!(options.contains(&blocker), "P2's blocker is offered");
    runner
        .act(GameAction::ChooseDamageSource { source: blocker })
        .expect("P2's blocker binds the redirection");

    let p2_life = runner.life(P2);
    reach_combat_damage_triggers(&mut runner);
    assert_eq!(
        runner.life(P2),
        p2_life - 4,
        "reach guard: the unblocked Bears and the redirected blocker both hit P2"
    );
    let redirected = runner.state().damage_dealt_this_turn.iter().any(|record| {
        record.is_combat && record.source_id == blocker && record.target == TargetRef::Player(P2)
    });
    assert!(
        redirected,
        "reach guard: P2's blocker dealt its combat damage to P2"
    );

    let mut expected = vec![vec![(unblocked, 2)], vec![(blocker, 2)]];
    expected.sort();
    assert_eq!(
        nelly_borca_occurrences(&runner),
        expected,
        "one Nelly Borca trigger per damaging controller"
    );
}

/// F1 (paired): several hits by one controller are one occurrence. Both of
/// P1's Grizzly Bears deal combat damage to P2 unblocked, so Nelly Borca
/// triggers once, holding both sources.
#[test]
fn nelly_borca_combat_damage_from_one_opponents_creatures_triggers_once() {
    let (mut runner, [first, second], _blocker, _jade_monolith) = build_nelly_borca_attack();
    declare_blocks(&mut runner, &[]);

    let p2_life = runner.life(P2);
    reach_combat_damage_triggers(&mut runner);
    assert_eq!(
        runner.life(P2),
        p2_life - 4,
        "reach guard: both of P1's Bears hit P2"
    );

    let mut both = vec![(first, 2), (second, 2)];
    both.sort();
    assert_eq!(
        nelly_borca_occurrences(&runner),
        vec![both],
        "one Nelly Borca trigger for one damaging controller"
    );
}
