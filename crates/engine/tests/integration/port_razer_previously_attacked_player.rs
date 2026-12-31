//! Port Razer and Bloodthirster: the printed text and rulings, played through
//! the combats their own triggers add (issue #7144).
//!
//! Port Razer, {3}{R}{R}, 4/4:
//!   "Whenever this creature deals combat damage to a player, untap each
//!    creature you control. After this phase, there is an additional combat
//!    phase.
//!    This creature can't attack a player it has already attacked this turn."
//!
//! Rulings:
//!   "Port Razer doesn't have to attack in any additional combat it creates (or
//!    any other time for that matter)."
//!   "Port Razer's last ability doesn't stop it from attacking a planeswalker or
//!    battle during any combat."
//!
//! Bloodthirster, {5}{R}, 6/6, has the same restriction, but untaps only itself.
//!
//! CR 500.8: the added combat phase follows the current one.
//! CR 508.1c: a declaration that disobeys a restriction is illegal.
//! CR 506.3 + CR 508.6: players, planeswalkers and battles are separate things to
//! attack; a player has been attacked only by a creature declared as attacking
//! that player.
//!
//! These tests are the runtime witness for the two cards having no row in
//! `crates/phase-ast/data/confirmed-misparses.toml`. The cards are parsed from
//! their Oracle text here, so a parser regression fails them too.

use engine::game::combat::{AttackTarget, CombatRequirement};
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

use crate::support::make_into_siege;

const P2: PlayerId = PlayerId(2);

const PORT_RAZER: &str = "Whenever this creature deals combat damage to a player, untap each creature you control. After this phase, there is an additional combat phase.\nThis creature can't attack a player it has already attacked this turn.";

const BLOODTHIRSTER: &str = "Flying, trample\nWhenever this creature deals combat damage to a player, untap it. After this phase, there is an additional combat phase.\nThis creature can't attack a player it has already attacked this turn.";

const SOULS_FIRE: &str =
    "Target creature you control deals damage equal to its power to any target.";

const BRAVE_THE_SANDS: &str = "Creatures you control have vigilance.\nEach creature you control can block an additional creature each combat.";

const TRUE_CONVICTION: &str = "Creatures you control have double strike and lifelink.";

/// Three players at 20 life, P0 active in the precombat main phase of turn 2.
fn three_player_scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_port_razer(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Port Razer", 4, 4, PORT_RAZER)
        .id()
}

fn add_bloodthirster(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Bloodthirster", 6, 6)
        .from_oracle_text_with_keywords(&["Flying", "Trample"], BLOODTHIRSTER)
        .id()
}

/// A loyalty-20 planeswalker P1 controls, with no abilities.
fn add_p1_walker(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P1, "Placeholder Walker", "Jace", 20, "")
        .id()
}

fn tap_by_hand(runner: &mut GameRunner, ids: &[ObjectId]) {
    for id in ids {
        runner.state_mut().objects.get_mut(id).unwrap().tapped = true;
    }
}

fn is_tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

/// Passes priority until `done` holds, declaring no blockers and no attacks for
/// the other players. Panics at a declaration prompt for P0 that `done` does not
/// accept. The engine opens no such prompt when P0 has no creature able to
/// attack, so callers also check `begin_combats`.
fn drive_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..300 {
        if done(runner) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { player, .. } if *player != P0 => {
                GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                }
            }
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt before the stop condition: {other:?}"),
        };
        runner.act(action).expect("the turn advances");
    }
    panic!(
        "the stop condition was never reached; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// Drives to P0's next declaration prompt.
fn drive_to_declaration(runner: &mut GameRunner) {
    drive_until(runner, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        )
    });
}

/// Drives to the postcombat main phase, panicking if P0 is asked to declare
/// attackers first.
fn drive_to_postcombat_main(runner: &mut GameRunner) {
    drive_until(runner, |r| r.state().phase == Phase::PostCombatMain);
}

/// How many combat phases have begun this turn.
fn begin_combats(runner: &GameRunner) -> u32 {
    runner
        .state()
        .steps_started_this_turn
        .count(Phase::BeginCombat)
}

