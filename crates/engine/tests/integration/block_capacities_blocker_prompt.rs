//! `WaitingFor::DeclareBlockers.block_capacities` (CR 509.1a + CR 101.1) — the
//! prompt's per-blocker block-limit projection. Mirrors
//! `must_be_blocked_blocker_prompt.rs`'s driving helpers.
//!
//! Oracle text verified verbatim against `data/mtgjson/AtomicCards.json`:
//! Foriysian Brigade ("This creature can block an additional creature each
//! combat."), Palace Guard ("This creature can block any number of
//! creatures."), and High Ground ("Each creature you control can block an
//! additional creature each combat.").

use engine::database::CardDatabase;
use engine::game::combat::{
    block_draft_rooms, refresh_combat_declaration_waiting_for, validate_blockers_for_player,
    AttackTarget,
};
use engine::game::engine::apply;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::{rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::PtValue;
use engine::types::actions::{DebugAction, GameAction};
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::game_state::{
    AutoPassRequest, FirstPass, GameState, PersistedGameState, PersistedRestoreFinalization,
    TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionAvailability, InteractionId, InteractionReasonCode, InteractionSessionId,
    ViewerInteraction,
};
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;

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

#[test]
fn deferred_printed_face_restore_reissues_nonempty_blocker_rooms() {
    let high_ground = CardFace {
        name: "High Ground".into(),
        mana_cost: ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        },
        card_type: CardType {
            core_types: vec![CoreType::Enchantment],
            ..Default::default()
        },
        oracle_text: Some(HIGH_GROUND.into()),
        static_abilities: parse_oracle_text(
            HIGH_GROUND,
            "High Ground",
            &[],
            &["Enchantment".into()],
            &[],
        )
        .statics,
        scryfall_oracle_id: Some("b59053d5-b5f2-44aa-a29c-7f3908d86577".into()),
        ..Default::default()
    };
    let bears = CardFace {
        name: "Grizzly Bears".into(),
        mana_cost: ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        },
        card_type: CardType {
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Bear".into()],
            ..Default::default()
        },
        power: Some(PtValue::Fixed(2)),
        toughness: Some(PtValue::Fixed(2)),
        oracle_text: Some(String::new()),
        scryfall_oracle_id: Some("14c8f55d-d177-4c25-a931-ebeb9e6062a0".into()),
        ..Default::default()
    };
    let db = CardDatabase::from_json_str(
        &json!({ "high ground": high_ground, "grizzly bears": bears }).to_string(),
    )
    .unwrap();

    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers = [
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db),
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db),
    ];
    let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, &db);
    scenario.add_real_card(P1, "High Ground", Zone::Battlefield, &db);

    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|&id| (id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .unwrap();
    drive_to_declare_blockers(&mut runner);
    let published_capacities = block_capacities(&runner);
    let published_rooms = block_draft_rooms_published(&runner);
    assert_eq!(published_capacities, HashMap::from([(blocker, Some(2))]));
    assert_eq!(published_rooms, HashMap::from([(blocker, vec![2, 1])]));

    let save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_str::<PersistedGameState>(&save)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            refresh_combat_declaration_waiting_for(state);
            let WaitingFor::DeclareBlockers {
                block_capacities,
                block_draft_rooms,
                ..
            } = &state.waiting_for
            else {
                panic!("expected the blocker prompt after the pre-layer refresh");
            };
            assert_eq!(block_capacities[&blocker], Some(1));
            assert_eq!(
                block_draft_rooms[&blocker].as_slice(),
                &[1],
                "the refresh before layers settle loses High Ground's extra room"
            );
            Ok(())
        })
        .unwrap();

    let mut restored = GameRunner::from_state(restored);
    assert_eq!(block_draft_rooms_published(&restored), published_rooms);
    assert_eq!(block_capacities(&restored), published_capacities);
    restored
        .declare_blockers(&attackers.map(|attacker| (blocker, attacker)))
        .expect("High Ground allows the restored two-attacker block");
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

/// The ids of the decisions `viewer` may answer, as the viewer's filtered projection publishes
/// them.
fn published_interaction_ids(runner: &GameRunner, viewer: PlayerId) -> Vec<InteractionId> {
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer).interaction_ids
}

