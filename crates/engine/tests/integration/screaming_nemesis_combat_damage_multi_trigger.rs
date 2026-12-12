//! Runtime regression for issue #6014: Screaming Nemesis's "Whenever this
//! creature is dealt damage" trigger silently failed to fire when Nemesis took
//! COMBAT damage from two blockers in the same combat-damage step.
//!
//! Root cause: `resolve_combat_damage`'s regular sub-step processes
//! `DamageReceived` triggers internally via `process_combat_damage_triggers`,
//! which can set `state.waiting_for` to `OrderTriggers` (two simultaneous
//! triggers controlled by the same player, per CR 603.3b) WITHOUT returning
//! `Some(..)` from `resolve_combat_damage` — it still returns `None` because
//! the damage step itself completed. `handle_assign_combat_damage` and
//! `handle_assign_blocker_damage` (engine_combat.rs) — the interactive re-entry
//! points used whenever an attacker or blocker must divide its damage among
//! 2+ recipients — treated `None` as "nothing pending" and unconditionally
//! called `priority::reset_priority` + returned `WaitingFor::Priority`,
//! clobbering the just-set `OrderTriggers` prompt. The two pending triggers
//! were stranded in `state.pending_trigger_order`, never reaching the stack:
//! Nemesis's ability appeared not to trigger at all. The declare-attackers and
//! declare-blockers trigger call sites in the same file already guarded against
//! this (`if matches!(state.waiting_for, WaitingFor::OrderTriggers { .. })`);
//! the two damage-assignment re-entry points were missing the same guard.
//!
//! CR 510.1c requires Nemesis's controller to divide its damage among its
//! blockers. Under CR 510.2 all assigned damage is dealt simultaneously.
//! Under CR 603.2c that damage is one occurrence for Nemesis's trigger, as
//! confirmed by its 2024-09-20 Scryfall ruling on simultaneous damage from
//! multiple sources: https://scryfall.com/card/dsk/157/screaming-nemesis.
//! The second trigger comes from Body of Knowledge taking combat damage in
//! the same event, so their controller must still order them (CR 603.3b).

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::player_has_cant_gain_life;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const NEMESIS_TEXT: &str = "Haste\n\
     Whenever this creature is dealt damage, it deals that much damage to any \
     other target. If a player is dealt damage this way, they can't gain life \
     for the rest of the game.";

const BODY_OF_KNOWLEDGE_TEXT: &str =
    "Body of Knowledge's power and toughness are each equal to the number of cards in your hand.\n\
     You have no maximum hand size.\n\
     Whenever this creature is dealt damage, draw that many cards.";

fn damage_trigger_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_hand(P0, "Forest");
    scenario.add_card_to_hand(P0, "Island");
    scenario.add_card_to_library_top(P0, "Mountain");

    scenario
}

fn add_body_of_knowledge(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Body of Knowledge", 0, 0, BODY_OF_KNOWLEDGE_TEXT)
        .id()
}

fn declare_combat(
    runner: &mut GameRunner,
    nemesis: ObjectId,
    body: ObjectId,
    assignments: Vec<(ObjectId, ObjectId)>,
    bands: Vec<Vec<ObjectId>>,
) {
    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (nemesis, AttackTarget::Player(P1)),
                (body, AttackTarget::Player(P1)),
            ],
            bands,
        })
        .expect("declare both attackers");
    runner.pass_both_players();
    runner
        .act(GameAction::DeclareBlockers { assignments })
        .expect("block both attackers");
    runner.pass_both_players();
}

