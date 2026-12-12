//! `WaitingFor::DeclareBlockers.block_capacities` (CR 509.1a + CR 101.1) — the
//! prompt's per-blocker block-limit projection. Mirrors
//! `must_be_blocked_blocker_prompt.rs`'s driving helpers.
//!
//! Oracle text verified verbatim against `data/mtgjson/AtomicCards.json`:
//! Foriysian Brigade ("This creature can block an additional creature each
//! combat."), Palace Guard ("This creature can block any number of
//! creatures."), and High Ground ("Each creature you control can block an
//! additional creature each combat.").

use engine::game::combat::{block_draft_rooms, validate_blockers_for_player, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{DebugAction, GameAction};
use engine::types::game_state::{PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use std::collections::HashMap;

const P2: PlayerId = PlayerId(2);

const FORIYSIAN_BRIGADE: &str = "This creature can block an additional creature each combat.";
const PALACE_GUARD: &str = "This creature can block any number of creatures.";
const HIGH_GROUND: &str = "Each creature you control can block an additional creature each combat.";
const TAUNTING_ELF: &str = "All creatures able to block this creature do so.";

fn drive_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority should reach declare attackers");
            }
            ref other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

fn drive_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority should reach declare blockers");
            }
            ref other => panic!("expected priority or declare blockers, got {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

/// Read `block_capacities` off the current `DeclareBlockers` prompt.
fn block_capacities(runner: &GameRunner) -> HashMap<ObjectId, Option<u32>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            block_capacities, ..
        } => block_capacities.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// Read `block_draft_rooms` off the current `DeclareBlockers` prompt.
fn block_draft_rooms_published(runner: &GameRunner) -> HashMap<ObjectId, Vec<u32>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            block_draft_rooms, ..
        } => block_draft_rooms.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// Read `valid_block_targets` off the current `DeclareBlockers` prompt.
fn valid_block_targets(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } => valid_block_targets.clone(),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// The prompt publishes each able blocker's capacity, matching what the
/// declaration validator itself enforces.
#[test]
fn prompt_publishes_each_blockers_capacity() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Insect", 1, 1).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    let guard = scenario
        .add_creature_from_oracle(P1, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);

    let capacities = block_capacities(&runner);
    assert_eq!(
        capacities,
        HashMap::from([(brigade, Some(2)), (guard, None), (bear, Some(1)),]),
        "each able blocker's published capacity matches its ExtraBlockers grant"
    );

    assert_eq!(
        block_draft_rooms_published(&runner),
        HashMap::from([
            (brigade, vec![2, 1]),
            (guard, vec![3, 2, 1]),
            (bear, vec![1]),
        ]),
        "the prompt publishes each able blocker's draft rooms over the three offered attackers"
    );

    let valid = valid_block_targets(&runner);
    let mut capacity_keys: Vec<_> = capacities.keys().copied().collect();
    capacity_keys.sort();
    let mut valid_keys: Vec<_> = valid.keys().copied().collect();
    valid_keys.sort();
    assert_eq!(
        capacity_keys, valid_keys,
        "reach guard: block_capacities is keyed by every able blocker, same as valid_block_targets"
    );

    let s = runner.state();
    assert!(
        validate_blockers_for_player(s, P1, &[(brigade, attackers[0]), (brigade, attackers[1])])
            .is_ok(),
        "Brigade blocking 2 is within its published capacity"
    );
    assert!(
        validate_blockers_for_player(
            s,
            P1,
            &[
                (brigade, attackers[0]),
                (brigade, attackers[1]),
                (brigade, attackers[2])
            ]
        )
        .is_err(),
        "Brigade blocking 3 exceeds its published capacity"
    );
    assert!(
        validate_blockers_for_player(
            s,
            P1,
            &[
                (guard, attackers[0]),
                (guard, attackers[1]),
                (guard, attackers[2])
            ]
        )
        .is_ok(),
        "Guard's published None capacity means any number"
    );
    assert!(
        validate_blockers_for_player(s, P1, &[(bear, attackers[0]), (bear, attackers[1])]).is_err(),
        "Bear's published Some(1) capacity means only one attacker"
    );
}

