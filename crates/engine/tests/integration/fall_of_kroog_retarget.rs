//! CR 115.7d: when Redirect or Twincast changes targets for a spell like
//! The Fall of Kroog ("Choose target opponent. Destroy target land that player
//! controls. The Fall of Kroog deals 3 damage to that player and 1 damage to
//! each creature they control."), the land target's legality depends on the
//! chosen opponent. Changing both targets consistently (new opponent, land that
//! opponent controls) is legal; changing only the opponent while keeping the
//! old opponent's land is illegal because the land is no longer controlled by
//! the new opponent; keeping the opponent and changing to a different land they
//! control is legal.
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const FALL_OF_KROOG: &str = "Choose target opponent. Destroy target land that player controls. The Fall of Kroog deals 3 damage to that player and 1 damage to each creature they control.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

fn fall_of_kroog_targets(runner: &GameRunner, fall: ObjectId) -> Vec<TargetRef> {
    use engine::game::ability_utils::chain_retarget_slots;

    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == fall)
        .expect("Fall of Kroog on the stack");
    let ability = entry.ability().expect("Fall of Kroog ability");

    // Collect all targets from the ability chain
    let bindings = chain_retarget_slots(ability);
    bindings.iter().map(|b| b.current.clone()).collect()
}

/// Three players, two lands each; The Fall of Kroog cast by P0 targeting P1 and one of P1's lands.
fn setup_board() -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
) {
    // Use new_n_player(3) to create a real third player (P2), not just a PlayerId constant.
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    // P1's lands
    let p1_land_1 = scenario.add_basic_land(P1, engine::types::mana::ManaColor::Black);
    let p1_land_2 = scenario.add_basic_land(P1, engine::types::mana::ManaColor::Black);

    // P2's lands
    let p2_land_1 = scenario.add_basic_land(P2, engine::types::mana::ManaColor::Black);
    let p2_land_2 = scenario.add_basic_land(P2, engine::types::mana::ManaColor::Black);

    // P0's lands (caster)
    let p0_land_1 = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
    let _p0_land_2 = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);

    let fall = scenario
        .add_spell_to_hand_from_oracle(P0, "The Fall of Kroog", true, FALL_OF_KROOG)
        .with_mana_cost(ManaCost::zero())
        .id();
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P0, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();

    // Cast Fall of Kroog targeting P1 and P1's first land using commit()
    let _commit = runner
        .cast(fall)
        .target_players(&[P1])
        .target_objects(&[p1_land_1])
        .commit();

    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_1)]
    );

    (
        runner, fall, redirect, twincast, p1_land_1, p1_land_2, p2_land_1, p2_land_2, p0_land_1,
    )
}