/// Whether P0's declaration prompt lists `id` as an attacker, and the targets it
/// offers that creature, sorted.
fn offer(runner: &GameRunner, id: ObjectId) -> (bool, Vec<AttackTarget>) {
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player: P0,
            valid_attacker_ids,
            valid_attack_targets_by_attacker: Some(by_attacker),
            ..
        } => {
            let mut targets = by_attacker.get(&id).cloned().unwrap_or_default();
            targets.sort();
            (valid_attacker_ids.contains(&id), targets)
        }
        other => panic!("expected P0's declaration prompt, got {other:?}"),
    }
}

/// Declares the attack and requires the engine to accept it.
fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner
        .declare_attackers(attacks)
        .unwrap_or_else(|err| panic!("{attacks:?} is a legal declaration: {err:?}"));
}

/// CR 508.1c: declaring `attacker` at `player` is refused by the check of that
/// attacker against that target, not by a check of the attacker alone.
fn assert_refused(runner: &mut GameRunner, attacker: ObjectId, player: PlayerId) {
    let target = AttackTarget::Player(player);
    match runner.declare_attackers(&[(attacker, target)]) {
        Err(EngineError::InvalidAction(message)) => assert_eq!(
            message,
            format!("{attacker:?} can't attack {target:?} (CR 508.1c/d attack restriction)")
        ),
        other => panic!("{attacker:?} attacking {target:?} must be refused, got {other:?}"),
    }
}

/// The trigger, the scope of its untap, the added combat, and the restriction on
/// both the offered and the submitted declaration.
#[test]
fn added_combat_offers_only_players_not_yet_attacked() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let ally = scenario.add_vanilla(P0, 2, 2);
    let bystander = scenario.add_vanilla(P0, 1, 1);
    let land = scenario.add_basic_land(P0, ManaColor::Red);
    let opposing = scenario.add_vanilla(P1, 1, 1);
    let borrowed = scenario.add_vanilla(P1, 1, 1);
    let mut runner = scenario.build();
    let object = runner.state_mut().objects.get_mut(&borrowed).unwrap();
    object.base_controller = Some(P0);
    object.controller = P0;
    tap_by_hand(&mut runner, &[bystander, land, opposing, borrowed]);

    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 1);
    assert_eq!(
        offer(&runner, razer),
        (
            true,
            vec![AttackTarget::Player(P1), AttackTarget::Player(P2)]
        ),
        "nobody has been attacked yet"
    );
    declare(
        &mut runner,
        &[
            (razer, AttackTarget::Player(P1)),
            (ally, AttackTarget::Player(P1)),
        ],
    );
    assert!(is_tapped(&runner, razer) && is_tapped(&runner, ally));

    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P1), 20 - 4 - 2, "both attackers connected");
    assert_eq!(begin_combats(&runner), 2, "Razer's trigger added a combat");
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::PostCombatMain),
        0,
        "CR 500.8: the added combat follows the current one"
    );
    assert!(
        runner.state().extra_phases.is_empty(),
        "\"this creature\": the ally's combat damage added no combat"
    );
    let object = &runner.state().objects[&borrowed];
    assert_eq!((object.owner, object.controller), (P1, P0));
    for id in [razer, ally, bystander, borrowed] {
        assert!(!is_tapped(&runner, id), "each creature P0 controls untaps");
    }
    assert!(is_tapped(&runner, land), "\"each creature\": not a land");
    assert!(
        is_tapped(&runner, opposing),
        "\"you control\": not P1's creature"
    );

    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)]),
        "Razer already attacked P1"
    );
    assert_eq!(
        offer(&runner, ally),
        (
            true,
            vec![AttackTarget::Player(P1), AttackTarget::Player(P2)]
        ),
        "\"this creature\": the ally may attack P1 again"
    );
    assert_refused(&mut runner, razer, P1);
    declare(&mut runner, &[(razer, AttackTarget::Player(P2))]);

    // Reach guard for the zero count above: the step is counted once it begins.
    // Razer's hit on P2 adds a third combat, which P0 leaves empty.
    drive_to_declaration(&mut runner);
    declare(&mut runner, &[]);
    drive_to_postcombat_main(&mut runner);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::PostCombatMain),
        1
    );
}