/// A mid-prompt debug refresh (producer:
/// `combat.rs::refresh_combat_declaration_waiting_for`) recomputes the map:
/// a blocker that can no longer block loses its key (its static ability is
/// still active — only the constraint surface changed), and unaffected
/// blockers keep their published capacity.
#[test]
fn mid_prompt_refresh_recomputes_it() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Insect", 1, 1).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    let guard = scenario
        .add_creature_from_oracle(P1, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);

    let before = block_capacities(&runner);
    assert_eq!(
        before.get(&brigade),
        Some(&Some(2)),
        "reach guard: Brigade starts published"
    );
    assert_eq!(before.get(&guard), Some(&None));
    assert_eq!(before.get(&bear), Some(&Some(1)));

    runner.state_mut().debug_mode = true;
    runner
        .act(GameAction::Debug(DebugAction::SetTapped {
            object_id: brigade,
            tapped: true,
        }))
        .expect("debug SetTapped should refresh the blocker prompt");

    let after = block_capacities(&runner);
    assert!(
        !after.contains_key(&brigade),
        "the tapped Brigade can no longer block, so its key is gone, even though its static is unaffected"
    );
    assert_eq!(
        after.get(&guard),
        Some(&None),
        "Guard's capacity is unaffected"
    );
    assert_eq!(
        after.get(&bear),
        Some(&Some(1)),
        "Bear's capacity is unaffected"
    );
}

/// High Ground's own ruling: "High Ground's effect is cumulative. If you have
/// a creature that can already block an additional creature, now it can
/// block three creatures." With Foriysian Brigade's own grant plus High
/// Ground's group grant, the Brigade's published capacity is 3 (1 base + 1 +
/// 1), not 2 (highest-wins would stop at the higher single grant).
#[test]
fn high_ground_stacks_cumulatively_with_a_creatures_own_grant() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_creature(P0, "Insect", 1, 1).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    scenario.add_enchantment_from_oracle(P1, "High Ground", HIGH_GROUND);

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);

    let capacities = block_capacities(&runner);
    assert_eq!(
        capacities.get(&brigade),
        Some(&Some(3)),
        "Brigade's own grant and High Ground's group grant are cumulative, not highest-wins"
    );

    let s = runner.state();
    assert!(
        validate_blockers_for_player(
            s,
            P1,
            &[
                (brigade, attackers[0]),
                (brigade, attackers[1]),
                (brigade, attackers[2])
            ]
        )
        .is_ok(),
        "Brigade blocking 3 attackers is within its published cumulative capacity"
    );
    assert!(
        validate_blockers_for_player(
            s,
            P1,
            &[
                (brigade, attackers[0]),
                (brigade, attackers[1]),
                (brigade, attackers[2]),
                (brigade, attackers[3])
            ]
        )
        .is_err(),
        "Brigade blocking 4 attackers exceeds its published cumulative capacity"
    );
}

/// The rooms table for one published capacity: entry `n` is how many more
/// attackers the blocker may take once it already holds `n` direct edges.
#[test]
fn block_draft_rooms_table() {
    let cases: [(Option<u32>, u32, Vec<u32>); 9] = [
        (Some(1), 3, vec![1]),
        (Some(2), 3, vec![2, 1]),
        (Some(3), 3, vec![3, 2, 1]),
        (Some(5), 3, vec![3, 2, 1]),
        (None, 3, vec![3, 2, 1]),
        (None, 0, vec![]),
        (Some(2), 0, vec![]),
        (Some(0), 3, vec![]),
        (Some(2), 1, vec![1]),
    ];
    for (capacity, candidates, expected) in cases {
        assert_eq!(
            block_draft_rooms(capacity, candidates),
            expected,
            "capacity {capacity:?} over {candidates} offered attackers"
        );
    }
}

/// Palace Guard, Foriysian Brigade and an ordinary Grizzly Bears: the rooms
/// the draft is offered allow exactly the declarations the validator accepts,
/// for every count of attackers a blocker could be given.
#[test]
fn rooms_agree_with_the_declaration_validator() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    let guard = scenario
        .add_creature_from_oracle(P1, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);

    let published = block_draft_rooms_published(&runner);
    for (blocker, expected) in [
        (bear, vec![1]),
        (brigade, vec![2, 1]),
        (guard, vec![3, 2, 1]),
    ] {
        let rooms = published[&blocker].clone();
        assert_eq!(rooms, expected, "published rooms for {blocker:?}");
        for count in 1..=attackers.len() {
            let declared: Vec<_> = attackers[..count].iter().map(|&a| (blocker, a)).collect();
            let accepted = validate_blockers_for_player(runner.state(), P1, &declared).is_ok();
            assert_eq!(
                accepted,
                count <= rooms.len(),
                "{blocker:?} blocking {count} attackers: the validator and the offered rooms must agree"
            );
        }
    }
}

/// One defender's prompt: the published capacities and, per offered blocker, the rooms.
type SeatPrompt = (HashMap<ObjectId, Option<u32>>, Vec<(ObjectId, Vec<u32>)>);

