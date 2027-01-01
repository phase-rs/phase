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
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const FALL_OF_KROOG: &str = "Choose target opponent. Destroy target land that player controls. The Fall of Kroog deals 3 damage to that player and 1 damage to each creature they control.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const BLOSSOMING_CALM: &str = "You gain hexproof until your next turn. You gain 2 life.
Rebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)";
const MEMORY_JOURNEY: &str =
    "Target player shuffles up to three target cards from their graveyard into their library.
Flashback {G} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

struct KroogBoard {
    runner: GameRunner,
    fall: ObjectId,
    redirect: ObjectId,
    twincast: ObjectId,
    blossoming_calm: ObjectId,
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
    creatures.map(|c| runner.state().objects[&c].damage_marked(Reader::Outside))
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
    let blossoming_calm = scenario
        .add_spell_to_hand_from_oracle(P1, "Blossoming Calm", true, BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::zero())
        .with_keyword(Keyword::Rebound)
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
        blossoming_calm,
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
fn drive_to_retarget_prompt(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority")
                        .events,
                );
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                events.extend(
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: true })
                        .expect("accept optional retarget")
                        .events,
                );
            }
            WaitingFor::RetargetChoice { .. } | WaitingFor::CopyRetarget { .. } => return events,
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

/// P0 passes priority so P1 casts and resolves Blossoming Calm in response to
/// The Fall of Kroog, leaving P1 with hexproof and 22 life and returning
/// priority to P0 with Kroog still on the stack.
fn resolve_blossoming_calm(b: &mut KroogBoard) {
    assert_eq!(
        b.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    b.runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert_eq!(
        b.runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    b.runner.cast(b.blossoming_calm).commit();
    for _ in 0..8 {
        if b.runner.state().stack.len() == 1 {
            break;
        }
        b.runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve Blossoming Calm");
    }
    assert_eq!(
        b.runner.state().stack.len(),
        1,
        "only The Fall of Kroog should remain on the stack"
    );
    assert_eq!(
        b.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        lives(&b.runner),
        vec![20, 22, 20],
        "reach guard: Blossoming Calm gained P1 2 life"
    );
}

/// CR 115.7d + CR 702.11c + CR 608.2b: when P1 resolves Blossoming Calm in
/// response to The Fall of Kroog, P1 is no longer in slot 0's replacement pool,
/// but Redirect still offers P1's second land (widening retains the announced
/// live player), lets P0 keep P1 while choosing P1's second land, and resolves
/// Kroog destroying that land while leaving P1's post-Calm life total and
/// creatures untouched.
#[test]
fn redirect_fall_of_kroog_hexproof_opponent_keep_opponent_change_land_legal() {
    let mut b = setup_board();
    resolve_blossoming_calm(&mut b);

    b.runner.cast(b.redirect).target_objects(&[b.fall]).commit();
    drive_to_retarget_prompt(&mut b.runner);

    let WaitingFor::RetargetChoice { slot_pools, .. } = &b.runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    assert_eq!(slot_pools.len(), 2);
    assert!(
        !slot_pools[0].contains(&TargetRef::Player(P1)),
        "hexproof P1 must be absent from slot 0's replacement pool"
    );
    assert!(slot_pools[0].contains(&TargetRef::Player(P2)));
    assert!(
        slot_pools[1].contains(&TargetRef::Object(b.p1_land_2)),
        "P1's second land must still be offered when P1 can be kept unchanged"
    );
    assert!(slot_pools[1].contains(&TargetRef::Object(b.p2_land_1)));

    // Cross-slot checks still reject inconsistent selections while P1 has hexproof:
    // changing to P2 while keeping P1's land makes the unchanged land illegal.
    let keep_err = b
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P2)), None],
        })
        .expect_err("changing to P2 while keeping P1's land must be illegal");
    assert!(
        keep_err.to_string().contains("unchanged target illegal"),
        "expected unchanged-target legality error, got: {keep_err}"
    );
    // Keeping hexproof P1 while picking P2's land is illegal for the edited selection.
    let mismatch_err = b
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(b.p2_land_1))],
        })
        .expect_err("keeping P1 while choosing P2's land must be illegal");
    assert!(
        mismatch_err
            .to_string()
            .contains("illegal for the edited selection"),
        "expected changed-dependent legality error, got: {mismatch_err}"
    );

    // Keeping hexproof P1 and switching to P1's second land is legal (CR 115.7d).
    b.runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(b.p1_land_2))],
        })
        .expect("keeping hexproof P1 while choosing P1's second land must be legal");

    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_2)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p2_land_2), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 22, 20]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 0, 0]);
}

