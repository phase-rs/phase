//! Pack Leader — "Whenever this creature attacks, prevent all combat damage
//! that would be dealt this turn to Dogs you control."
//!
//! Regression coverage for issue #2437: the "this turn" duration window sits
//! between "dealt" and "to", and the parser's descriptor-recipient branch used
//! to strip on the bare "dealt to " marker, miss the window, and drop the Dogs
//! filter — the shield fell through to the `Any` broadcast and prevented ALL
//! combat damage. The shield must cover only Dogs its controller controls.
//!
//! Drives the full pipeline: declare Pack Leader as an attacker, resolve the
//! attack trigger, run the combat-damage step, and assert per-recipient
//! outcomes — a runtime test, not an AST-shape test.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PACK_LEADER: &str = "Other Dogs you control get +1/+1.\nWhenever this creature attacks, prevent all combat damage that would be dealt this turn to Dogs you control.";

fn damage_to(events: &[GameEvent], target: ObjectId) -> u32 {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                target: TargetRef::Object(id),
                amount,
                is_combat: true,
                ..
            } if *id == target => Some(*amount),
            _ => None,
        })
        .sum()
}

/// The attack trigger shields Dogs you control and nothing else: a blocked
/// Dog takes no combat damage, while a blocked non-Dog trades as normal and
/// the unblocked Pack Leader still hits the defending player.
#[test]
fn pack_leader_attack_trigger_prevents_combat_damage_to_dogs_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Pack Leader itself is a 2/2 Dog (real parse of the full Oracle text).
    let leader = scenario
        .add_creature_from_oracle(P0, "Pack Leader", 2, 2, PACK_LEADER)
        .with_subtypes(vec!["Dog"])
        .id();
    // Another Dog: buffed to 3/3 by "Other Dogs you control get +1/+1".
    let dog = scenario
        .add_creature(P0, "Watchdog", 2, 2)
        .with_subtypes(vec!["Dog"])
        .id();
    // A non-Dog attacker for the negative axis.
    let bear = scenario
        .add_creature(P0, "Runeclaw Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    // Two 2/2 blockers: one for the Dog, one for the non-Dog.
    let dog_blocker = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let bear_blocker = scenario
        .add_creature(P1, "Ashcoat Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (leader, AttackTarget::Player(P1)),
            (dog, AttackTarget::Player(P1)),
            (bear, AttackTarget::Player(P1)),
        ])
        .expect("attack with Pack Leader, the Dog, and the non-Dog");

    // Resolve the "whenever this creature attacks" trigger: the shield is live
    // before blockers are declared.
    runner.advance_until_stack_empty();
    for _ in 0..10 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }

    runner
        .declare_blockers(&[(dog_blocker, dog), (bear_blocker, bear)])
        .expect("block the Dog and the non-Dog; Pack Leader is unblocked");
    let outcome = runner.combat_damage();
    let events = outcome.events();

    // The blocked Dog takes no combat damage (shielded) and survives; its 3
    // damage (2 base + the +1/+1 anthem) still kills its blocker — prevention
    // covers damage TO Dogs, not damage dealt BY them.
    assert_eq!(
        damage_to(events, dog),
        0,
        "combat damage to a Dog you control is prevented"
    );
    assert_eq!(outcome.zone_of(dog), Zone::Battlefield);
    assert_eq!(
        outcome.zone_of(dog_blocker),
        Zone::Graveyard,
        "the Dog still deals its (anthem-buffed) damage to its blocker"
    );

    // The blocked non-Dog is NOT shielded: it trades with its blocker. Before
    // the fix the `Any` broadcast saved both.
    assert_eq!(
        damage_to(events, bear),
        2,
        "combat damage to a non-Dog is not prevented"
    );
    assert_eq!(
        outcome.zone_of(bear),
        Zone::Graveyard,
        "the unshielded non-Dog dies to its blocker's damage"
    );
    assert_eq!(
        outcome.zone_of(bear_blocker),
        Zone::Graveyard,
        "the non-Dog still deals damage back"
    );

    // The unblocked Pack Leader hits the defending player: the shield covers
    // Dogs, not players.
    assert_eq!(
        outcome.life_delta(P1),
        -2,
        "the unblocked Pack Leader still deals combat damage to the player"
    );
    assert_eq!(outcome.zone_of(leader), Zone::Battlefield);
}