/// Three seats: P0 attacks P1 with two creatures and P2 with three. Each
/// defender's own prompt publishes only its own blockers' capacities over
/// only the attackers aimed at that seat, and the rooms follow.
#[test]
fn each_defender_seat_is_offered_its_own_rooms() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let at_p1: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let at_p2: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    let guard = scenario
        .add_creature_from_oracle(P2, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let bear = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    let attacks = at_p1
        .iter()
        .map(|id| (*id, AttackTarget::Player(P1)))
        .chain(at_p2.iter().map(|id| (*id, AttackTarget::Player(P2))))
        .collect();
    runner
        .act(GameAction::DeclareAttackers {
            attacks,
            bands: vec![],
        })
        .expect("declaring attackers should succeed");

    let mut seen: HashMap<PlayerId, SeatPrompt> = HashMap::new();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers {
                player,
                block_capacities,
                block_draft_rooms,
                ..
            } => {
                let rooms = block_draft_rooms.into_iter().collect();
                seen.insert(player, (block_capacities, rooms));
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declaring no blockers must succeed");
            }
            WaitingFor::Priority { .. } => {
                if seen.len() == 2 {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }

    let (p1_capacities, p1_rooms) = &seen[&P1];
    assert_eq!(*p1_capacities, HashMap::from([(brigade, Some(2))]));
    assert_eq!(*p1_rooms, vec![(brigade, vec![2, 1])]);

    let (p2_capacities, p2_rooms) = &seen[&P2];
    assert_eq!(
        *p2_capacities,
        HashMap::from([(guard, None), (bear, Some(1))])
    );
    let mut p2_rooms = p2_rooms.clone();
    p2_rooms.sort();
    let mut expected = vec![(guard, vec![3, 2, 1]), (bear, vec![1])];
    expected.sort();
    assert_eq!(p2_rooms, expected);
}

/// A blocker prompt parked before `block_capacities` existed (neither map) or
/// before `block_draft_rooms` existed (capacities only, a protocol-88 save)
/// restores with an empty map. Every restore path reissues every blocker's
/// capacity and rooms, so the offered rooms do not collapse to "no additions"
/// for the Brigade and Guard.
#[test]
fn a_legacy_parked_blocker_prompt_is_reissued_on_restore() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let brigade = scenario
        .add_creature_from_oracle(P1, "Foriysian Brigade", 2, 4, FORIYSIAN_BRIGADE)
        .id();
    let guard = scenario
        .add_creature_from_oracle(P1, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    let published = block_capacities(&runner);
    assert_eq!(
        published,
        HashMap::from([(brigade, Some(2)), (guard, None), (bear, Some(1))]),
        "reach guard: the live prompt publishes all three capacity rows"
    );
    let published_rooms = block_draft_rooms_published(&runner);
    assert_eq!(
        published_rooms,
        HashMap::from([
            (brigade, vec![2, 1]),
            (guard, vec![3, 2, 1]),
            (bear, vec![1]),
        ]),
        "reach guard: the live prompt publishes all three room rows"
    );

    for (case, removed) in [
        (
            "saved before capacities existed",
            &["block_capacities", "block_draft_rooms"][..],
        ),
        (
            "saved after capacities, before rooms (protocol 88)",
            &["block_draft_rooms"][..],
        ),
    ] {
        let mut save =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        for field in removed {
            assert!(
                save["state"]["waiting_for"]["data"]
                    .as_object_mut()
                    .unwrap()
                    .remove(*field)
                    .is_some(),
                "{case}: the live save carries {field}"
            );
        }
        let legacy: PersistedGameState = serde_json::from_value(save).unwrap();
        let restored = GameRunner::from_state(legacy.into_game_state().unwrap());
        assert_eq!(
            block_capacities(&restored),
            published,
            "{case}: the restored prompt reissues every published capacity"
        );
        assert_eq!(
            block_draft_rooms_published(&restored),
            published_rooms,
            "{case}: the restored prompt reissues every blocker's rooms"
        );
    }
}

/// CR 509.1a + CR 509.1c: Taunting Elf ("All creatures able to block this
/// creature do so.") against an untapped Grizzly Bears. The prompt itself
/// carries the Bears' room, so a client with no other source can stage the
/// required block; the empty declaration is the illegal one, and the single
/// block the draft stages is accepted.
#[test]
fn taunting_elf_prompt_carries_the_room_for_the_required_block() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let elf = scenario
        .add_creature_from_oracle(P0, "Taunting Elf", 0, 1, TAUNTING_ELF)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(elf, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);

    assert_eq!(
        block_draft_rooms_published(&runner),
        HashMap::from([(bears, vec![1])]),
        "the prompt carries the Bears' room for the one attacker it must block"
    );
    assert!(
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![],
            })
            .is_err(),
        "an empty declaration leaves the Elf's requirement unfulfilled"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "the refused declaration leaves the prompt open"
    );
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears, elf)],
        })
        .expect("the one block the room allows is the legal declaration");
}
