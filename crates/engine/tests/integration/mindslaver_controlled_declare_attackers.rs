//! CR 723.5 + CR 805.10b: on a controlled turn the controller declares
//! attackers through the normal boundaries, and the share is staged under
//! the controlled seat — in a two-player game and in Two-Headed Giant.
//!
//! The reducer keys the share to the decision owner the boundary authorized
//! (the controlled seat), never re-derived from the submitting connection:
//! re-deriving returned `WrongPlayer` whenever the two differed, so nobody
//! could declare attackers on the controlled turn.

use engine::game::combat::AttackTarget;
use engine::game::engine::{apply, apply_as_current};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

/// Advance to `active`'s pre-combat main with priority in hand, driving empty
/// combats on the way. Declaration prompts before the assertion turn are
/// submitted empty because nothing attacks until then.
fn advance_to_main(runner: &mut GameRunner, turn: u32, active_player: PlayerId) {
    for _ in 0..512 {
        let state = runner.state();
        if state.turn_number == turn
            && state.active_player == active_player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert!(state.stack.is_empty());
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty declaration");
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("never reached turn {turn} with {active_player:?} in the pre-combat main phase");
}

/// Drive the controlled seat's pre-combat priority to the declare-attackers
/// window. The pass loop submits through the controller automatically.
fn drive_controlled_to_declare_attackers(runner: &mut GameRunner, seat: PlayerId) {
    // Re-sync the window onto the controlled seat: installing control does
    // not itself re-derive `priority_player`, and the pass legality check
    // compares it against the controlled seat's authorized submitter.
    engine::game::public_state::sync_waiting_for(
        runner.state_mut(),
        &WaitingFor::Priority { player: seat },
    );
    for _ in 0..64 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

fn declare(
    runner: &mut GameRunner,
    actor: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
) -> Result<engine::types::ActionResult, engine::game::engine::EngineError> {
    apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )
}

fn committed_attackers(runner: &GameRunner) -> Vec<(ObjectId, AttackTarget)> {
    runner
        .state()
        .combat
        .as_ref()
        .expect("combat state present after the declaration")
        .attackers
        .iter()
        .map(|info| (info.object_id, info.attack_target))
        .collect()
}

/// Two-player game: P0 controls P1's turn (Mindslaver). The controller
/// declares P1's creature as an attacker — and may also decline to attack.
#[test]
fn mindslaver_controller_declares_through_both_boundaries() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    // CR 723: P0 controls P1's turn, installed once the controlled turn has
    // begun — a turn boundary retires the latch.
    // CR 723.3: the controlled player (P1) is still the active player.
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P1
        ),
        "reach: the prompt parks on the controlled player, got {:?}",
        runner.state().waiting_for
    );

    declare(&mut runner, P0, &[(bear, AttackTarget::Player(P0))])
        .expect("the controller declares through the collapsed boundary");
    assert!(
        committed_attackers(&runner).contains(&(bear, AttackTarget::Player(P0))),
        "the controlled player's creature attacks"
    );
    assert!(
        runner.state().objects[&bear].tapped,
        "CR 508.1f: the declared attacker taps"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration completes to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The seat-derived boundary (`apply_as_current`, the headless-driver path)
/// reaches the same declaration for the same controlled turn.
#[test]
fn mindslaver_controller_declares_through_the_seat_boundary() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);

    apply_as_current(
        runner.state_mut(),
        GameAction::DeclareAttackers {
            attacks: vec![(bear, AttackTarget::Player(P0))],
            bands: vec![],
        },
    )
    .expect("the seat boundary declares for the controlled turn");
    assert!(
        committed_attackers(&runner).contains(&(bear, AttackTarget::Player(P0))),
        "the controlled player's creature attacks"
    );
}

/// The controller may also decline: an empty declaration through the
/// controller completes combat with no attackers.
#[test]
fn mindslaver_controller_may_decline_to_attack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);

    declare(&mut runner, P0, &[]).expect("the controller may stage no attack");
    assert!(
        committed_attackers(&runner).is_empty(),
        "no attackers were declared"
    );
}

/// Two-Headed Giant: an opponent controls one head (P0) on team A's turn.
/// CR 805.8 controls the whole team, so the controller stages each head's
/// share in turn; each share is staged under its own head, and the combined
/// declaration commits once every head has staged.
#[test]
fn controlled_head_declares_on_the_shared_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, PlayerId(3)] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let head_bear = scenario.add_creature(P0, "Head Bear", 2, 2).id();
    let mate_bear = scenario.add_creature(P1, "Mate Bear", 3, 3).id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);
    for id in [head_bear, mate_bear] {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("bear exists")
            .summoning_sick = false;
    }
    // P2 (opposing team) controls P0's decisions this turn.
    runner.state_mut().turn_decision_controller = Some(P2);
    drive_controlled_to_declare_attackers(&mut runner, P0);

    declare(&mut runner, P2, &[(head_bear, AttackTarget::Player(P2))])
        .expect("the controller declares the controlled head's creature");
    // The teammate still owes a share: the prompt moves to P1 with the
    // controlled head's creature excluded.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, ref valid_attacker_ids, .. }
                if player == P1 && !valid_attacker_ids.contains(&head_bear)
        ),
        "the teammate must be prompted next, got {:?}",
        runner.state().waiting_for
    );
    declare(&mut runner, P2, &[(mate_bear, AttackTarget::Player(P2))])
        .expect("the controller stages the second head's share");
    let committed = committed_attackers(&runner);
    assert!(
        committed.contains(&(head_bear, AttackTarget::Player(P2))),
        "the controlled head's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(mate_bear, AttackTarget::Player(P2))),
        "the teammate's creature attacks: {committed:?}"
    );
}
