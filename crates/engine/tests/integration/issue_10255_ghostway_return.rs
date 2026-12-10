//! Issue #10255: Ghostway must return the creatures it exiled at the beginning
//! of the next end step.
//!
//! Ghostway: "Exile each creature you control. Return those cards to the
//! battlefield under their owner's control at the beginning of the next end
//! step."
//!
//! CR 603.7a: the return is a delayed triggered ability created as Ghostway
//! resolves. CR 603.7c: it affects the objects it refers to while they remain
//! in exile. "Those cards" are the cards Ghostway exiled — Ghostway has no
//! targets — and each returns under its owner's control. A creature Ghostway's
//! controller doesn't control is neither exiled nor returned.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GHOSTWAY: &str = "Exile each creature you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
const LIBRARY: [&str; 4] = ["L1", "L2", "L3", "L4"];

/// CR 603.7a + CR 603.7c: every card Ghostway exiled returns at the next end
/// step, under its owner's control.
#[test]
#[ignore = "issue #10255: Ghostway's delayed return parses as ChangeZone { target: ParentTarget } with uses_tracked_set, leaving exiled creatures in exile (left: Exile, right: Battlefield)"]
fn issue_10255_ghostway_returns_exiled_creatures_at_next_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    let ghostway = scenario
        .add_spell_to_hand_from_oracle(P0, "Ghostway", true, GHOSTWAY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let own_a = scenario.add_vanilla(P0, 2, 2);
    let own_b = scenario.add_vanilla(P0, 3, 3);
    // Owned by P1, controlled by P0: exiled by Ghostway, returns under P1.
    let borrowed = scenario
        .add_creature(P1, "Borrowed", 1, 1)
        .controlled_by(P0)
        .id();
    let opponents = scenario.add_vanilla(P1, 4, 4);
    let mut runner = scenario.build();

    let outcome = runner.cast(ghostway).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Ghostway resolves, got {:?}",
        outcome.final_waiting_for()
    );
    outcome.assert_zone(&[own_a, own_b, borrowed], Zone::Exile);
    outcome.assert_zone(&[opponents], Zone::Battlefield);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7a: the end-step return is created"
    );

    // Advance to the end step and let the delayed return resolve.
    for _ in 0..200 {
        let s = runner.state();
        if s.phase == Phase::End
            && s.delayed_triggers.is_empty()
            && s.stack.is_empty()
            && matches!(s.waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority toward the end-step return");
    }
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "the return fired at the end step"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "end-step return completes at Priority, got {:?}",
        runner.state().waiting_for
    );

    let state = runner.state();
    for (id, owner) in [(own_a, P0), (own_b, P0), (borrowed, P1)] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "CR 603.7c: the exiled card {id:?} returns at the next end step"
        );
        assert_eq!(
            state.objects[&id].controller, owner,
            "the card {id:?} returns under its owner's control"
        );
    }
    assert_eq!(state.objects[&opponents].zone, Zone::Battlefield);
}