fn hand_of(runner: &GameRunner, seat: PlayerId) -> Vec<ObjectId> {
    runner.state().players[seat.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

/// CR 509.1 + CR 402.3: a hand reorder is a display preference that leaves the declaration
/// standing, so the blocking seat's decision keeps its id whichever seat reorders. A partial
/// block staged against the prompt therefore survives it.
#[test]
fn a_hand_reorder_at_the_blocker_prompt_keeps_the_decision_id_for_either_seat() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let juggernaut = scenario.add_creature(P0, "Juggernaut", 5, 3).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    for seat in [P0, P1] {
        scenario.add_card_to_hand(seat, "Plains");
        scenario.add_card_to_hand(seat, "Island");
    }
    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(juggernaut, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("reorder-keeps-id".to_string()),
    )
    .expect("the session binds");

    let ids = published_interaction_ids(&runner, P1);
    assert!(!ids.is_empty(), "the blocking seat is offered a decision");
    let prompt = runner.state().waiting_for.clone();

    for seat in [P1, P0] {
        let mut reversed = hand_of(&runner, seat);
        reversed.reverse();
        assert_ne!(
            reversed,
            hand_of(&runner, seat),
            "the reorder changes the order"
        );
        apply(
            runner.state_mut(),
            seat,
            GameAction::ReorderHand {
                order: reversed.clone(),
            },
        )
        .expect("a hand reorder is accepted at the blocker prompt, whichever seat makes it");
        assert_eq!(
            hand_of(&runner, seat),
            reversed,
            "the reorder was applied to seat {}'s hand",
            seat.0
        );
        assert_eq!(
            runner.state().waiting_for,
            prompt,
            "a hand reorder returns the same prompt"
        );
        assert_eq!(
            published_interaction_ids(&runner, P1),
            ids,
            "the blocking seat's decision id survives a reorder by seat {}",
            seat.0
        );
    }

    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears, juggernaut)],
        })
        .expect("the declaration stays answerable after both reorders");
}

/// The decision's id is published outside the bounded opportunity list: a board big enough that
/// the viewer projection drops or stubs its opportunities still carries it, so a client that has
/// staged a partial block can tell a restored decision from the one it discarded.
#[test]
fn a_large_blocker_board_still_publishes_the_decision_id() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<ObjectId> = (0..120)
        .map(|n| {
            scenario
                .add_creature(P0, &format!("Warrior {n}"), 1, 1)
                .id()
        })
        .collect();
    for n in 0..120 {
        scenario.add_creature(P1, &format!("Blocker {n}"), 1, 1);
    }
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
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("large-board".to_string()),
    )
    .expect("the session binds");

    let slot_ids: Vec<InteractionId> = runner
        .state()
        .active_interaction_slots
        .iter()
        .map(|slot| slot.interaction_id.clone())
        .collect();
    assert_eq!(slot_ids.len(), 1, "one decision is open");
    assert_eq!(
        published_interaction_ids(&runner, P1),
        slot_ids,
        "the viewer is told which decision this is, however the opportunities were bounded"
    );
}

/// An approved takeback restores an earlier state, and the server binds that state to a
/// fresh interaction session (`bind_fresh_interaction_session`, a `rewind-` namespace). The
/// restored blocker prompt is byte-equal to the one it replaced, yet its decision id is new, so
/// a draft staged against the discarded decision cannot be mistaken for the restored one.
#[test]
fn a_restored_blocker_prompt_is_a_new_decision_even_though_the_prompt_is_equal() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let juggernaut = scenario.add_creature(P0, "Juggernaut", 5, 3).id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(juggernaut, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("before-takeback".to_string()),
    )
    .expect("the session binds");
    let discarded = published_interaction_ids(&runner, P1);
    assert!(
        !discarded.is_empty(),
        "the blocking seat is offered a decision"
    );

    let mut restored = runner.state().clone();
    bind_interaction_authority(
        &mut restored,
        InteractionSessionId("rewind-0000000000000001".to_string()),
    )
    .expect("the takeback's fresh session binds");

    assert_eq!(
        restored.waiting_for,
        runner.state().waiting_for,
        "the restored prompt is byte-equal to the discarded one"
    );
    let filtered = filter_state_for_viewer(&restored, P1);
    let republished = derive_viewer_interaction(&restored, &filtered, P1).interaction_ids;
    assert!(!republished.is_empty());
    assert_ne!(
        republished, discarded,
        "the restored decision carries a new id the moment it is published"
    );
}