/// CR 120.2a + CR 120.2b: damage Razer deals because of a spell is not combat
/// damage, so it neither untaps nor adds a combat; and it is not an attack, so P1
/// can still be attacked.
#[test]
fn noncombat_damage_neither_triggers_nor_counts_as_an_attack() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let bystander = scenario.add_vanilla(P0, 1, 1);
    let souls_fire = scenario
        .add_spell_to_hand_from_oracle(P0, "Soul's Fire", true, SOULS_FIRE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    tap_by_hand(&mut runner, &[bystander]);

    runner
        .cast(souls_fire)
        .target_object(razer)
        .target_player(P1)
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 16, "reach guard: Razer dealt 4 to P1");
    let dealt: Vec<_> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .map(|record| (record.source_id, record.amount, record.is_combat))
        .collect();
    assert_eq!(
        dealt,
        vec![(razer, 4, false)],
        "reach guard: Razer is the source"
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(is_tapped(&runner, bystander), "no untap");
    assert!(runner.state().extra_phases.is_empty(), "no added combat");

    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 1);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);

    // Positive control on the same board: combat damage does trigger.
    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P1), 12);
    assert_eq!(begin_combats(&runner), 2);
    assert!(!is_tapped(&runner, bystander));
}

/// A board on which Razer has attacked P1 in the first combat, stopped at the
/// declaration of the added one. P1 controls a planeswalker and protects a Siege.
fn added_combat_with_walker_and_siege() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let walker = add_p1_walker(&mut scenario);
    let siege = scenario.add_creature(P0, "Placeholder Siege", 0, 0).id();
    let mut runner = scenario.build();
    make_into_siege(&mut runner, siege, P1, 10);
    assert_eq!(runner.state().objects[&siege].controller, P0);

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!(
        offer(&runner, razer),
        (
            true,
            vec![
                AttackTarget::Player(P2),
                AttackTarget::Planeswalker(walker),
                AttackTarget::Battle(siege),
            ]
        ),
        "only the player P1 is off limits, not P1's planeswalker or battle"
    );
    (runner, razer, walker, siege)
}

/// Ruling: the last ability doesn't stop it from attacking a planeswalker. The
/// damage is dealt to a planeswalker, not "to a player", so no combat is added.
#[test]
fn planeswalker_stays_attackable_after_attacking_its_controller() {
    let (mut runner, razer, walker, _) = added_combat_with_walker_and_siege();
    declare(&mut runner, &[(razer, AttackTarget::Planeswalker(walker))]);

    drive_to_postcombat_main(&mut runner);
    assert_eq!(
        runner.state().objects[&walker].loyalty(Reader::Outside),
        Some(16),
        "Razer dealt 4 combat damage to the planeswalker"
    );
    assert_eq!(begin_combats(&runner), 2);
    assert!(runner.state().extra_phases.is_empty());
}

/// Ruling: the last ability doesn't stop it from attacking a battle.
#[test]
fn battle_stays_attackable_after_attacking_its_protector() {
    let (mut runner, razer, _, siege) = added_combat_with_walker_and_siege();
    declare(&mut runner, &[(razer, AttackTarget::Battle(siege))]);

    drive_to_postcombat_main(&mut runner);
    assert_eq!(
        runner.state().objects[&siege].defense(Reader::Outside),
        Some(6),
        "Razer dealt 4 combat damage to the battle"
    );
    assert_eq!(begin_combats(&runner), 2);
    assert!(runner.state().extra_phases.is_empty());
}

/// The permanent Razer attacks before it attacks P1.
#[derive(Clone, Copy)]
enum FirstTarget {
    Walker,
    Siege,
}

