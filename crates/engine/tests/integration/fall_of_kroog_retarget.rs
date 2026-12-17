//! CR 115.7d + CR 115.7e + CR 707.10c: when Redirect or Twincast changes
//! targets for The Fall of Kroog ("Choose target opponent. Destroy target land
//! that player controls. The Fall of Kroog deals 3 damage to that player and 1
//! damage to each creature they control."), the land target's legality depends
//! on the chosen opponent (`ControllerRef::DeclaredPlayer`).
//!
//! - Changing both targets consistently (new opponent + a land that opponent
//!   controls) is legal, and Kroog (or its copy) resolves against the new
//!   opponent, their land, and their creatures.
//! - Changing only the opponent while keeping the old opponent's land is
//!   illegal because the change makes the unchanged land target illegal.
//! - Keeping the opponent and changing to another land they control is legal.
use engine::game::ability_utils::chain_retarget_slots;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const FALL_OF_KROOG: &str = "Choose target opponent. Destroy target land that player controls. The Fall of Kroog deals 3 damage to that player and 1 damage to each creature they control.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

struct KroogBoard {
    runner: GameRunner,
    fall: ObjectId,
    redirect: ObjectId,
    twincast: ObjectId,
    p0_land_1: ObjectId,
    p1_land_1: ObjectId,
    p1_land_2: ObjectId,
    p2_land_1: ObjectId,
    p2_land_2: ObjectId,
    creatures: [ObjectId; 3],
}

fn stack_targets(runner: &GameRunner, entry_id: ObjectId) -> Vec<TargetRef> {
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == entry_id)
        .expect("spell on the stack");
    let ability = entry.ability().expect("spell ability");
    chain_retarget_slots(ability)
        .into_iter()
        .map(|binding| binding.current)
        .collect()
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn lives(runner: &GameRunner) -> Vec<i32> {
    runner.state().players.iter().map(|p| p.life).collect()
}

fn creature_damages(runner: &GameRunner, creatures: &[ObjectId; 3]) -> [u32; 3] {
    [
        runner.state().objects[&creatures[0]].damage_marked,
        runner.state().objects[&creatures[1]].damage_marked,
        runner.state().objects[&creatures[2]].damage_marked,
    ]
}

/// Three players (P0, P1, P2), two lands and one 2/3 creature each; P0 casts
/// The Fall of Kroog (Sorcery) targeting P1 and P1's first land.
fn setup_board() -> KroogBoard {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let p0_land_1 = scenario.add_basic_land(P0, ManaColor::Black);
    let _p0_land_2 = scenario.add_basic_land(P0, ManaColor::Black);
    let p1_land_1 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_land_2 = scenario.add_basic_land(P1, ManaColor::Black);
    let p2_land_1 = scenario.add_basic_land(P2, ManaColor::Black);
    let p2_land_2 = scenario.add_basic_land(P2, ManaColor::Black);

    let c0 = scenario.add_creature(P0, "P0 Bear", 2, 3).id();
    let c1 = scenario.add_creature(P1, "P1 Bear", 2, 3).id();
    let c2 = scenario.add_creature(P2, "P2 Bear", 2, 3).id();

    // Printed card types: The Fall of Kroog is a Sorcery; Redirect and Twincast are Instants.
    let fall = scenario
        .add_spell_to_hand_from_oracle(P0, "The Fall of Kroog", false, FALL_OF_KROOG)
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

    runner
        .cast(fall)
        .target_players(&[P1])
        .target_objects(&[p1_land_1])
        .commit();

    assert_eq!(
        stack_targets(&runner, fall),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_land_1)]
    );

    KroogBoard {
        runner,
        fall,
        redirect,
        twincast,
        p0_land_1,
        p1_land_1,
        p1_land_2,
        p2_land_1,
        p2_land_2,
        creatures: [c0, c1, c2],
    }
}

/// Pass priority around the table and accept the responder's optional retarget
/// prompt until `RetargetChoice` or `CopyRetarget` opens.
fn drive_to_retarget_prompt(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional retarget");
            }
            WaitingFor::RetargetChoice { .. } | WaitingFor::CopyRetarget { .. } => return,
            ref other => panic!("unexpected prompt while opening retarget: {other:?}"),
        }
    }
    panic!("no retarget prompt opened");
}

/// Pass priority until every spell on the stack has resolved.
fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..32 {
        if runner.state().stack.is_empty() {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            ref other => panic!("unexpected prompt while resolving stack: {other:?}"),
        }
    }
    panic!("stack did not empty");
}

fn find_twincast_copy_id(runner: &GameRunner, original: ObjectId) -> ObjectId {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id != original && matches!(entry.kind, StackEntryKind::Spell { .. }))
        .expect("Twincast copy on stack")
        .id
}