/// Drive through Fall of Kroog's target selection: first player, then land.
/// Stops after both targets are selected and the spell is on the stack.
#[allow(dead_code)]
fn drive_to_fall_of_kroog_targets(
    runner: &mut GameRunner,
    want_player: engine::types::player::PlayerId,
    want_land: ObjectId,
) {
    use engine::types::actions::GameAction;
    use engine::types::game_state::WaitingFor;
    let mut targets_selected = 0;
    for _ in 0..20 {
        let waiting = runner.state().waiting_for.clone();
        eprintln!("Waiting for: {:?}", waiting);
        match waiting {
            WaitingFor::TargetSelection {
                ref target_slots,
                ref selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                ref target_slots,
                ref selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                eprintln!("Slot {} legal targets: {:?}", selection.current_slot, legal);
                let target = if legal.iter().all(|t| matches!(t, TargetRef::Player(_))) {
                    legal
                        .iter()
                        .find(|t| **t == TargetRef::Player(want_player))
                        .cloned()
                        .expect("wanted player not in legal targets")
                } else {
                    legal
                        .iter()
                        .find(|t| matches!(t, TargetRef::Object(id) if *id == want_land))
                        .cloned()
                        .expect("wanted land not in legal targets")
                };
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose target");
                targets_selected += 1;
            }
            WaitingFor::Priority { .. } => {
                // After targets are selected, the spell is on the stack. Stop here.
                if targets_selected >= 2 {
                    // Verify targets are on the stack entry
                    let entry = runner
                        .state()
                        .stack
                        .iter()
                        .find(|e| e.id == runner.state().stack[0].id);
                    if let Some(entry) = entry {
                        if let Some(ability) = entry.ability() {
                            if ability.targets.len() >= 2 {
                                return;
                            }
                        }
                    }
                }
                runner.act(GameAction::PassPriority).expect("pass");
            }
            ref other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("timed out waiting for Fall of Kroog targets");
}

/// Drive to the retarget prompt for a responder spell.
fn drive_to_retarget_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            WaitingFor::RetargetChoice { .. } | WaitingFor::CopyRetarget { .. } => return,
            ref other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("no retarget prompt opened");
}

/// Drive a CopyRetarget walk to completion with the given targets.
fn drive_copy_retarget(
    runner: &mut GameRunner,
    new_targets: Vec<Option<TargetRef>>,
) {
    use engine::types::actions::GameAction;
    use engine::types::game_state::WaitingFor;
    for (slot_idx, target) in new_targets.into_iter().enumerate() {
        for _ in 0..10 {
            let WaitingFor::CopyRetarget {
                current_slot, ..
            } = runner.state().waiting_for
            else {
                panic!("expected CopyRetarget at slot {slot_idx}");
            };
            assert_eq!(current_slot, slot_idx, "expected current_slot {slot_idx}");
            if let Some(target) = target {
                runner
                    .act(GameAction::ChooseTarget { target: Some(target) })
                    .expect("choose target");
            } else {
                // Keep current target - but CopyRetarget doesn't have a "keep" for individual slots
                // Use KeepAllCopyTargets only at the end
                panic!("CopyRetarget requires a target for each slot");
            }
            break;
        }
    }
    // Finalize with KeepAllCopyTargets if still in CopyRetarget (walk may have auto-finalized)
    if matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        runner
            .act(GameAction::KeepAllCopyTargets)
            .expect("keep all copy targets");
    }
}

/// Test Redirect with Fall of Kroog: consistent change (new opponent + their land) is legal.
#[test]
fn redirect_fall_of_kroog_consistent_change_legal() {
    let (
        mut runner,
        fall,
        redirect,
        _twincast,
        _p1_land_1,
        _p1_land_2,
        p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Redirect targeting Fall of Kroog
    runner.cast(redirect).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Consistent change: new opponent (P2) + a land P2 controls
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(p2_land_1)),
            ],
        })
        .expect("consistent change should be legal");

    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P2), TargetRef::Object(p2_land_1)]
    );
}

/// Test Redirect with Fall of Kroog: inconsistent change (new opponent, old opponent's land) is illegal.
#[test]
fn redirect_fall_of_kroog_inconsistent_change_illegal() {
    let (
        mut runner,
        fall,
        redirect,
        _twincast,
        _p1_land_1,
        _p1_land_2,
        p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Redirect targeting Fall of Kroog
    runner.cast(redirect).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Reach guard: prove P2 passes pool-membership validation (slot 0 = player target)
    // by submitting a consistent change that should be legal.
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(p2_land_1)),
            ],
        })
        .expect("reach guard: consistent change (P2 + P2's land) must be legal");
    // Reset by re-casting Redirect (the previous retarget succeeded, so Fall of Kroog now targets P2)
    // We need to set up a fresh board for the actual test.
    // Instead, verify the targets changed, then test the illegal case from the original state.
    // Since we can't easily reset, we'll just verify the original targets are as expected.
    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P2), TargetRef::Object(p2_land_1)]
    );
    // Now we need a fresh board for the actual negative test. Let's re-setup.
    drop(runner);
    let (
        mut runner,
        fall,
        redirect,
        _twincast,
        p1_land_1,
        _p1_land_2,
        _p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Redirect targeting Fall of Kroog
    runner.cast(redirect).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Reach guard: prove P2 is in the legal player pool for slot 0
    let WaitingFor::RetargetChoice { slot_pools, .. } = &runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    let player_slot_pool = &slot_pools[0];
    assert!(
        player_slot_pool.iter().any(|t| matches!(t, TargetRef::Player(p) if p == &P2)),
        "reach guard: P2 must be in legal player pool for slot 0"
    );

    // Inconsistent change: new opponent (P2), but keep P1's land
    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![
                    Some(TargetRef::Player(P2)),
                    Some(TargetRef::Object(p1_land_1))
                ],
            })
            .is_err(),
        "keeping old opponent's land while changing opponent should be illegal"
    );

    // Original targets should be unchanged
    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_1)]
    );
}