/// CR 508.6: attacking P1's planeswalker, or the battle P1 protects, is not
/// attacking P1, so Razer may still attack P1 in the added combat. Bloodthirster
/// adds that combat, and Brave the Sands keeps Razer untapped for it (CR 702.20b).
fn assert_player_attackable_after_attacking(first: FirstTarget) {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let bloodthirster = add_bloodthirster(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Brave the Sands", BRAVE_THE_SANDS);
    let walker = add_p1_walker(&mut scenario);
    let siege = scenario.add_creature(P0, "Placeholder Siege", 0, 0).id();
    let mut runner = scenario.build();
    make_into_siege(&mut runner, siege, P1, 10);
    assert_eq!(runner.state().objects[&siege].controller, P0);
    let first = match first {
        FirstTarget::Walker => AttackTarget::Planeswalker(walker),
        FirstTarget::Siege => AttackTarget::Battle(siege),
    };

    drive_to_declaration(&mut runner);
    declare(
        &mut runner,
        &[(razer, first), (bloodthirster, AttackTarget::Player(P2))],
    );

    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!(runner.life(P1), 20, "P1 was not dealt damage");
    assert_eq!(runner.life(P2), 14, "Bloodthirster connected with P2");
    assert_eq!(
        offer(&runner, bloodthirster),
        (
            true,
            vec![
                AttackTarget::Player(P1),
                AttackTarget::Planeswalker(walker),
                AttackTarget::Battle(siege),
            ]
        ),
        "reach guard: the restriction is live, Bloodthirster attacked P2"
    );
    assert_eq!(
        offer(&runner, razer),
        (
            true,
            vec![
                AttackTarget::Player(P1),
                AttackTarget::Player(P2),
                AttackTarget::Planeswalker(walker),
                AttackTarget::Battle(siege),
            ]
        ),
        "Razer has attacked no player yet"
    );
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P1), 16);
}

#[test]
fn attacking_a_planeswalker_first_leaves_its_controller_attackable() {
    assert_player_attackable_after_attacking(FirstTarget::Walker);
}

/// CR 310.9d: the battle's defending player is its protector, P1.
#[test]
fn attacking_a_battle_first_leaves_its_protector_attackable() {
    assert_player_attackable_after_attacking(FirstTarget::Siege);
}

/// Each added combat rules out one more player. Once nobody is left, Razer is
/// shown as unable to attack and P0 may still finish the combat without it.
#[test]
fn each_added_combat_excludes_one_more_player() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let ally = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 2);
    declare(&mut runner, &[(razer, AttackTarget::Player(P2))]);
    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 3, "the second hit triggered again");

    assert!(!is_tapped(&runner, razer), "being tapped is not the reason");
    assert_eq!(offer(&runner, razer), (true, vec![]));
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            attacker_constraints,
            ..
        } => assert!(
            matches!(
                attacker_constraints.get(&razer),
                Some(CombatRequirement::CantAttack { .. })
            ),
            "expected CantAttack, got {:?}",
            attacker_constraints.get(&razer)
        ),
        other => panic!("expected a declaration prompt, got {other:?}"),
    }
    assert_eq!(
        offer(&runner, ally),
        (
            true,
            vec![AttackTarget::Player(P1), AttackTarget::Player(P2)]
        ),
        "reach guard: both players can be attacked in this combat"
    );
    assert_refused(&mut runner, razer, P1);
    assert_refused(&mut runner, razer, P2);

    declare(&mut runner, &[]);
    drive_to_postcombat_main(&mut runner);
    assert_eq!(begin_combats(&runner), 3);
    assert_eq!((runner.life(P1), runner.life(P2)), (16, 16));
}

/// Ruling: Razer doesn't have to attack in the combat it creates, even when it
/// has a player left to attack.
#[test]
fn razer_need_not_attack_in_the_added_combat() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let mut runner = scenario.build();

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)]),
        "Razer could attack P2"
    );

    declare(&mut runner, &[]);
    drive_to_postcombat_main(&mut runner);
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!((runner.life(P1), runner.life(P2)), (16, 20));
}

/// Ruling: "(or any other time for that matter)". Razer may decline the first
/// combat of the turn too.
#[test]
fn razer_need_not_attack_in_the_first_combat() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    let mut runner = scenario.build();

    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 1);
    assert_eq!(
        offer(&runner, razer),
        (
            true,
            vec![AttackTarget::Player(P1), AttackTarget::Player(P2)]
        ),
        "Razer could attack either player"
    );

    declare(&mut runner, &[]);
    drive_to_postcombat_main(&mut runner);
    assert_eq!(begin_combats(&runner), 1);
    assert_eq!((runner.life(P1), runner.life(P2)), (20, 20));
}

/// CR 510.4: with double strike Razer deals combat damage to P1 twice in one
/// combat, so it adds two combats. P1 stays off limits in both.
#[test]
fn double_strike_adds_two_combats_and_both_keep_the_restriction() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "True Conviction", TRUE_CONVICTION);
    let mut runner = scenario.build();

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);

    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P1), 12, "4 damage in each of two damage steps");
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!(
        runner.state().extra_phases.len(),
        1,
        "two combats were added; one is under way and one is to come"
    );
    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)])
    );
    declare(&mut runner, &[]);

    drive_to_declaration(&mut runner);
    assert_eq!(begin_combats(&runner), 3);
    assert!(runner.state().extra_phases.is_empty());
    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)])
    );
    declare(&mut runner, &[]);

    drive_to_postcombat_main(&mut runner);
    assert_eq!(begin_combats(&runner), 3);
}

