//! Issue #8057 — Iroh, Tea Master in a 3+ player game: the chosen opponent
//! must gain control of the chosen permanent, and the Ally token must get a
//! +1/+1 counter for it.
//!
//! Oracle text (verified from `client/public/card-data.json`; the card is placed
//! with `add_real_card`, so it carries the real parsed abilities):
//!
//!   When Iroh enters, create a Food token.
//!   At the beginning of combat on your turn, you may have target opponent gain
//!   control of target permanent you control. When you do, create a 1/1 white
//!   Ally creature token. Put a +1/+1 counter on that token for each permanent
//!   you own that your opponents control.
//!
//! Clause by clause, in a three-player game (P0 active, opponents P1 and P2):
//! - CR 603.3d + CR 601.2c + CR 115.1: as the trigger goes on the stack, P0
//!   chooses its targets: one opponent (P1 or P2; never P0) and one permanent
//!   P0 controls. The test picks P2, the opponent a "first opponent" default
//!   would not pick.
//! - CR 613.1b: on acceptance, P2 gains control of the Bear (P0 still owns it).
//! - CR 603.12: "When you do" is a reflexive trigger; it creates the Ally and
//!   puts one +1/+1 counter on it, because exactly one permanent P0 owns (the
//!   Bear) is controlled by an opponent.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn ally_tokens(runner: &GameRunner) -> Vec<ObjectId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &state.objects[id];
            obj.is_token && obj.name == "Ally"
        })
        .collect()
}

/// CR 603.3d + CR 613.1b + CR 603.12: in a three-player game P0 targets P2 and
/// the Bear; P2 gains control of the Bear and the Ally gets one +1/+1 counter.
///
/// Repro on upstream/main: the trigger goes on the stack with ONE target slot
/// (the permanent, legal targets Iroh and the Bear) and no opponent slot, so
/// the second loop pass finds `Priority { player: P0 }`. Driven past that with
/// only the Bear chosen and the option accepted, the Bear stays under P0's
/// control and the Ally is created with no +1/+1 counter, which is the report.
#[test]
#[ignore = "issue #8057: Iroh's 'target opponent' is not declared as a target (CR 115.1); in 3+ player games the permanent is never given and the Ally gets no counter"]
fn iroh_gives_permanent_to_chosen_opponent_in_three_player_game() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let iroh = scenario.add_real_card(P0, "Iroh, Tea Master", Zone::Battlefield, db);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_until_stack_empty();
    assert!(ally_tokens(&runner).is_empty());

    runner.advance_to_phase(Phase::BeginCombat);

    // CR 603.3d + CR 601.2c: both targets are chosen as the trigger goes on the
    // stack. The opponent slot offers exactly P0's opponents.
    let mut chose_opponent = false;
    let mut chose_permanent = false;
    for _ in 0..2 {
        let (slot_targets, player) = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => (
                target_slots[selection.current_slot].legal_targets.clone(),
                *player,
            ),
            other => panic!(
                "CR 603.3d: expected Iroh's trigger target selection (opponent + permanent), got {other:?}"
            ),
        };
        assert_eq!(player, P0);
        let target = if slot_targets.contains(&TargetRef::Player(P2)) {
            assert!(
                slot_targets.contains(&TargetRef::Player(P1))
                    && !slot_targets.contains(&TargetRef::Player(P0)),
                "the target-opponent slot offers P1 and P2 but not P0: {slot_targets:?}"
            );
            chose_opponent = true;
            TargetRef::Player(P2)
        } else {
            assert!(
                slot_targets.contains(&TargetRef::Object(bear)),
                "the target-permanent slot offers the Bear: {slot_targets:?}"
            );
            chose_permanent = true;
            TargetRef::Object(bear)
        };
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .expect("choose Iroh's target");
    }
    assert!(
        chose_opponent && chose_permanent,
        "CR 115.1: Iroh's trigger declares a target opponent and a target permanent"
    );

    // Resolve: accept the optional control change.
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == iroh
        ),
        "expected P0's optional control-change prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the control change");
    runner.advance_until_stack_empty();

    let bear_obj = &runner.state().objects[&bear];
    assert_eq!(
        (bear_obj.owner, bear_obj.controller),
        (P0, P2),
        "CR 613.1b: the chosen opponent P2 controls the Bear; P0 still owns it"
    );
    let allies = ally_tokens(&runner);
    assert_eq!(
        allies.len(),
        1,
        "CR 603.12: the reflexive trigger created one Ally"
    );
    let ally = &runner.state().objects[&allies[0]];
    assert_eq!(ally.controller, P0);
    assert_eq!(
        ally.counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "one permanent P0 owns (the Bear) is controlled by an opponent"
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}