/// Test Redirect with Fall of Kroog: keep opponent, change to different land they control is legal.
#[test]
fn redirect_fall_of_kroog_keep_opponent_change_land_legal() {
    let (
        mut runner,
        fall,
        redirect,
        _twincast,
        _p1_land_1,
        p1_land_2,
        _p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Redirect targeting Fall of Kroog
    runner.cast(redirect).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Keep opponent (P1), change to different land P1 controls
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P1)),
                Some(TargetRef::Object(p1_land_2)),
            ],
        })
        .expect("changing to another land the same opponent controls should be legal");

    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_2)]
    );
}

/// Test Twincast copy with Fall of Kroog: consistent change is legal.
#[test]
fn twincast_fall_of_kroog_consistent_change_legal() {
    let (
        mut runner,
        fall,
        _redirect,
        twincast,
        _p1_land_1,
        _p1_land_2,
        p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Twincast targeting Fall of Kroog
    runner.cast(twincast).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    let WaitingFor::CopyRetarget { target_slots, .. } = &runner.state().waiting_for else {
        panic!("expected CopyRetarget");
    };
    assert_eq!(target_slots.len(), 2);

    // Consistent change: new opponent (P2) + a land P2 controls
    drive_copy_retarget(
        &mut runner,
        vec![
            Some(TargetRef::Player(P2)),
            Some(TargetRef::Object(p2_land_1)),
        ],
    );

    // The copy's targets should be updated
    // Find the copy on the stack
    let copy_id = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            entry.id != fall
                && matches!(
                    entry.kind,
                    engine::types::game_state::StackEntryKind::Spell { .. }
                )
        })
        .expect("Twincast copy on stack")
        .id;
    let copy_targets: Vec<_> = {
        let copy_entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == copy_id)
            .expect("copy entry");
        let copy_ability = copy_entry.ability().expect("copy ability");
        // Use chain_retarget_slots to get all targets from the ability chain
        use engine::game::ability_utils::chain_retarget_slots;
        let bindings = chain_retarget_slots(copy_ability);
        bindings.iter().map(|b| b.current.clone()).collect()
    };
    assert_eq!(
        copy_targets,
        vec![TargetRef::Player(P2), TargetRef::Object(p2_land_1)]
    );
}

/// Test Twincast copy with Fall of Kroog: inconsistent change is illegal.
#[test]
fn twincast_fall_of_kroog_inconsistent_change_illegal() {
    let (
        mut runner,
        fall,
        _redirect,
        twincast,
        p1_land_1,
        _p1_land_2,
        _p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Twincast targeting Fall of Kroog
    runner.cast(twincast).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Reach guard: prove P2 is in the legal player pool for slot 0
    let WaitingFor::CopyRetarget { target_slots, .. } = &runner.state().waiting_for else {
        panic!("expected CopyRetarget");
    };
    let player_slot_pool = &target_slots[0].legal_alternatives;
    assert!(
        player_slot_pool.iter().any(|t| matches!(t, TargetRef::Player(p) if p == &P2)),
        "reach guard: P2 must be in legal player pool for slot 0"
    );

    // Inconsistent change: new opponent (P2), but keep P1's land
    // This should fail at slot 1 (land) because P1's land is not controlled by P2
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drive_copy_retarget(
            &mut runner,
            vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(p1_land_1)),
            ],
        );
    }));
    assert!(result.is_err(), "keeping old opponent's land while changing opponent should be illegal for Twincast copy");

    // Original targets should be unchanged
    assert_eq!(
        fall_of_kroog_targets(&runner, fall),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_1)]
    );
}

