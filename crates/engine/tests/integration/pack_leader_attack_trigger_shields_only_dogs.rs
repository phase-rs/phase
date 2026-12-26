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
//!
//! Both Dogs are printed cards with blank rules text: Thraben Purebloods
//! (3/5) fights for Pack Leader's controller while Isamaru, Hound of Konda
//! (2/2) blocks for the opponent, so the controller restriction ("Dogs you
//! control") is load-bearing — a shield that protected every Dog would fail
//! the opposing-Dog assertions. (The fixture omits Isamaru's Legendary
//! supertype; a single copy means the legend rule never applies here.)

use super::support::assert_damage_dealt;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PACK_LEADER: &str = "Other Dogs you control get +1/+1.\nWhenever this creature attacks, prevent all combat damage that would be dealt this turn to Dogs you control.";

/// The attack trigger shields only Dogs its controller controls: a blocked
/// friendly Dog takes no combat damage while the opposing Dog blocking it
/// still takes lethal damage, a blocked non-Dog trades as normal, and the
/// unblocked Pack Leader still hits the defending player.
#[test]
fn pack_leader_attack_trigger_prevents_combat_damage_to_dogs_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Pack Leader itself is a 2/2 Dog (real parse of the full Oracle text).
    let leader = scenario
        .add_creature_from_oracle(P0, "Pack Leader", 2, 2, PACK_LEADER)
        .with_subtypes(vec!["Dog"])
        .id();
    // A friendly Dog with blank text: buffed to 4/6 by "Other Dogs you
    // control get +1/+1". Printed Thraben Purebloods is a 3/5 Dog.
    let dog = scenario
        .add_creature(P0, "Thraben Purebloods", 3, 5)
        .with_subtypes(vec!["Dog"])
        .id();
    // A non-Dog attacker for the negative axis.
    let bear = scenario
        .add_creature(P0, "Runeclaw Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    // An opposing 2/2 Dog with blank text (printed Isamaru, Hound of Konda)
    // and a 2/2 Bear: one blocks the Dog, the other the non-Dog.
    let dog_blocker = scenario
        .add_creature(P1, "Isamaru, Hound of Konda", 2, 2)
        .with_subtypes(vec!["Dog"])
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

    // The blocked friendly Dog takes no combat damage (shielded) and survives;
    // its 4 damage (3 base + the +1/+1 anthem) still kills its blocker —
    // prevention covers damage TO Dogs, not damage dealt BY them. The opposing
    // Dog is not shielded: 4 damage is lethal to a 2/2, which also proves the
    // "you control" restriction (a shield for every Dog would save it).
    assert_eq!(
        outcome.damage_marked(dog),
        0,
        "combat damage to a Dog you control is prevented"
    );
    assert_eq!(outcome.zone_of(dog), Zone::Battlefield);
    assert_eq!(
        outcome.zone_of(dog_blocker),
        Zone::Graveyard,
        "the opposing Dog takes lethal damage from the shielded attacker"
    );

    // The blocked non-Dog is NOT shielded: the exact combat hit lands on it
    // (a dead creature reads 0 marked damage, so the event is the proof),
    // and it trades with its blocker. Before the fix the `Any` broadcast
    // prevented everything and no DamageDealt event fired here.
    assert_damage_dealt(events, bear_blocker, TargetRef::Object(bear), 2, true);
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
