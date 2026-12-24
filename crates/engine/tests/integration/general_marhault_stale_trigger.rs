//! General Marhault Elsdragon: "Whenever a creature you control becomes
//! blocked, it gets +3/+3 until end of turn for each creature blocking it."
//!
//! CR 400.7: an object that changes zones is a new object. A block trigger
//! pending while its attacker leaves and returns must not pump the new
//! incarnation: the attacker's incarnation is captured when the trigger fires
//! and carried on the seeded event binding, so the stale trigger counts
//! nothing (and its sibling effect target is gone with it).
//!
//! Revert guard: without the firing pin, the old trigger reads the returned
//! attacker's live incarnation and its new blockers, pumping a second +3/+3
//! (8/8 instead of the legal 5/5).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const GENERAL_ORACLE: &str = "Whenever a creature you control becomes blocked, it gets +3/+3 until end of turn for each creature blocking it.";
const NINJA_ORACLE: &str = "Ninjutsu {1}{U} ({1}{U}, Return an unblocked attacker you control to hand: Put this card onto the battlefield from your hand tapped and attacking.)\nWhenever this creature deals combat damage to a player, you may draw a card.";
const UNSUMMON_ORACLE: &str = "Return target creature to its owner's hand.";
const FLASH_FOLIAGE_ORACLE: &str = "Cast this spell only during combat after blockers are declared.\nCreate a 1/1 green Saproling creature token that's blocking target creature attacking you.\nDraw a card.";

fn power(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .power(Reader::Outside)
        .expect("a creature has power")
}

fn toughness(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .toughness(Reader::Outside)
        .expect("a creature has toughness")
}

fn fund(runner: &mut GameRunner, player: PlayerId, blue: usize, green: usize, colorless: usize) {
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    for _ in 0..blue {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Blue));
    }
    for _ in 0..green {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Green));
    }
    for _ in 0..colorless {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Colorless));
    }
}

/// Pass priority until `done` holds, without resolving anything below the
/// top of the stack. Lets each rehearsal spell resolve while General's
/// original trigger stays pending beneath it.
fn drain_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool, what: &str) {
    for _ in 0..24 {
        if done(runner) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while waiting for {what}: {other:?}"),
        }
    }
    panic!("{what} never happened");
}

fn general_trigger_count(runner: &GameRunner, general: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == general
            )
        })
        .count()
}

/// Pass priority until the stack is empty (steps do not advance here).
fn drain_stack(runner: &mut GameRunner) {
    drain_until(runner, |r| r.state().stack.is_empty(), "an empty stack");
}

#[test]
fn stale_block_trigger_pumps_nothing_after_bounce_and_reblock() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // General holds back; stats never matter.
    let general = scenario
        .add_creature_from_oracle(P0, "General Marhault Elsdragon", 4, 4, GENERAL_ORACLE)
        .id();
    // 2/2 test stats to match the review's arithmetic (5/5 legal, 8/8 stale).
    let ninja = scenario
        .add_creature_from_oracle(P0, "Ninja of the Deep Hours", 2, 2, NINJA_ORACLE)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = scenario.add_creature(P1, "Wall of Wood", 0, 3).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON_ORACLE)
        .id();
    let foliage = scenario
        .add_spell_to_hand_from_oracle(P1, "Flash Foliage", true, FLASH_FOLIAGE_ORACLE)
        .id();
    scenario.add_card_to_library_top(P1, "P1 Filler");
    let mut runner = scenario.build();

    // Declare attackers, block only the Ninja: General's trigger fires.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (ninja, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ])
        .expect("declare Ninja and Bears attacking");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before blockers: {other:?}"),
        }
    }
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, ninja)],
        })
        .expect("the Wall blocks only the Ninja");
    // Fund inside combat (pools empty across phases). P0: ninjutsu {1}{U}.
    // P1: Unsummon {U} + Flash Foliage {2}{G}.
    fund(&mut runner, P0, 1, 0, 1);
    fund(&mut runner, P1, 1, 1, 2);
    assert!(
        !runner.state().stack.is_empty(),
        "reach: General's trigger is pending"
    );

    // P1 bounces the Ninja with the trigger pending.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    runner.cast(unsummon).target_objects(&[ninja]).commit();
    drain_until(
        &mut runner,
        |r| r.state().objects[&unsummon].zone == Zone::Graveyard,
        "Unsummon resolving",
    );
    assert_eq!(
        runner.state().objects[&ninja].zone,
        Zone::Hand,
        "reach: the Ninja left the battlefield"
    );
    assert_eq!(
        general_trigger_count(&runner, general),
        1,
        "reach: General's original trigger is still pending"
    );

    // P0 returns the unblocked Bears to put the Ninja back in attacking.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P0");
    }
    runner
        .act(GameAction::ActivateNinjutsu {
            ninjutsu_object_id: ninja,
            creature_to_return: bears,
        })
        .expect("ninjutsu the Ninja back attacking");
    drain_until(
        &mut runner,
        |r| r.state().objects[&ninja].zone == Zone::Battlefield,
        "the Ninja returning",
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Hand,
        "reach: the Bears returned to hand"
    );
    assert_eq!(
        general_trigger_count(&runner, general),
        1,
        "reach: only the original trigger is pending"
    );

    // P1 blocks the returned Ninja with a fresh Saproling: a NEW General
    // trigger fires for the new block.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    runner.cast(foliage).target_objects(&[ninja]).commit();
    drain_until(
        &mut runner,
        |r| r.state().objects[&foliage].zone == Zone::Graveyard,
        "Flash Foliage resolving",
    );
    assert_eq!(
        general_trigger_count(&runner, general),
        2,
        "reach: the re-block fired a second trigger"
    );
    drain_stack(&mut runner);

    // Exactly one +3/+3 (the new block): 2/2 -> 5/5. The stale trigger pumps
    // nothing.
    assert_eq!(power(&runner, ninja), 5, "one pump from the new block only");
    assert_eq!(
        toughness(&runner, ninja),
        5,
        "one pump from the new block only"
    );
}