/// Test Twincast copy with Fall of Kroog: keep opponent, change to different land they control is legal.
#[test]
fn twincast_fall_of_kroog_keep_opponent_change_land_legal() {
    let (
        mut runner,
        fall,
        _redirect,
        twincast,
        _p1_land_1,
        p1_land_2,
        _p2_land_1,
        _p2_land_2,
        _p0_land_1,
    ) = setup_board();

    // Cast Twincast targeting Fall of Kroog
    runner.cast(twincast).target_objects(&[fall]).commit();
    drive_to_retarget_prompt(&mut runner);

    // Keep opponent (P1), change to different land P1 controls
    drive_copy_retarget(
        &mut runner,
        vec![
            Some(TargetRef::Player(P1)),
            Some(TargetRef::Object(p1_land_2)),
        ],
    );

    let copy_id = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            entry.id != fall
                && matches!(
                    entry.kind,
                    engine::types::game_state::StackEntryKind::Spell { .. }
                )
        })
        .expect("Twincast copy on stack")
        .id;
    let copy_targets: Vec<_> = {
        let copy_entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == copy_id)
            .expect("copy entry");
        let copy_ability = copy_entry.ability().expect("copy ability");
        // Use chain_retarget_slots to get all targets from the ability chain
        use engine::game::ability_utils::chain_retarget_slots;
        let bindings = chain_retarget_slots(copy_ability);
        bindings.iter().map(|b| b.current.clone()).collect()
    };
    assert_eq!(
        copy_targets,
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_2)]
    );
}

#[test]
#[ignore = "debug test"]
fn debug_fall_of_kroog_retarget_slots() {
    use engine::game::ability_utils::chain_retarget_slots;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::mana::ManaCost;
    use engine::types::phase::Phase;

    const KROOG: &str = "Choose target opponent. Destroy target land that player controls. The Fall of Kroog deals 3 damage to that player and 1 damage to each creature they control.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p1_land_1 = scenario.add_basic_land(P1, engine::types::mana::ManaColor::Black);
    let fall = scenario
        .add_spell_to_hand_from_oracle(P0, "The Fall of Kroog", true, KROOG)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(fall)
        .target_players(&[P1])
        .target_objects(&[p1_land_1])
        .commit();

    let entry = runner
        .state()
        .stack
        .iter()
        .find(|e| e.id == fall)
        .expect("stack entry");
    let ability = entry.ability().expect("ability");

    let bindings = chain_retarget_slots(ability);
    // Use assert to see the output
    assert_eq!(
        bindings.len(),
        2,
        "Expected 2 bindings (player + land), got {}",
        bindings.len()
    );
    for (i, b) in bindings.iter().enumerate() {
        eprintln!(
            "  Binding {}: path={:?}, slot={}, current={:?}",
            i, b.address.path, b.address.slot, b.current
        );
    }
}

#[test]
#[ignore = "debug test"]
fn debug_redirect_retarget_scope() {
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::actions::GameAction;
    use engine::types::game_state::WaitingFor;
    use engine::types::mana::ManaCost;
    use engine::types::phase::Phase;

    const KROOG: &str = "Choose target opponent. Destroy target land that player controls. The Fall of Kroog deals 3 damage to that player and 1 damage to each creature they control.";
    const REDIRECT: &str = "You may choose new targets for target spell.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p1_land_1 = scenario.add_basic_land(P1, engine::types::mana::ManaColor::Black);
    let fall = scenario
        .add_spell_to_hand_from_oracle(P0, "The Fall of Kroog", true, KROOG)
        .with_mana_cost(ManaCost::zero())
        .id();
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P0, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(fall)
        .target_players(&[P1])
        .target_objects(&[p1_land_1])
        .commit();

    runner.cast(redirect).target_objects(&[fall]).commit();

    // Drive to retarget prompt
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            WaitingFor::RetargetChoice {
                ref scope,
                ref current_targets,
                ..
            } => {
                panic!(
                    "Redirect RetargetChoice scope: {:?}, current_targets: {:?}",
                    scope, current_targets
                );
            }
            ref other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("no retarget prompt opened");
}