fn viewer_interaction(state: &GameState, viewer: PlayerId) -> ViewerInteraction {
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer)
}

/// `attackers` seat-0 creatures attack seat 1, which holds `blockers` creatures that may each block
/// any of them: the blocker prompt for seat 1, reached through production play. Secure the Wastes
/// ("Create X 1/1 white Warrior creature tokens.") makes boards this size.
fn blocker_board(attackers: usize, blockers: usize, session: &str) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attacking: Vec<ObjectId> = (0..attackers)
        .map(|n| {
            scenario
                .add_creature(P0, &format!("Warrior {n}"), 1, 1)
                .id()
        })
        .collect();
    for n in 0..blockers {
        scenario.add_creature(P1, &format!("Warrior {n}"), 1, 1);
    }
    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attacking
                .iter()
                .map(|id| (*id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId(session.to_string()),
    )
    .expect("the session binds");
    runner
}

const TAKEBACK_FIXTURES_VAR: &str = "PHASE_UPDATE_BLOCKER_TAKEBACK_FIXTURES";

fn takeback_fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("client")
        .join("src")
        .join("test-fixtures")
        .join("combined-budget-blocker-takeback")
        .join(name)
}

/// The viewer fragment the client reads, written to a committed fixture the client's takeback test
/// mounts and compared byte for byte here, so that test cannot drift from what the engine emits.
/// Regenerate after an intended change with `PHASE_UPDATE_BLOCKER_TAKEBACK_FIXTURES=1`.
fn check_takeback_fixture(name: &str, scenario: &str, interaction: &ViewerInteraction) {
    let value = json!({
        "scenario": scenario,
        "viewer": 1,
        "viewerInteraction": serde_json::to_value(interaction).expect("serializes"),
    });
    let actual = format!(
        "{}\n",
        serde_json::to_string_pretty(&value).expect("serializes")
    );
    let path = takeback_fixture_path(name);
    if std::env::var_os(TAKEBACK_FIXTURES_VAR).is_some() {
        std::fs::write(&path, &actual).expect("fixture is written");
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert_eq!(
        committed, actual,
        "{name} drifted from the engine's real projection (regenerate with {TAKEBACK_FIXTURES_VAR}=1)"
    );
}

/// The viewer projection of a blocker declaration (CR 509.1) whose combined payload overflows
/// the aggregate budget, before and after a restore. The test models the approved server
/// takeback at the engine boundary by binding a fresh session to the earlier state. The
/// takeback tests cover the approval ledger. 87 attackers and 107 blockers (Secure the Wastes
/// twice) publish one blocker opportunity within its own bound (9,999 entries). The submitter
/// list and the opportunity entry take the whole viewer payload past its 10,000-entry cap, so the
/// engine drops every opportunity. The prompt is still open, and the restored one is equal to the
/// discarded one; the only thing that tells a client they are different decisions is the
/// standalone decision id, which the projection must still publish, changed.
#[test]
fn the_combined_budget_blocker_projection_publishes_a_new_id_on_the_restored_equal_prompt() {
    // One attacker fewer is 9,889 entries and fits: the opportunity is published whole.
    let fits = blocker_board(86, 107, "overflow-fits");
    let fits_view = viewer_interaction(fits.state(), P1);
    assert!(
        !fits_view.opportunities.is_empty(),
        "86 attackers against 107 blockers stays inside the viewer budget"
    );

    let runner = blocker_board(87, 107, "overflow-before-takeback");
    let discarded = viewer_interaction(runner.state(), P1);
    assert!(
        discarded.opportunities.is_empty(),
        "the combined budget empties an opportunity that was valid on its own"
    );
    assert_eq!(
        discarded.availability,
        InteractionAvailability::Unsupported {
            reason: InteractionReasonCode::PayloadTooLarge
        },
        "the overflow is the combined budget, not a stub for one oversized opportunity"
    );
    assert_eq!(
        discarded.interaction_ids.len(),
        1,
        "the standalone id is published although the list is empty"
    );

    // The approved takeback: the server restores the earlier state under a fresh session.
    let mut restored_state = runner.state().clone();
    bind_interaction_authority(
        &mut restored_state,
        InteractionSessionId("rewind-0000000000000001".to_string()),
    )
    .expect("the takeback's fresh session binds");
    assert_eq!(
        restored_state.waiting_for,
        runner.state().waiting_for,
        "the restored prompt is equal to the discarded one"
    );
    let restored = viewer_interaction(&restored_state, P1);
    assert!(
        restored.opportunities.is_empty(),
        "the restored snapshot overflows the same way"
    );
    assert_eq!(restored.interaction_ids.len(), 1);
    assert_ne!(
        restored.interaction_ids, discarded.interaction_ids,
        "the restored decision carries a changed id in the same snapshot"
    );

    check_takeback_fixture(
        "discarded.json",
        "87 Warriors attack 107 Warriors: the blocker prompt before the takeback, opportunities emptied by the combined budget",
        &discarded,
    );
    check_takeback_fixture(
        "restored.json",
        "the same prompt restored by an approved takeback under a fresh session",
        &restored,
    );
}

/// CR 509.1 + CR 508.1: arming Pass turn while the blocker prompt is open installs a standing
/// preference and returns the same prompt (an optional block is never pre-declined), so the
/// decision keeps its id and a block staged against it survives. Completing the declaration is a
/// new decision and rotates it.
#[test]
fn arming_pass_turn_at_the_blocker_prompt_keeps_the_decision_id() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let juggernaut = scenario.add_creature(P0, "Juggernaut", 5, 3).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(juggernaut, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-keeps-id".to_string()),
    )
    .expect("the session binds");
    let ids = published_interaction_ids(&runner, P1);
    assert!(!ids.is_empty(), "the blocking seat is offered a decision");
    let prompt = runner.state().waiting_for.clone();

    apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::Unconditional,
            },
        },
    )
    .expect("Pass turn is accepted at the blocker prompt");
    assert_eq!(
        runner.state().waiting_for,
        prompt,
        "arming Pass turn leaves the same blocker declaration open"
    );
    assert_eq!(
        published_interaction_ids(&runner, P1),
        ids,
        "the declaration is the same decision, so it keeps its id"
    );

    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears, juggernaut)],
        })
        .expect("the staged block is still a legal declaration");
    let live: Vec<InteractionId> = runner
        .state()
        .active_interaction_slots
        .iter()
        .map(|slot| slot.interaction_id.clone())
        .collect();
    assert!(
        !live.is_empty() && live.iter().all(|id| !ids.contains(id)),
        "a completed declaration is a new decision under new ids"
    );
}

