//! Issue #9379: Twincast copying Arc Trail must offer a new-target slot for
//! every target of the copy, including the "any other target" that sits on
//! Arc Trail's second instruction, and the copy must deal its damage to the
//! new second target.
//!
//! Arc Trail: "Arc Trail deals 2 damage to any target and 1 damage to any
//! other target." Twincast: "Copy target instant or sorcery spell. You may
//! choose new targets for the copy."
//!
//! CR 707.10: the copy copies all decisions made for the original, including
//! its targets. CR 707.10c / CR 115.7d: the player may leave any number of the
//! copy's targets unchanged and change the rest to legal new targets.

use engine::game::ability_utils::flatten_targets_in_chain;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const ARC_TRAIL: &str = "Arc Trail deals 2 damage to any target and 1 damage to any other target.";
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

fn damage(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id].damage_marked
}

#[test]
fn twincast_on_arc_trail_offers_and_applies_a_new_second_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall_a = scenario.add_creature(P1, "Wall A", 0, 6).id();
    let wall_b = scenario.add_creature(P1, "Wall B", 0, 6).id();
    let arc_trail = scenario
        .add_spell_to_hand_from_oracle(P0, "Arc Trail", false, ARC_TRAIL)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    // 2 damage at Wall A (first instruction), 1 damage at P1 (second).
    runner
        .cast(arc_trail)
        .target_objects(&[wall_a])
        .target_player(P1)
        .commit();
    let original = runner
        .state()
        .stack
        .iter()
        .find(|e| e.id == arc_trail)
        .and_then(|e| e.ability())
        .map(flatten_targets_in_chain);
    assert_eq!(
        original,
        Some(vec![TargetRef::Object(wall_a), TargetRef::Player(P1)]),
        "reach guard: Arc Trail holds its two targets on two instructions"
    );

    runner.cast(twincast).target_objects(&[arc_trail]).commit();
    pass_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::CopyRetarget { .. })
    });

    // CR 707.10 + CR 707.10c: the retarget prompt offers one slot per target
    // of the copy, the second instruction's target included.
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
    let currents: Vec<_> = slots.iter().map(|s| s.current.clone()).collect();
    assert_eq!(
        currents,
        vec![Some(TargetRef::Object(wall_a)), Some(TargetRef::Player(P1))],
        "CR 707.10c: every target of the copy is offered for change"
    );
    assert!(
        slots[1]
            .legal_alternatives
            .contains(&TargetRef::Object(wall_b)),
        "CR 707.10c: Wall B is a legal new second target"
    );

    // Keep the first target, change the second from P1 to Wall B.
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("keep the copy's first target");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(wall_b)),
        })
        .expect("choose the copy's new second target");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
        "the retarget walk is complete after both slots"
    );
    let copy_chain = runner
        .state()
        .stack
        .iter()
        .find(|e| e.id == copy)
        .and_then(|e| e.ability())
        .map(flatten_targets_in_chain);
    assert_eq!(
        copy_chain,
        Some(vec![TargetRef::Object(wall_a), TargetRef::Object(wall_b)]),
        "CR 707.10c: the copy's chain holds the new second target"
    );

    pass_until(&mut runner, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let state = runner.state();
    // Copy: 2 to Wall A, 1 to Wall B. Original: 2 to Wall A, 1 to P1.
    assert_eq!(damage(state, wall_a), 4, "both spells deal 2 to Wall A");
    assert_eq!(damage(state, wall_b), 1, "the copy deals 1 to Wall B");
    assert_eq!(
        runner.life(P1),
        p1_life - 1,
        "only the original deals 1 to P1"
    );
}