/// CR 115.7d + CR 115.7e: Redirect with The Fall of Kroog accepts a consistent
/// change (new opponent + a land that opponent controls) and resolves against
/// the new opponent, their land, and their creatures.
#[test]
fn redirect_fall_of_kroog_consistent_change_legal() {
    let mut b = setup_board();

    b.runner.cast(b.redirect).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    let WaitingFor::RetargetChoice { slot_pools, .. } = &b.runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    assert_eq!(slot_pools.len(), 2);
    assert!(slot_pools[0].contains(&TargetRef::Player(P1)));
    assert!(slot_pools[0].contains(&TargetRef::Player(P2)));
    assert!(!slot_pools[0].contains(&TargetRef::Player(P0)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p1_land_1)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p1_land_2)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p2_land_1)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p2_land_2)));
    assert!(!slot_pools[1].contains(&TargetRef::Object(b.p0_land_1)));

    b.runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(b.p2_land_1)),
            ],
        })
        .expect("consistent change (P2 + P2's land) must be legal");

    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P2), TargetRef::Object(b.p2_land_1)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p2_land_2), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p0_land_1), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 20, 17]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 0, 1]);
}

/// CR 115.7d + CR 115.7e: Redirect with The Fall of Kroog rejects changing the
/// opponent while keeping (or choosing) the old opponent's land, leaving the
/// prompt active and the original targets intact.
#[test]
fn redirect_fall_of_kroog_inconsistent_change_illegal() {
    let mut b = setup_board();

    b.runner.cast(b.redirect).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    // Reach guard: P2 is in slot 0's pool and both opponents' lands are in slot 1's pool,
    // so the rejections below come from cross-slot CR 115.7d/e validation, not pool membership.
    let WaitingFor::RetargetChoice { slot_pools, .. } = &b.runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    assert!(slot_pools[0].contains(&TargetRef::Player(P2)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p1_land_1)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p1_land_2)));
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p2_land_1)));

    // 1. Change opponent to P2, explicitly keep slot 1 unchanged (`None`).
    let keep_err = b
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P2)), None],
        })
        .expect_err("changing opponent while keeping old opponent's land must be illegal");
    assert!(
        keep_err.to_string().contains("unchanged target illegal"),
        "expected unchanged-target legality error, got: {keep_err}"
    );

    // 2. Change opponent to P2, re-name P1's unchanged land (`Some(p1_land_1)`).
    let rename_err = b
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(b.p1_land_1)),
            ],
        })
        .expect_err("re-naming old opponent's land while changing opponent must be illegal");
    assert!(
        rename_err.to_string().contains("unchanged target illegal"),
        "expected unchanged-target legality error, got: {rename_err}"
    );

    // 3. Change opponent to P2 and change land to P1's OTHER land (`Some(p1_land_2)`).
    let mismatch_err = b
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(b.p1_land_2)),
            ],
        })
        .expect_err("changing both to mismatched opponent and land must be illegal");
    assert!(
        mismatch_err
            .to_string()
            .contains("illegal for the edited selection"),
        "expected changed-dependent legality error, got: {mismatch_err}"
    );

    // Prompt remains open and original targets are unchanged.
    assert!(matches!(
        b.runner.state().waiting_for,
        WaitingFor::RetargetChoice { .. }
    ));
    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_1)]
    );

    // Completing with unchanged targets resolves Kroog cleanly against P1.
    b.runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, None],
        })
        .expect("keeping all targets must remain legal");
    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 17, 20]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 1, 0]);
}

/// CR 115.7d: Redirect with The Fall of Kroog allows keeping the opponent and
/// changing the land target to a different land that opponent controls.
#[test]
fn redirect_fall_of_kroog_keep_opponent_change_land_legal() {
    let mut b = setup_board();

    b.runner.cast(b.redirect).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    let WaitingFor::RetargetChoice { slot_pools, .. } = &b.runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p1_land_2)));

    b.runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(b.p1_land_2))],
        })
        .expect("keeping opponent and changing to their other land must be legal");

    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_2)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 17, 20]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 1, 0]);
}

