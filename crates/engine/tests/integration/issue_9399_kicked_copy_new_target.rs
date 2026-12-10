//! Issue #9399: a copy of a kicked Burst Lightning can be given a new target,
//! and the copy is still kicked, so it deals 4 damage to the new target.
//!
//! Burst Lightning: "Kicker {4} (You may pay an additional {4} as you cast
//! this spell.) Burst Lightning deals 2 damage to any target. If this spell
//! was kicked, it deals 4 damage instead." Twincast: "Copy target instant or
//! sorcery spell. You may choose new targets for the copy."
//!
//! CR 707.10: a copy copies all decisions made for the original, including
//! additional costs (CR 702.33d: paying kicker makes the spell "kicked").
//! CR 707.10c: when the player changes the copy's targets, the new targets
//! must be legal.

use engine::game::ability_utils::flatten_targets_in_chain;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;

const BURST_LIGHTNING: &str = "Kicker {4} (You may pay an additional {4} as you cast this spell.)\nBurst Lightning deals 2 damage to any target. If this spell was kicked, it deals 4 damage instead.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

/// Passes priority (ordering triggers as listed) until `done` holds.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..60 {
        if done(runner.state()) {
            return;
        }
        let action = if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for
        {
            GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            }
        } else {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt {:?}",
                runner.state().waiting_for
            );
            GameAction::PassPriority
        };
        runner.act(action).expect("pass");
    }
    panic!("the awaited state was not reached");
}

#[test]
fn twincast_on_kicked_burst_lightning_retargets_and_deals_four() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let burst = scenario
        .add_spell_to_hand_from_oracle(P0, "Burst Lightning", true, BURST_LIGHTNING)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    // Lands to pay the kicker {4}.
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);

    runner
        .cast(burst)
        .target_player(P1)
        .accept_optional()
        .commit();
    let kicked = runner
        .state()
        .stack
        .iter()
        .find(|e| e.id == burst)
        .and_then(|e| e.ability())
        .map(|a| a.context.additional_cost_paid);
    assert_eq!(
        kicked,
        Some(true),
        "reach guard: Burst Lightning was kicked"
    );

    runner.cast(twincast).target_objects(&[burst]).commit();
    pass_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::CopyRetarget { .. })
    });

    let (copy, slots) = match &runner.state().waiting_for {
        WaitingFor::CopyRetarget {
            player,
            copy_id,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0, "the copy's controller chooses");
            (*copy_id, target_slots.clone())
        }
        other => panic!("expected the copy's retarget prompt, got {other:?}"),
    };
    assert_eq!(slots.len(), 1, "Burst Lightning has one target");
    assert_eq!(slots[0].current, Some(TargetRef::Player(P1)));
    // CR 707.10c: any legal target may be chosen for the copy.
    assert!(
        slots[0].legal_alternatives.contains(&TargetRef::Player(P0)),
        "CR 707.10c: P0 is a legal new target, got {:?}",
        slots[0].legal_alternatives
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("CR 707.10c: choose P0 as the copy's new target");
    let copy_targets = runner
        .state()
        .stack
        .iter()
        .find(|e| e.id == copy)
        .and_then(|e| e.ability())
        .map(flatten_targets_in_chain);
    assert_eq!(
        copy_targets.as_ref().and_then(|t| t.first()),
        Some(&TargetRef::Player(P0)),
        "the copy targets P0"
    );

    pass_until(&mut runner, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    // CR 707.10 + CR 702.33d: the copy is kicked, so it deals 4 to P0; the
    // original (kicked) deals 4 to P1.
    assert_eq!(
        runner.life(P0),
        p0_life - 4,
        "the kicked copy deals 4 to P0"
    );
    assert_eq!(
        runner.life(P1),
        p1_life - 4,
        "the kicked original deals 4 to P1"
    );
}