/// Bloodthirster: the same added combat and restriction, but only it untaps.
#[test]
fn bloodthirster_added_combat_excludes_the_attacked_player() {
    let mut scenario = three_player_scenario();
    let bloodthirster = add_bloodthirster(&mut scenario);
    let bystander = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    tap_by_hand(&mut runner, &[bystander]);

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(bloodthirster, AttackTarget::Player(P1))]);
    assert!(is_tapped(&runner, bloodthirster));

    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P1), 14);
    assert_eq!(begin_combats(&runner), 2);
    assert!(!is_tapped(&runner, bloodthirster));
    assert!(
        is_tapped(&runner, bystander),
        "\"untap it\": no other creature"
    );
    assert_eq!(
        offer(&runner, bloodthirster),
        (true, vec![AttackTarget::Player(P2)])
    );
    assert_refused(&mut runner, bloodthirster, P1);
    declare(&mut runner, &[(bloodthirster, AttackTarget::Player(P2))]);

    drive_to_declaration(&mut runner);
    assert_eq!(runner.life(P2), 14);
}

/// "This turn": on P0's next turn Razer may attack P1 again.
#[test]
fn restriction_ends_with_the_turn() {
    let mut scenario = three_player_scenario();
    let razer = add_port_razer(&mut scenario);
    for player in [P0, P1, P2] {
        for _ in 0..3 {
            scenario.add_card_to_library_top(player, "Filler Card");
        }
    }
    let mut runner = scenario.build();
    let first_turn = runner.state().turn_number;

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    drive_to_declaration(&mut runner);
    assert_eq!(runner.state().turn_number, first_turn);
    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)]),
        "reach guard: P1 is off limits for the rest of this turn"
    );
    declare(&mut runner, &[]);

    drive_to_declaration(&mut runner);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        runner.state().turn_number,
        first_turn + 3,
        "P1 and P2 each took a turn"
    );
    assert_eq!(
        offer(&runner, razer),
        (
            true,
            vec![AttackTarget::Player(P1), AttackTarget::Player(P2)]
        )
    );
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
}

/// CR 704.5a + CR 800.4a: the hit that triggers Razer kills P1, who leaves the
/// game before the trigger resolves. Razer still untaps and gets its combat
/// against the remaining player.
#[test]
fn killing_the_attacked_player_still_adds_a_combat_against_the_next() {
    let mut scenario = three_player_scenario();
    scenario.with_life(P1, 4);
    let razer = add_port_razer(&mut scenario);
    let ally = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();

    drive_to_declaration(&mut runner);
    declare(&mut runner, &[(razer, AttackTarget::Player(P1))]);
    assert!(is_tapped(&runner, razer));

    // Reaching P0's declaration prompt also shows that the game is not over.
    drive_to_declaration(&mut runner);
    let eliminated: Vec<PlayerId> = runner
        .state()
        .players
        .iter()
        .filter(|player| player.is_eliminated)
        .map(|player| player.id)
        .collect();
    assert_eq!(eliminated, vec![P1]);
    assert!(!is_tapped(&runner, razer));
    assert_eq!(begin_combats(&runner), 2);
    assert_eq!(
        offer(&runner, razer),
        (true, vec![AttackTarget::Player(P2)])
    );
    assert_eq!(
        offer(&runner, ally),
        (true, vec![AttackTarget::Player(P2)]),
        "the ally never attacked P1: P1 is gone because P1 was eliminated"
    );
    declare(&mut runner, &[(razer, AttackTarget::Player(P2))]);
}

/// Neither card has a confirmed-misparse row.
#[test]
fn neither_card_is_listed_as_a_confirmed_misparse() {
    let committed = ConfirmedMisparses::committed();
    assert!(
        !committed.is_empty(),
        "reach guard: committed misparse census must load"
    );
    assert_eq!(committed.class_of("port razer"), None);
    assert_eq!(committed.class_of("bloodthirster"), None);
}