/// CR 707.10c + CR 115.7d + CR 702.11c + CR 608.2b: Twincast sibling path for
/// the Blossoming Calm hexproof regression — P1 is absent from slot 0's
/// replacement alternatives, keeping P1 at slot 0 offers P1's second land at
/// slot 1 (excluding P2's lands), and both the copy and original Kroog destroy
/// P1's lands while leaving P1's post-Calm life total and creatures untouched.
#[test]
fn twincast_fall_of_kroog_hexproof_opponent_keep_opponent_change_land_legal() {
    let mut b = setup_board();
    resolve_blossoming_calm(&mut b);

    b.runner.cast(b.twincast).target_objects(&[b.fall]).commit();
    let mut events = drive_to_retarget_prompt(&mut b.runner);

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
    assert!(target_slots[0].can_keep);
    assert!(*can_keep_rest);
    assert!(
        !target_slots[0]
            .legal_alternatives
            .contains(&TargetRef::Player(P1)),
        "hexproof P1 must be absent from slot 0's replacement alternatives"
    );
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Player(P2)));

    // Keep hexproof P1 at slot 0.
    events.extend(
        b.runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("keeping hexproof P1 at slot 0 must be legal")
            .events,
    );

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
    assert!(
        target_slots[1]
            .legal_alternatives
            .contains(&TargetRef::Object(b.p1_land_2)),
        "P1's second land must be offered at slot 1 after keeping hexproof P1"
    );
    assert!(!target_slots[1]
        .legal_alternatives
        .contains(&TargetRef::Object(b.p2_land_1)));

    let before_final_choice = events.len();
    events.extend(
        b.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(b.p1_land_2)),
            })
            .expect("choosing P1's second land at slot 1 must be legal")
            .events,
    );

    let copy_id = find_twincast_copy_id(&b.runner, b.fall);
    // CR 707.10c + CR 115.9b: Only final targets count, including the present but illegal P1.
    assert!(!events[..before_final_choice]
        .iter()
        .any(|e| matches!(e, GameEvent::BecomesTarget { source_id, .. } if *source_id == copy_id)));
    let targets: Vec<_> = events[before_final_choice..]
        .iter()
        .filter_map(|e| match e {
            GameEvent::BecomesTarget {
                source_id, target, ..
            } if *source_id == copy_id => Some(target.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        targets,
        [TargetRef::Player(P1), TargetRef::Object(b.p1_land_2)]
    );
    assert_eq!(
        stack_targets(&b.runner, copy_id),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_2)]
    );
    assert_eq!(
        stack_targets(&b.runner, b.fall),
        vec![TargetRef::Player(P1), TargetRef::Object(b.p1_land_1)]
    );

    resolve_stack(&mut b.runner);

    assert_eq!(zone_of(&b.runner, b.p1_land_1), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p1_land_2), Zone::Graveyard);
    assert_eq!(zone_of(&b.runner, b.p2_land_1), Zone::Battlefield);
    assert_eq!(zone_of(&b.runner, b.p2_land_2), Zone::Battlefield);
    assert_eq!(lives(&b.runner), vec![20, 22, 20]);
    assert_eq!(creature_damages(&b.runner, &b.creatures), [0, 0, 0]);
}

/// CR 115.7d + CR 115.7e: printed ownership-dependent sibling witness
/// (Memory's Journey — "Target player shuffles up to three target cards from
/// their graveyard into their library.", `FilterProp::Owned` with
/// `ControllerRef::DeclaredPlayer`). Redirect widens the graveyard-card pool to
/// every candidate player's graveyard, rejects keeping or picking P1's card
/// after changing the player to P2, and accepts a coordinated retarget to P2 +
/// P2's graveyard card.
#[test]
fn redirect_memorys_journey_owned_graveyard_targets_follow_retargeted_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let p1_gy_1 = scenario
        .add_creature_to_graveyard(P1, "P1 Grave Card 1", 1, 1)
        .id();
    let p1_gy_2 = scenario
        .add_creature_to_graveyard(P1, "P1 Grave Card 2", 1, 1)
        .id();
    let p2_gy_1 = scenario
        .add_creature_to_graveyard(P2, "P2 Grave Card 1", 1, 1)
        .id();
    let p2_gy_2 = scenario
        .add_creature_to_graveyard(P2, "P2 Grave Card 2", 1, 1)
        .id();

    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Memory's Journey", true, MEMORY_JOURNEY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P0, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    runner
        .cast(journey)
        .target_players(&[P1])
        .target_objects(&[p1_gy_1])
        .commit();

    assert_eq!(
        stack_targets(&runner, journey),
        vec![TargetRef::Player(P1), TargetRef::Object(p1_gy_1)]
    );

    runner.cast(redirect).target_objects(&[journey]).commit();
    drive_to_retarget_prompt(&mut runner);

    let WaitingFor::RetargetChoice { slot_pools, .. } = &runner.state().waiting_for else {
        panic!("expected RetargetChoice");
    };
    assert_eq!(slot_pools.len(), 2);
    assert!(slot_pools[0].contains(&TargetRef::Player(P2)));
    assert!(slot_pools[1].contains(&TargetRef::Object(p1_gy_1)));
    assert!(slot_pools[1].contains(&TargetRef::Object(p1_gy_2)));
    assert!(slot_pools[1].contains(&TargetRef::Object(p2_gy_1)));
    assert!(slot_pools[1].contains(&TargetRef::Object(p2_gy_2)));

    let keep_err = runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P2)), None],
        })
        .expect_err("changing player to P2 while keeping P1's graveyard card must be illegal");
    assert!(
        keep_err.to_string().contains("unchanged target illegal"),
        "expected unchanged-target legality error, got: {keep_err}"
    );

    let mismatch_err = runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(p1_gy_2)),
            ],
        })
        .expect_err("changing to P2 and a distinct P1 graveyard card must be illegal");
    assert!(
        mismatch_err
            .to_string()
            .contains("illegal for the edited selection"),
        "expected changed-dependent legality error, got: {mismatch_err}"
    );

    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(p2_gy_1)),
            ],
        })
        .expect("coordinated change to P2 and P2's graveyard card must be legal");

    assert_eq!(
        stack_targets(&runner, journey),
        vec![TargetRef::Player(P2), TargetRef::Object(p2_gy_1)]
    );

    resolve_stack(&mut runner);

    assert_eq!(zone_of(&runner, p2_gy_1), Zone::Library);
    assert_eq!(zone_of(&runner, p2_gy_2), Zone::Graveyard);
    assert_eq!(zone_of(&runner, p1_gy_1), Zone::Graveyard);
    assert_eq!(zone_of(&runner, p1_gy_2), Zone::Graveyard);
}