#[test]
fn nemesis_fires_once_for_combined_damage_and_survives_the_ordering_prompt() {
    let mut scenario = damage_trigger_scenario();
    let nemesis = scenario
        .add_creature_from_oracle(P0, "Screaming Nemesis", 3, 3, NEMESIS_TEXT)
        .id();
    let body = add_body_of_knowledge(&mut scenario);
    let blocker_a = scenario.add_creature(P1, "Charging Bear", 2, 5).id();
    let blocker_b = scenario.add_creature(P1, "Grizzly Bears", 1, 5).id();
    let body_blocker = scenario.add_creature(P1, "Hill Giant", 1, 5).id();

    let mut runner = scenario.build();
    declare_combat(
        &mut runner,
        nemesis,
        body,
        vec![
            (blocker_a, nemesis),
            (blocker_b, nemesis),
            (body_blocker, body),
        ],
        vec![],
    );

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage { attacker_id, .. } if attacker_id == nemesis
        ),
        "expected Nemesis's interactive damage assignment, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: vec![(blocker_a, 2), (blocker_b, 1)],
            trample_damage: 0,
            controller_damage: 0,
        })
        .expect("assign Nemesis's combat damage");

    assert_damage_triggers_resolve(&mut runner, nemesis, body, 3);
}

#[test]
fn damage_triggers_survive_blocker_damage_assignment() {
    let mut scenario = damage_trigger_scenario();
    let nemesis = scenario
        .add_creature_from_oracle(P0, "Screaming Nemesis", 3, 3, NEMESIS_TEXT)
        .id();
    let body = add_body_of_knowledge(&mut scenario);
    let blocker = scenario.add_creature(P1, "Hill Giant", 3, 5).id();

    let helm = scenario.add_real_card(
        P0,
        "Helm of Chatzuk",
        Zone::Battlefield,
        shared_card_db().expect("printed card fixture"),
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );

    let mut runner = scenario.build();
    runner.activate(helm, 0).target_object(nemesis).resolve();
    assert!(runner.state().objects[&helm].tapped);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    // CR 702.22c, 702.22h, 702.22k: the blocker covers both band members and
    // the active player divides its damage.
    declare_combat(
        &mut runner,
        nemesis,
        body,
        vec![(blocker, nemesis)],
        vec![vec![nemesis, body]],
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssignBlockerDamage { player: P0, blocker_id, .. } if blocker_id == blocker
        ),
        "expected interactive blocker damage assignment, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::AssignBlockerDamage {
            assignments: vec![(nemesis, 2), (body, 1)],
        })
        .expect("divide the blocker's damage among the band");

    assert_damage_triggers_resolve(&mut runner, nemesis, body, 2);
}

fn assert_damage_triggers_resolve(
    runner: &mut GameRunner,
    nemesis: ObjectId,
    body: ObjectId,
    nemesis_damage: i32,
) {
    let p1_life_before = runner.life(P1);
    let p0_hand_before = runner.state().players[0].hand.len();
    let WaitingFor::OrderTriggers { triggers, player } = &runner.state().waiting_for else {
        panic!(
            "expected both damage triggers to survive combat-damage re-entry, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(triggers.len(), 2);
    let nemesis_index = triggers
        .iter()
        .position(|trigger| trigger.source_id == nemesis)
        .expect("Nemesis must trigger for the combined damage");
    let body_index = 1 - nemesis_index;
    assert_eq!(triggers[body_index].source_id, body);

    runner
        .act(GameAction::OrderTriggers {
            order: vec![nemesis_index, body_index],
        })
        .expect("put Body of Knowledge's trigger above Nemesis's");
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected Nemesis's target selection, got {:?}",
            runner.state().waiting_for
        );
    };
    let target = TargetRef::Player(P1);
    assert!(target_slots[0].legal_targets.contains(&target));
    assert!(!target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(nemesis)));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .expect("target the defending player with Nemesis's trigger");

    assert_eq!(runner.state().stack.len(), 2);
    runner.pass_both_players();
    assert_eq!(runner.state().players[0].hand.len(), p0_hand_before + 1);
    assert_eq!(runner.life(P1), p1_life_before);
    assert_eq!(runner.state().stack.len(), 1);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), p1_life_before - nemesis_damage);
    assert!(player_has_cant_gain_life(runner.state(), P1));
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