/// CR 707.10c + CR 115.7d: Twincast copying The Fall of Kroog offers P2 at
/// slot 0, then narrows slot 1 to P2's lands (disabling keep), and both the
/// retargeted copy and the original spell resolve against their own targets.
#[test]
fn twincast_fall_of_kroog_consistent_change_legal() {
    let mut b = setup_board();

    b.runner.cast(b.twincast).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    let WaitingFor::CopyRetarget {
        current_slot,
        target_slots,
        can_keep_rest,
        ..
    } = &b.runner.state().waiting_for
    else {
        panic!("expected CopyRetarget at slot 0");
    };
    assert_eq!(*current_slot, 0);
    assert_eq!(target_slots.len(), 2);
    assert!(target_slots[0].can_keep);
    assert!(*can_keep_rest);
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Player(P2)));

    // Choose P2 at slot 0.
    b.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("choosing P2 at slot 0 must be legal");

    // Slot 1 now offers only P2's lands and forbids keeping P1's land.
    let WaitingFor::CopyRetarget {
        current_slot,
        target_slots,
        can_keep_rest,
        ..
    } = &b.runner.state().waiting_for
    else {
        panic!("expected CopyRetarget at slot 1");
    };
    assert_eq!(*current_slot, 1);
    assert!(!target_slots[1].can_keep);
    assert!(!*can_keep_rest);
    assert!(target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p2_land_1)));
    assert!(target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p2_land_2)));
    assert!(!target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p1_land_1)));
    assert!(!target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p1_land_2)));

    // Choose P2's first land at slot 1.
    b.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.p2_land_1)),
        })
        .expect("choosing P2's land at slot 1 must be legal");

    let copy_id = find_twincast_copy_id(&b.runner, b.fall);
    assert_eq!(
        stack_targets(&b.runner, copy_id),
        vec![TargetRef::Player(P2), TargetRef::Object(b.p2_land_1)]
    );
    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_1)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p2_land_2), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p0_land_1), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 17, 17]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 1, 1]);
}

/// CR 707.10c + CR 115.7d: after choosing P2 at slot 0 in Twincast's
/// `CopyRetarget` walk, every inconsistent action at slot 1 (choosing P1's
/// lands, keeping slot 1 with `ChooseTarget { target: None }`, or
/// `KeepAllCopyTargets`) is directly rejected without leaving the walk stuck.
#[test]
fn twincast_fall_of_kroog_inconsistent_change_illegal() {
    let mut b = setup_board();

    b.runner.cast(b.twincast).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    b.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("reach guard: P2 is legal at slot 0");

    let WaitingFor::CopyRetarget {
        current_slot,
        target_slots,
        can_keep_rest,
        ..
    } = &b.runner.state().waiting_for
    else {
        panic!("expected CopyRetarget at slot 1");
    };
    assert_eq!(*current_slot, 1);
    assert!(!target_slots[1].can_keep);
    assert!(!*can_keep_rest);
    assert!(target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p2_land_2)));

    assert!(b
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.p1_land_1)),
        })
        .is_err());
    assert!(b
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.p1_land_2)),
        })
        .is_err());
    assert!(b
        .runner
        .act(GameAction::ChooseTarget { target: None })
        .is_err());
    assert!(b.runner.act(GameAction::KeepAllCopyTargets).is_err());

    // Walk stays at slot 1 and still completes cleanly with a legal P2 land.
    assert!(matches!(
        b.runner.state().waiting_for,
        WaitingFor::CopyRetarget {
            current_slot: 1,
            ..
        }
    ));
    b.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.p2_land_2)),
        })
        .expect("legal P2 land must complete the walk");

    let copy_id = find_twincast_copy_id(&b.runner, b.fall);
    assert_eq!(
        stack_targets(&b.runner, copy_id),
        vec![TargetRef::Player(P2), TargetRef::Object(b.p2_land_2)]
    );
    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_1)]
    );
}

/// CR 707.10c + CR 115.7d: Twincast copying The Fall of Kroog allows keeping
/// P1 at slot 0 (`ChooseTarget { target: None }`) and choosing P1's other land
/// at slot 1, destroying both of P1's lands and dealing 6 total damage to P1.
#[test]
fn twincast_fall_of_kroog_keep_opponent_change_land_legal() {
    let mut b = setup_board();

    b.runner.cast(b.twincast).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    // Keep P1 at slot 0 via `ChooseTarget { target: None }`.
    b.runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("keeping P1 at slot 0 must be legal");

    let WaitingFor::CopyRetarget {
        current_slot,
        target_slots,
        can_keep_rest,
        ..
    } = &b.runner.state().waiting_for
    else {
        panic!("expected CopyRetarget at slot 1");
    };
    assert_eq!(*current_slot, 1);
    assert!(target_slots[1].can_keep);
    assert!(*can_keep_rest);
    assert!(target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p1_land_2)));
    assert!(!target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p2_land_1)));

    b.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.p1_land_2)),
        })
        .expect("choosing P1's other land at slot 1 must be legal");

    let copy_id = find_twincast_copy_id(&b.runner, b.fall);
    assert_eq!(
        stack_targets(&b.runner, copy_id),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_2)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p0_land_1), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 14, 20]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 2, 0]);
}