/// CR 104.3b + CR 704.5a: a standing-preference install at the blocker prompt is `Preserve` only
/// while the same declaration is still open once the boundary settles. A pending loss reconciled
/// at that boundary ends the game before the auto-pass loop runs, so the loop reports nothing
/// advanced; the old blocker slot must not be reinstalled over the game-over wait.
#[test]
fn arming_pass_turn_cannot_keep_the_blocker_decision_when_the_game_ends_at_the_boundary() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let juggernaut = scenario.add_creature(P0, "Juggernaut", 5, 3).id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    drive_to_declare_attackers(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(juggernaut, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("declaring attackers should succeed");
    drive_to_declare_blockers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-game-ends".to_string()),
    )
    .expect("the session binds");
    let ids = published_interaction_ids(&runner, P1);
    assert!(!ids.is_empty(), "the blocking seat is offered a decision");

    // The attacking seat is at 0 life: its loss is reconciled at the next action boundary.
    runner.state_mut().players[P0.0 as usize].life = 0;
    apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::Unconditional,
            },
        },
    )
    .expect("Pass turn is accepted at the blocker prompt");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "the pending loss ends the game at the boundary: {:?}",
        runner.state().waiting_for
    );
    let live: Vec<InteractionId> = runner
        .state()
        .active_interaction_slots
        .iter()
        .map(|slot| slot.interaction_id.clone())
        .collect();
    assert!(
        live.iter().all(|id| !ids.contains(id)),
        "the discarded blocker decision's id is not reinstalled over the new wait"
    );
}
