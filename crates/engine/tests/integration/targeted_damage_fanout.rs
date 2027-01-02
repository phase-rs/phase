//! Runtime coverage for fixed-amount targeted fan-out damage.
//!
//! CR 115.1a + CR 115.1c + CR 115.10a: spells and activated abilities here
//! target only the first creature. "Each other" is determined at resolution.
//! CR 608.2f + CR 120.3: the chosen creature and the matching population
//! are two portions of one damage instruction, dealt simultaneously.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolution::{PublicZoneChoice, PublicZoneObject};
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);

use crate::support::shared_card_db;

const IZZET_STATICASTER_ORACLE: &str =
    "Flash (You may cast this spell any time you could cast an instant.)\nHaste\n{T}: This creature deals 1 damage to target creature and each other creature with the same name as that creature.";
const HOMING_LIGHTNING_ORACLE: &str =
    "Homing Lightning deals 4 damage to target creature and each other creature with the same name as that creature.";
const KILLER_ORACLE: &str =
    "Killer deals 3 damage to target creature and each other creature that shares a creature type with it.";
const DRALNU_ORACLE: &str =
    "If damage would be dealt to Dralnu, sacrifice that many permanents instead.\n{T}: Target instant or sorcery card in your graveyard gains flashback until end of turn. The flashback cost is equal to its mana cost. (You may cast that card from your graveyard for its flashback cost. Then exile it.)";
const AWE_STRIKE_ORACLE: &str =
    "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const REFLECT_DAMAGE_ORACLE: &str =
    "The next time a source of your choice would deal damage this turn, that damage is dealt to that source's controller instead.";
const GISELA_ORACLE: &str =
    "Flying, first strike\nIf a source would deal damage to an opponent or a permanent an opponent controls, that source deals double that damage to that player or permanent instead.\nIf a source would deal damage to you or a permanent you control, prevent half that damage, rounded up.";
const FURNACE_ORACLE: &str =
    "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const DICTATE_ORACLE: &str =
    "Flash\nIf a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const BASILISK_COLLAR_ORACLE: &str =
    "Equipped creature has deathtouch and lifelink. (Any amount of damage it deals to a creature is enough to destroy it. Damage dealt by this creature also causes you to gain that much life.)\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
const CLERIC_CLASS_ORACLE: &str =
    "(Gain the next level as a sorcery to add its ability.)\nIf you would gain life, you gain that much life plus 1 instead.\n{3}{W}: Level 2\nWhenever you gain life, put a +1/+1 counter on target creature you control.\n{4}{W}: Level 3\nWhen this Class becomes level 3, return target creature card from your graveyard to the battlefield. You gain life equal to that creature's toughness.";

fn red_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

fn target_board(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId, ObjectId) {
    let target = scenario
        .add_creature(P1, "Target Bear", 1, 10)
        .with_subtypes(vec!["Bear"])
        .id();
    let same_name = scenario
        .add_creature(P1, "Target Bear", 1, 10)
        .with_subtypes(vec!["Elf"])
        .id();
    let same_type = scenario
        .add_creature(P1, "Other Bear", 1, 10)
        .with_subtypes(vec!["Bear"])
        .id();
    let unrelated = scenario
        .add_creature(P1, "Unrelated Elf", 1, 10)
        .with_subtypes(vec!["Elf"])
        .id();
    (target, same_name, same_type, unrelated)
}

#[test]
fn homing_lightning_damages_target_and_only_same_name_creatures() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let spell = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));

    let outcome = scenario.build().cast(spell).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 4);
    assert_eq!(outcome.damage_marked(same_name), 4);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn killer_damages_target_and_only_creatures_sharing_a_type() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let spell = scenario.add_real_card(P0, "Coward", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Bear".into(), "Elf".into()];
    let outcome = runner
        .cast(spell)
        .modal_back_face(true)
        .target_object(target)
        .resolve();

    assert_eq!(outcome.damage_marked(target), 3);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(same_type), 3);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn oracle_text_killer_damages_shared_types_but_not_an_unrelated_namesake() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Killer", false, KILLER_ORACLE)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Bear".into(), "Elf".into()];
    let outcome = runner.cast(spell).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 3);
    assert_eq!(outcome.damage_marked(same_type), 3);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn izzet_staticaster_activation_targets_and_resolves_same_name_fanout() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.activate(source, 0).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 1);
    assert_eq!(outcome.damage_marked(same_name), 1);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn izzet_staticaster_hits_rooms_sharing_any_unlocked_name() {
    use engine::game::game_object::RoomDoor;
    use engine::types::card_type::CoreType;

    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 18],
    );
    for _ in 0..8 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db);
    let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
    let rooms = [(); 3].map(|()| scenario.add_real_card(P0, "Moldering Gym", Zone::Hand, db));
    let [both, gym, weight] = rooms;
    let mut runner = scenario.build();

    // CR 709.5d + CR 709.5e: cast two Gyms and unlock Weight Room on just one.
    for room in [both, gym] {
        runner
            .cast(room)
            .modal_back_face(false)
            .search_first_legal()
            .resolve();
    }
    // CR 709.5h + CR 701.62a: Weight Room triggers on unlock, including as it enters.
    let resolve_manifest = |runner: &mut GameRunner| {
        runner.advance_until_stack_empty();
        let WaitingFor::ManifestDreadChoice {
            player: P0, cards, ..
        } = &runner.state().waiting_for
        else {
            panic!("expected P0 to manifest a card for Weight Room");
        };
        assert_eq!(cards.len(), 2);
        let chosen = cards[0];
        runner
            .act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .unwrap();
        runner.advance_until_stack_empty();
        // CR 701.40a + CR 117.3b: finish the trigger before the next action.
        let state = runner.state();
        assert!(state.objects[&chosen].face_down);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    };
    runner
        .act(GameAction::UnlockRoomDoor {
            object_id: both,
            door: RoomDoor::Right,
        })
        .unwrap();
    resolve_manifest(&mut runner);
    runner.cast(weight).modal_back_face(true).resolve();
    resolve_manifest(&mut runner);

    // CR 613.1d + CR 709.5: all three are creatures, with only their unlocked names.
    for (id, name) in rooms.into_iter().zip([
        "Moldering Gym // Weight Room",
        "Moldering Gym",
        "Weight Room",
    ]) {
        let room = &runner.state().objects[&id];
        assert_eq!(room.name, name);
        assert!(room.card_types.core_types.contains(&CoreType::Creature));
    }
    // CR 201.2a + CR 120.3e: the two single-door Rooms share a name only with the fully unlocked one.
    for (target, expected) in [(both, [1, 1, 1]), (gym, [1, 1, 0]), (weight, [1, 0, 1])] {
        let mut branch = GameRunner::from_state(runner.state().clone());
        let outcome = branch.activate(source, 0).target_object(target).resolve();
        assert_eq!(
            rooms.map(|id| outcome.damage_marked(id)),
            expected,
            "target {target:?}"
        );
        // CR 608.2n + CR 117.3b: the activation has finished.
        assert!(outcome.state().stack.is_empty());
        assert_eq!(
            outcome.final_waiting_for(),
            &WaitingFor::Priority { player: P0 }
        );
    }
}

#[test]
fn oracle_text_joined_damage_aggregates_lifelink_before_cleric_class() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let collar = scenario
        .add_artifact_from_oracle(P0, "Basilisk Collar", BASILISK_COLLAR_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .id();
    scenario.add_enchantment_from_oracle(P0, "Cleric Class", CLERIC_CLASS_ORACLE);
    let (target, same_name, _, _) = target_board(&mut scenario);
    scenario.with_mana_pool(P0, red_mana(2));

    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: collar,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the printed Equip {2} ability must be activatable");
    runner.resolve_top();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Object(source)],
            })
            .expect("Equip must accept its target through the public action API");
        runner.resolve_top();
    }
    assert_eq!(
        runner.state().objects[&collar].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(source)),
        "the public Equip action must attach Basilisk Collar to Staticaster"
    );
    let outcome = runner.activate(source, 0).target_object(target).resolve();

    let life_changes: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } => Some((*player_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        life_changes,
        vec![(P0, 3)],
        "waiting={:?} events={:?}",
        runner.state().waiting_for,
        outcome.events()
    );
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            target: engine::types::ability::TargetRef::Object(object),
            amount: 1,
            ..
        } if *object == target
    )));
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            target: engine::types::ability::TargetRef::Object(object),
            amount: 1,
            ..
        } if *object == same_name
    )));
}

#[test]
fn oracle_text_joined_damage_shares_one_shot_prevention_across_fanout() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(2));

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.cast(awe_strike).target_object(source).resolve();
    let outcome = runner.activate(source, 0).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 0);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
    assert_eq!(runner.life(P0), life_before + 2);

    runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
    let second = runner.activate(source, 0).target_object(target).resolve();
    assert_eq!(second.damage_marked(target), 1);
    assert_eq!(second.damage_marked(same_name), 1);
    assert_eq!(runner.life(P0), life_before + 2);
}

/// CR 608.2f + CR 614.5 + CR 614.9: a one-opportunity redirection chosen for
/// the source covers the whole simultaneous Staticaster instruction, so both
/// portions are redirected before the shield is consumed. A later instruction
/// gets a fresh, unredirected result.
#[test]
fn oracle_text_joined_damage_shares_reflect_damage_across_fanout() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let reflect = scenario
        .add_spell_to_hand_from_oracle(P1, "Reflect Damage", true, REFLECT_DAMAGE_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    scenario.with_mana_pool(P1, red_mana(2));

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Staticaster activation must be legal");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![engine::types::ability::TargetRef::Object(target)],
        })
        .expect("Staticaster must accept its target through the public action API");
    runner
        .act(GameAction::PassPriority)
        .expect("the activating player must be able to pass priority to P1");

    let cast = runner.cast(reflect).resolve();
    let WaitingFor::DamageSourceChoice { options, .. } = cast.final_waiting_for() else {
        panic!(
            "Reflect Damage must stop at its source choice, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert!(options.contains(&source));
    runner
        .act(GameAction::ChooseDamageSource { source })
        .expect("the selected Staticaster must bind Reflect Damage");

    let stack_len = runner.state().stack.len();
    for _ in 0..24 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.len() < stack_len => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority must advance while Reflect Damage resolves");
            }
            ref other => panic!("unexpected wait state resolving Reflect Damage: {other:?}"),
        }
    }

    for _ in 0..24 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority must advance while Staticaster resolves");
    }
    assert_eq!(runner.life(P0), p0_before - 2);
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&same_name].damage_marked(Reader::Outside),
        0
    );

    runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
    let later = runner.activate(source, 0).target_object(target).resolve();
    assert_eq!(later.damage_marked(target), 1);
    assert_eq!(later.damage_marked(same_name), 1);
}

fn assert_single_hit(events: &[GameEvent], source: ObjectId, recipient: TargetRef, damage: u32) {
    let dealt: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(dealt, [(source, &recipient, damage)]);
}

fn prevention_events(events: &[GameEvent]) -> Vec<(ObjectId, &TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target, *amount)),
            _ => None,
        })
        .collect()
}

mod reflect_damage {
    use super::*;
    use engine::types::ability::TargetRef::{Object, Player};
    use engine::types::game_state::{CastPaymentMode, PersistedGameState, ReplacementChoiceKind};

    fn board() -> (GameScenario, ObjectId, [ObjectId; 2]) {
        board_with_bears([P1; 2])
    }

    fn board_with_bears(controllers: [PlayerId; 2]) -> (GameScenario, ObjectId, [ObjectId; 2]) {
        let db = shared_card_db().expect("printed card fixture");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = controllers
            .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
        let reflect = scenario.add_real_card(P1, "Reflect Damage", Zone::Hand, db);
        let mut mana = red_mana(4);
        mana.push(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
        scenario.with_mana_pool(P1, mana);
        (scenario, reflect, bears)
    }

    // CR 609.7a + CR 117.4. Choose the permanent or stack spell on resolution,
    // then pass explicitly so the scenario driver cannot answer a damage choice.
    fn reflect(runner: &mut GameRunner, spell: ObjectId, source: ObjectId) -> Vec<GameEvent> {
        assert_eq!(runner.state().stack.len(), 1);
        runner.act(GameAction::PassPriority).unwrap();
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
        let cast = runner.cast(spell).resolve();
        assert!(matches!(cast.final_waiting_for(),
            WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&source)
        ));
        runner
            .act(GameAction::ChooseDamageSource { source })
            .unwrap();
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().stack.len(), 1);
        let mut events = Vec::new();
        for player in [P0, P1] {
            assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        events
    }

    // CR 120.4b + CR 615.13 + CR 117.3b. Check the prevention event
    // independently of the life change and require completed resolution.
    fn finish_and_assert(
        mut runner: GameRunner,
        mut events: Vec<GameEvent>,
        source: ObjectId,
        bears: [ObjectId; 2],
        life: i32,
        prevented: u32,
    ) {
        // CR 616.1f. A remaining mandatory redirect may already have run.
        // Accept at most one confirmation, never a division or a second order.
        if let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::DamageBatch | ReplacementChoiceKind::Order,
            candidate_count: 1,
            candidates,
            ..
        } = &runner.state().waiting_for
        {
            assert_eq!(candidates.len(), 1);
            let redirect = &candidates[0];
            if let Some(op) = &redirect.damage {
                assert_eq!(op.destination, Some(Player(P0)));
                assert_eq!(op.rows.len(), 2);
            } else {
                assert_eq!(redirect.description, "One-shot damage replacement");
            }
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .unwrap()
                    .events,
            );
        }
        assert_eq!(runner.life(P0), life);
        let prevention = prevention_events(&events);
        if prevented == 0 {
            assert!(prevention.is_empty(), "{prevention:?}");
        } else {
            assert_eq!(prevention, [(source, &Player(P0), prevented)]);
        }
        let state = runner.state();
        for bear in bears {
            assert_eq!(state.objects[&bear].zone, Zone::Battlefield);
            assert_eq!(state.objects[&bear].damage_marked(Reader::Outside), 0);
        }
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        assert!(state.pending_replacement.is_none());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }

    fn staticaster(mut scenario: GameScenario, target: ObjectId) -> (GameRunner, ObjectId) {
        let source = scenario.add_real_card(
            P0,
            "Izzet Staticaster",
            Zone::Battlefield,
            shared_card_db().unwrap(),
        );
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner
            .act(GameAction::SelectTargets {
                targets: vec![Object(target)],
            })
            .unwrap();
        (runner, source)
    }

    fn reload_choice(runner: &mut GameRunner) {
        let prompt = runner.state().waiting_for.clone();
        let saved =
            serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
        let restored: PersistedGameState = serde_json::from_str(&saved).unwrap();
        *runner = GameRunner::from_state(restored.into_game_state().unwrap());
        assert_eq!(runner.state().waiting_for, prompt);
    }

    // CR 616.1 + CR 616.1f + CR 615.10. P1 can double either Bear's hit
    // before redirecting. Gisela rounds up once on the resulting 2, 3 or 4.
    #[test]
    fn gisela_rounds_once_after_each_order_of_staticaster_damage() {
        for (doubles, life, prevented) in [(0, 19, 1), (1, 19, 2), (2, 18, 2)] {
            let (mut scenario, spell, bears) = board();
            let gisela = scenario.add_real_card(
                P0,
                "Gisela, Blade of Goldnight",
                Zone::Battlefield,
                shared_card_db().unwrap(),
            );
            let (mut runner, source) = staticaster(scenario, bears[0]);
            let mut events = reflect(&mut runner, spell, source);
            for (i, bear) in bears.into_iter().enumerate() {
                assert_eq!(runner.life(P0), 20);
                reload_choice(&mut runner);
                let prompt = &runner.state().waiting_for;
                let WaitingFor::ReplacementChoice {
                    player: P1,
                    kind: ReplacementChoiceKind::DamageBatch,
                    candidate_count,
                    candidates,
                    ..
                } = prompt
                else {
                    panic!("expected P1 to order Gisela and Reflect Damage, got {prompt:?}");
                };
                assert_eq!(*candidate_count, 3 - i);
                assert_eq!(candidates.len(), *candidate_count);
                let redirect = candidates
                    .iter()
                    .position(|candidate| {
                        candidate
                            .damage
                            .as_ref()
                            .is_some_and(|op| op.destination == Some(Player(P0)))
                    })
                    .expect("one whole redirect to Staticaster's controller");
                let rows = &candidates[redirect].damage.as_ref().unwrap().rows;
                assert_eq!(rows.len(), 2);
                let mut index = redirect;
                for (j, id) in bears.into_iter().enumerate() {
                    let row = rows.iter().find(|row| row.recipient == Object(id)).unwrap();
                    assert_eq!(row.source, Some(source));
                    assert_eq!(row.incoming, if j < i { 2 } else { 1 });
                    if j < i {
                        continue;
                    }
                    let double = candidates.iter().position(|candidate| {
                        candidate.source_id == gisela && candidate.damage.as_ref().is_some_and(|op| {
                            matches!(op.rows.as_slice(), [hit] if hit.occurrence == row.occurrence)
                        })
                    }).expect("each undoubled Bear must have its own Gisela option");
                    if i < doubles && id == bear {
                        index = double;
                    }
                }
                events.extend(
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .unwrap()
                        .events,
                );
                if index == redirect {
                    break;
                }
            }
            finish_and_assert(runner, events, source, bears, life, prevented);
        }
    }

    // CR 614.9 + CR 615.10. A forced whole redirect brings both points
    // to P0. Armor prevents one point from that source, once.
    #[test]
    fn forced_staticaster_redirect_with_and_without_urzas_armor() {
        for (armor, life, prevented) in [(None, 18, 0), (Some("Urza's Armor"), 19, 1)] {
            let (mut scenario, spell, bears) = board();
            if let Some(name) = armor {
                scenario.add_real_card(P0, name, Zone::Battlefield, shared_card_db().unwrap());
            }
            let (mut runner, source) = staticaster(scenario, bears[0]);
            let events = reflect(&mut runner, spell, source);
            finish_and_assert(runner, events, source, bears, life, prevented);
        }
    }

    // CR 700.1 + CR 616.2 + CR 614.1a. Neither two-point hit qualifies
    // until both reach P0. Setting four to three prevents no damage.
    #[test]
    fn divine_presence_checks_the_combined_pyroclasm_damage() {
        let (mut scenario, spell, bears) = board();
        let db = shared_card_db().unwrap();
        scenario.add_real_card(P0, "Divine Presence", Zone::Battlefield, db);
        let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db);
        scenario.with_mana_pool(P0, red_mana(2));
        let mut runner = scenario.build();
        runner.cast(pyroclasm).commit();
        let events = reflect(&mut runner, spell, pyroclasm);
        finish_and_assert(runner, events, pyroclasm, bears, 17, 0);
    }

    // CR 614.9 + CR 700.1 + CR 616.2. The chosen source deals damage
    // once across both controllers. Divine Presence sees all four points.
    #[test]
    fn reflect_redirects_pyroclasm_across_both_bear_controllers() {
        let db = shared_card_db().unwrap();
        for (modifier, damage, life) in [(Some("Divine Presence"), 3, 17), (None, 4, 16)] {
            let (mut scenario, spell, bears) = board_with_bears([P0, P1]);
            if let Some(name) = modifier {
                scenario.add_real_card(P0, name, Zone::Battlefield, db);
            }
            let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db);
            scenario.with_mana_pool(P0, red_mana(2));
            let mut runner = scenario.build();
            runner.cast(pyroclasm).commit();
            let events = reflect(&mut runner, spell, pyroclasm);
            assert_single_hit(&events, pyroclasm, Player(P0), damage);
            finish_and_assert(runner, events, pyroclasm, bears, life, 0);
        }
    }

    fn choose_replacement(runner: &mut GameRunner, index: usize) -> Vec<GameEvent> {
        runner
            .act(GameAction::ChooseReplacement { index })
            .unwrap()
            .events
    }

    // CR 614.9 + CR 616.1. P1 redirects both Bear hits before changing either amount.
    fn reflect_first(
        runner: &mut GameRunner,
        spell: ObjectId,
        source: ObjectId,
        options: usize,
    ) -> Vec<GameEvent> {
        let mut events = reflect(runner, spell, source);
        crate::support::assert_legacy_replacement(
            runner.state(),
            engine::types::game_state::ReplacementChoiceKind::DamageBatch,
        );
        let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::DamageBatch,
            candidate_count,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected P1 to order Reflect Damage against doubling either Bear's hit");
        };
        assert_eq!(*candidate_count, options);
        assert_eq!(candidates.len(), options);
        let index = candidates
            .iter()
            .position(|candidate| {
                candidate
                    .damage
                    .as_ref()
                    .is_some_and(|op| op.destination == Some(Player(P0)) && op.rows.len() == 2)
            })
            .expect("redirect both hits before doubling");
        events.extend(choose_replacement(runner, index));
        events
    }

    fn reflected_order<const N: usize>(
        runner: &GameRunner,
        source: ObjectId,
        bears: [ObjectId; 2],
        incoming: u32,
        hosts: [ObjectId; N],
    ) -> [usize; N] {
        assert_eq!(runner.life(P0), 20);
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::DamageBatch,
            candidate_count,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected {N} whole-damage options for P0, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*candidate_count, N);
        assert_eq!(candidates.len(), N);
        hosts.map(|host| {
            let index = candidates.iter().position(|c| c.source_id == host).unwrap();
            let rows = &candidates[index].damage.as_ref().unwrap().rows;
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0].occurrence, rows[1].occurrence);
            for bear in bears {
                let row = rows.iter().find(|row| row.origin == Object(bear)).unwrap();
                assert_eq!(row.source, Some(source));
                assert_eq!(row.recipient, Player(P0));
                assert_eq!(row.incoming, incoming);
            }
            index
        })
    }

    // CR 700.1 + CR 614.5 + CR 616.1f. After Reflect Damage, each
    // replacement applies once to all four points: 4 → 8 → 3 or 4 → 3 → 6.
    #[test]
    fn furnace_and_divine_presence_order_once_for_redirected_pyroclasm() {
        let (mut scenario, spell, bears) = board();
        let db = shared_card_db().unwrap();
        let presence = scenario.add_real_card(P0, "Divine Presence", Zone::Battlefield, db);
        let furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db);
        scenario.with_mana_pool(P0, red_mana(2));
        let mut runner = scenario.build();
        runner.cast(pyroclasm).commit();
        let events = reflect_first(&mut runner, spell, pyroclasm, 3);
        let [double, cap] = reflected_order(&runner, pyroclasm, bears, 2, [furnace, presence]);
        for (index, damage, life) in [(double, 3, 17), (cap, 6, 14)] {
            let mut branch = GameRunner::from_state(runner.state().clone());
            let mut branch_events = events.clone();
            branch_events.extend(choose_replacement(&mut branch, index));
            assert_eq!(
                branch.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
            assert_single_hit(&branch_events, pyroclasm, Player(P0), damage);
            finish_and_assert(branch, branch_events, pyroclasm, bears, life, 0);
        }
    }

    // CR 615.10. The lone Cleric offers one optional prevention choice.
    fn answer_alchemist(
        runner: &mut GameRunner,
        alchemist: ObjectId,
        index: usize,
    ) -> Vec<GameEvent> {
        reload_choice(runner);
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::OptionalBranch,
            candidate_count: 2,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Alchemist choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].source_id, alchemist);
        assert_eq!(candidates[1].description, "Decline");
        choose_replacement(runner, index)
    }

    // CR 616.1 + CR 616.1f + CR 615.10. Alchemist must leave both origins
    // visible while P0 orders Furnace then Presence. The lone Cleric can
    // prevent one point from the resulting three.
    #[test]
    fn alchemist_preserves_both_rows_while_ordering_reflected_homing_lightning() {
        let (mut scenario, spell, bears) = board();
        let db = shared_card_db().unwrap();
        let presence = scenario.add_real_card(P0, "Divine Presence", Zone::Battlefield, db);
        let furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let alchemist = scenario.add_real_card(P0, "Battletide Alchemist", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
        scenario.with_mana_pool(P0, red_mana(4));
        let mut runner = scenario.build();
        runner.cast(bolt).target_object(bears[0]).commit();
        // Each four-point hit already qualifies for both modifiers on P1's side.
        let mut events = reflect_first(&mut runner, spell, bolt, 5);
        reload_choice(&mut runner);
        let [double, _, prevent] =
            reflected_order(&runner, bolt, bears, 4, [furnace, presence, alchemist]);

        // CR 616.1f + CR 700.1. Declining first leaves both four-point rows
        // intact. After Furnace, Presence is mandatory and caps the total once.
        let mut branch = GameRunner::from_state(runner.state().clone());
        let mut branch_events = events.clone();
        branch_events.extend(choose_replacement(&mut branch, prevent));
        branch_events.extend(answer_alchemist(&mut branch, alchemist, 1));
        reload_choice(&mut branch);
        let [double_first, _] = reflected_order(&branch, bolt, bears, 4, [furnace, presence]);
        branch_events.extend(choose_replacement(&mut branch, double_first));
        assert_eq!(
            branch.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert_single_hit(&branch_events, bolt, Player(P0), 3);
        finish_and_assert(branch, branch_events, bolt, bears, 17, 0);

        events.extend(choose_replacement(&mut runner, double));
        reload_choice(&mut runner);
        let [cap, _] = reflected_order(&runner, bolt, bears, 8, [presence, alchemist]);
        events.extend(choose_replacement(&mut runner, cap));
        events.extend(answer_alchemist(&mut runner, alchemist, 0));
        assert_single_hit(&events, bolt, Player(P0), 2);
        finish_and_assert(runner, events, bolt, bears, 18, 1);
    }
}

#[test]
fn oracle_text_joined_damage_preserves_prevention_through_replacement_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let gisela = scenario
        .add_creature_from_oracle(P0, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE_ORACLE)
        .id();

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.cast(awe_strike).target_object(source).resolve();
    runner.activate(source, 0).target_object(target).resolve();

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let first_pending = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the first replacement choice must be retained");
    let delivery_owner = first_pending
        .damage_delivery_owner
        .expect("the joined fan-out must have a delivery owner");
    assert_eq!(
        runner.state().objects[&awe_strike].name,
        "Awe Strike",
        "the captured replacement must come from the real Awe Strike object"
    );
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the waiting-for assertion above guarantees a replacement choice");
    };
    let gisela_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == gisela)
        .expect("Gisela's pending replacement must be offered");
    // An effect-created shield has a virtual replacement source; its public
    // description is the stable candidate identity, while `awe_strike` above
    // proves the shield came from the real Oracle-created card in this setup.
    let awe_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Prevent damage with Awe Strike")
        .expect("Awe Strike's replacement must be offered");
    assert_ne!(gisela_index, awe_index);
    runner
        .act(GameAction::ChooseReplacement {
            index: gisela_index,
        })
        .expect("choose Gisela before Awe Strike");
    let second_pending = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the second replacement choice must be retained");
    assert_eq!(second_pending.damage_delivery_owner, Some(delivery_owner));
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the resumed fan-out must ask for the remaining replacement");
    };
    let next_awe_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Prevent damage with Awe Strike")
        .expect("Awe Strike must remain eligible for the joined source run");
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == gisela));
    runner
        .act(GameAction::ChooseReplacement {
            index: next_awe_index,
        })
        .expect("choose Awe Strike for the remaining fan-out portion");

    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&same_name].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.life(P0), life_before + 3);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Staticaster's damage did not settle after the replacement choices: {:?}",
        runner.state().waiting_for
    );
}

/// CR 616.1 + CR 615.5: each controller orders doubling and prevention in APNAP
/// order. Applying Furnace first adds one draw for Staticaster's controller.
#[test]
fn staticaster_orders_furnace_and_swans_apnap() {
    let db = shared_card_db().expect("printed card fixture");
    for doubles in 0..=2 {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Island"; 4]);
        let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
        let furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let [target, other] = [P1, P0].map(|player| {
            scenario.add_real_card(player, "Swans of Bryn Argoll", Zone::Battlefield, db)
        });
        let mut runner = scenario.build();
        runner.activate(source, 0).target_object(target).resolve();

        for (i, (chooser, swans)) in [(P0, other), (P1, target)].into_iter().enumerate() {
            let WaitingFor::ReplacementChoice {
                player, candidates, ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected {chooser:?}'s replacement choice, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(*player, chooser);
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().any(|c| c.source_id == swans));
            assert!(candidates.iter().any(|c| c.source_id == furnace));
            let first = if i < doubles { furnace } else { swans };
            let index = candidates
                .iter()
                .position(|c| c.source_id == first)
                .unwrap();
            runner.act(GameAction::ChooseReplacement { index }).unwrap();
        }
        let state = runner.state();
        assert_eq!(state.players[0].hand.len(), 2 + doubles);
        assert_eq!(state.objects[&target].damage_marked(Reader::Outside), 0);
        assert_eq!(state.objects[&other].damage_marked(Reader::Outside), 0);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

/// CR 608.2f + CR 615.5: Swans draws only after Killer damages the other Bird.
/// CR 120.3e + CR 704.4: lethal damage stays marked during the draw choices.
#[test]
fn killer_damages_the_other_bird_before_swans_offers_abundance() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let abundance = scenario.add_real_card(P0, "Abundance", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Mountain", Zone::Library, db);
    }
    let swans = scenario.add_real_card(P1, "Swans of Bryn Argoll", Zone::Battlefield, db);
    let birds = scenario.add_real_card(P1, "Birds of Paradise", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Coward", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Bird".into(), "Spirit".into()];
    runner
        .cast(spell)
        .modal_back_face(true)
        .target_object(swans)
        .resolve();

    // CR 121.2 + CR 614.11a: draw twice, then replace the third draw.
    // Every prompt must see the same marked damage before the first SBA check.
    for drawn in 0..3 {
        let state = runner.state();
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "expected P0's Abundance choice, got {:?}",
                state.waiting_for
            );
        };
        let answer = if drawn == 2 { "Accept" } else { "Decline" };
        let index = candidates
            .iter()
            .position(|c| c.source_id == abundance && c.description == answer)
            .expect("Abundance must offer to replace this draw");
        assert_eq!(state.players[0].hand.len(), drawn);
        assert_eq!(state.objects[&birds].zone, Zone::Battlefield);
        assert_eq!(state.objects[&birds].damage_marked(Reader::Outside), 3);
        runner.act(GameAction::ChooseReplacement { index }).unwrap();
    }
    assert!(matches!(&runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, options, .. } if options.iter().any(|o| o == "Land")
    ));
    runner
        .act(GameAction::ChooseOption {
            choice: "Land".into(),
        })
        .unwrap();

    let state = runner.state();
    assert_eq!(state.players[0].hand.len(), 3);
    assert!(state.players[0].library.is_empty());
    assert_eq!(state.objects[&swans].damage_marked(Reader::Outside), 0);
    assert_eq!(state.objects[&swans].zone, Zone::Battlefield);
    // CR 704.5g: Birds of Paradise dies once Killer finishes resolving.
    assert_eq!(state.objects[&birds].zone, Zone::Graveyard);
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

fn sacrifice_options(runner: &GameRunner, chooser: PlayerId, amount: usize) -> &[ObjectId] {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        up_to: false,
        effect_kind: EffectKind::Sacrifice,
        zone: Zone::Battlefield,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected {chooser:?}'s sacrifice choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, *count), (chooser, amount));
    cards
}

/// CR 101.4 + CR 701.21a: every chosen permanent leaves with all the others.
fn assert_sacrificed_together(runner: &GameRunner, selected: &[ObjectId]) {
    let state = runner.state();
    for id in selected {
        assert_eq!(state.objects[id].zone, Zone::Graveyard);
        let record = state
            .zone_changes_this_turn
            .iter()
            .find(|row| row.object_id == *id && row.from_zone == Some(Zone::Battlefield))
            .expect("sacrificed permanent left the battlefield");
        assert_eq!(record.co_departed.len(), selected.len() - 1);
        assert!(selected
            .iter()
            .all(|other| other == id || record.co_departed.contains(other)));
    }
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// CR 608.2f + CR 614.6 + CR 603.10: Nested Ghoul must still be on the
/// battlefield immediately after the damage and Dralnu's sacrifices to trigger.
#[test]
fn killer_triggers_nested_ghoul_only_when_dralnu_spares_it() {
    use engine::types::ability::TargetRef;

    let db = shared_card_db().expect("printed card fixture");
    for lifelink in [false, true] {
        for sacrifice_ghoul in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let gain_sources = lifelink.then(|| {
                scenario.add_real_card(P0, "Heartflame Duelist", Zone::Battlefield, db);
                let boon = scenario.add_real_card(P0, "Boon Reflection", Zone::Battlefield, db);
                let heron = scenario.add_real_card(P0, "Heron of Hope", Zone::Battlefield, db);
                (boon, heron)
            });
            let ghoul = scenario.add_real_card(P1, "Nested Ghoul", Zone::Battlefield, db);
            let dralnu = scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db);
            let lands = [(); 3].map(|()| scenario.add_basic_land(P1, ManaColor::Blue));
            let spell = scenario.add_real_card(P0, "Coward", Zone::Hand, db);
            scenario.with_mana_pool(P0, red_mana(4));
            let mut runner = scenario.build();
            runner.state_mut().all_creature_types = ["Phyrexian", "Zombie", "Warrior", "Wizard"]
                .map(String::from)
                .into();
            let initial_life = runner.life(P0);
            let cast = runner
                .cast(spell)
                .modal_back_face(true)
                .target_object(ghoul)
                .resolve();

            let options = sacrifice_options(&runner, P1, 3);
            assert!(options.contains(&ghoul) && lands.iter().all(|id| options.contains(id)));
            let selected = if sacrifice_ghoul {
                [ghoul, lands[0], lands[1]]
            } else {
                lands
            };
            let mut choice_events = runner
                .act(GameAction::SelectCards {
                    cards: selected.to_vec(),
                })
                .unwrap()
                .events;
            // CR 120.4c + CR 616.1: P0 orders the replacements for Killer's lifelink gain.
            if let Some((boon, heron)) = gain_sources {
                let WaitingFor::ReplacementChoice {
                    player: P0,
                    candidates,
                    ..
                } = &runner.state().waiting_for
                else {
                    panic!(
                        "expected P0's lifelink choice, got {:?}",
                        runner.state().waiting_for
                    );
                };
                assert_eq!(candidates.len(), 2);
                assert!(candidates.iter().any(|c| c.source_id == heron));
                let index = candidates
                    .iter()
                    .position(|c| c.source_id == boon)
                    .expect("Boon Reflection must be offered alongside Heron of Hope");
                let answer = runner.act(GameAction::ChooseReplacement { index }).unwrap();
                choice_events.extend(answer.events);
            }
            // CR 120.4b + CR 614.6: across all answers, only the Ghoul takes damage, once.
            let damage: Vec<_> = cast
                .events()
                .iter()
                .chain(&choice_events)
                .filter_map(|event| match event {
                    GameEvent::DamageDealt {
                        source_id,
                        target,
                        amount,
                        ..
                    } => Some((*source_id, target, *amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(damage, [(spell, &TargetRef::Object(ghoul), 3)]);
            // CR 702.15b + CR 616.1f: Boon doubles three before Heron adds one.
            assert_eq!(runner.life(P0) - initial_life, if lifelink { 7 } else { 0 });
            let state = runner.state();
            assert_eq!(state.objects[&dralnu].zone, Zone::Battlefield);
            assert_eq!(state.objects[&dralnu].damage_marked(Reader::Outside), 0);
            // CR 704.5g + CR 117.5: the spared Ghoul dies to lethal damage before
            // its trigger goes on the stack. Only the sacrifices leave together.
            assert_eq!(state.objects[&ghoul].zone, Zone::Graveyard);
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
            let expected = usize::from(!sacrifice_ghoul);
            assert_eq!(
                state.stack.len(),
                expected,
                "lifelink={lifelink}, sacrifice_ghoul={sacrifice_ghoul}"
            );
            if !sacrifice_ghoul {
                // CR 113.7 + CR 603.3a: the Ghoul is the source and P1 controlled it
                // when it triggered, before lethal damage destroyed it.
                let trigger = state.stack.back().expect("Nested Ghoul's damage trigger");
                assert!(matches!(
                    trigger.kind,
                    StackEntryKind::TriggeredAbility { .. }
                ));
                assert_eq!((trigger.source_id, trigger.controller), (ghoul, P1));
                runner.resolve_top();
            }
            assert_sacrificed_together(&runner, &selected);
            // CR 111.2 + CR 111.3: only a spared Ghoul creates a token for P1.
            let tokens: Vec<_> = runner
                .state()
                .objects
                .values()
                .filter(|object| object.is_token && object.zone == Zone::Battlefield)
                .collect();
            assert_eq!(tokens.len(), expected);
            for token in tokens {
                assert_eq!((token.owner, token.controller), (P1, P1));
                assert_eq!(token.card_types.subtypes, ["Phyrexian", "Zombie"]);
                assert_eq!(token.color, [ManaColor::Black]);
                assert_eq!(
                    (
                        token.power(Reader::Outside),
                        token.toughness(Reader::Outside)
                    ),
                    (Some(2), Some(2))
                );
            }
        }
    }
}

fn add_embermage_and_tainted_strike(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    use engine::types::mana::parse_mtgjson_mana_cost;

    const EMBERMAGE: &str = "Radiance — {T}: This creature deals 1 damage to target creature and each other creature that shares a color with it.";
    const STRIKE: &str = "Target creature gets +1/+0 and gains infect until end of turn. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";

    let source = scenario
        .add_creature_from_oracle(P0, "Wojek Embermage", 1, 2, EMBERMAGE)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .id();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Tainted Strike", true, STRIKE)
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
    );
    (source, strike)
}

/// CR 614.6 + CR 603.10: answering the Ghoul's infect prompt must not let it
/// observe damage before Dralnu's sacrifice, even when the next creature pauses.
#[test]
fn embermage_infect_triggers_nested_ghoul_only_when_dralnu_spares_it() {
    use engine::types::ability::TargetRef;
    use engine::types::counter::CounterType;
    use engine::types::game_state::ReplacementChoiceKind;

    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (source, strike) = add_embermage_and_tainted_strike(&mut scenario);
    let ghoul = scenario.add_real_card(P1, "Nested Ghoul", Zone::Battlefield, db);
    let dralnu = scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db);
    let snake = scenario.add_real_card(P1, "Winding Constrictor", Zone::Battlefield, db);
    let season = scenario.add_real_card(P1, "Doubling Season", Zone::Battlefield, db);
    let land = scenario.add_basic_land(P1, ManaColor::Black);
    let mut setup = scenario.build();
    setup.cast(strike).target_object(source).resolve();
    let activation = setup.activate(source, 0).target_object(ghoul).resolve();
    let options = sacrifice_options(&setup, P1, 1);
    assert!(options.contains(&ghoul) && options.contains(&land));

    for (selected, expected) in [(land, 1), (ghoul, 0)] {
        let mut runner = GameRunner::from_state(setup.state().clone());
        let mut events = runner
            .act(GameAction::SelectCards {
                cards: vec![selected],
            })
            .unwrap()
            .events;
        // CR 120.4c + CR 616.1: P1 orders both placements while the sacrifice waits.
        for recipient in [ghoul, snake] {
            let state = runner.state();
            assert_eq!(state.objects[&selected].zone, Zone::Battlefield);
            let WaitingFor::ReplacementChoice {
                player: P1,
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } = &state.waiting_for
            else {
                panic!(
                    "expected counter order for {recipient:?}, got {:?}",
                    state.waiting_for
                );
            };
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().any(|c| c.source_id == snake));
            let index = candidates
                .iter()
                .position(|c| c.source_id == season)
                .expect("Doubling Season");
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events,
            );
        }

        // CR 120.3d + CR 614.16 + CR 616.1f: each point becomes 1 × 2 + 1 counters.
        let mut damage = Vec::new();
        let mut counters = Vec::new();
        for event in activation.events().iter().chain(&events) {
            match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    ..
                } => {
                    assert_eq!((*source_id, *amount), (source, 1));
                    damage.push(target);
                }
                GameEvent::CounterAdded {
                    object_id,
                    counter_type,
                    count,
                    actor,
                    ..
                } => {
                    assert_eq!(
                        (counter_type, *count, *actor),
                        (&CounterType::Minus1Minus1, 3, P0)
                    );
                    counters.push(*object_id);
                }
                _ => {}
            }
        }
        assert_eq!((damage.len(), counters.len()), (2, 2));
        let state = runner.state();
        // CR 704.5f + CR 117.5: the spared Ghoul dies before its trigger stacks.
        for id in [ghoul, snake] {
            assert!(damage.contains(&&TargetRef::Object(id)) && counters.contains(&id));
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
        }
        assert_eq!(state.objects[&dralnu].zone, Zone::Battlefield);
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.stack.len(), expected, "sacrificed {selected:?}");
        // CR 603.3a + CR 614.16: P1's single Ghoul trigger creates two tokens.
        if selected == land {
            let trigger = state.stack.back().expect("Nested Ghoul's damage trigger");
            assert!(matches!(
                trigger.kind,
                StackEntryKind::TriggeredAbility { .. }
            ));
            assert_eq!((trigger.source_id, trigger.controller), (ghoul, P1));
            runner.resolve_top();
        }
        assert_sacrificed_together(&runner, &[selected]);
        let tokens = runner
            .state()
            .objects
            .values()
            .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.controller == P1);
        assert_eq!(tokens.count(), 2 * expected);
    }
}

#[test]
fn embermage_infect_drops_dralnu_sacrifice_when_borrower_concedes_during_counter_order() {
    use engine::types::game_state::ReplacementChoiceKind;

    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aura = scenario
        .add_enchantment_from_oracle(
            P1,
            "Control Magic",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let (source, strike) = add_embermage_and_tainted_strike(&mut scenario);
    let dralnu = scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db);
    let snake = scenario.add_real_card(P2, "Winding Constrictor", Zone::Battlefield, db);
    let season = scenario.add_real_card(P2, "Doubling Season", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Rest in Peace", Zone::Battlefield, db);
    let colossus = scenario.add_real_card(P2, "Darksteel Colossus", Zone::Battlefield, db);
    let mut runner = scenario.build();
    // CR 613.1b: Control Magic gives P1 control of P2's Colossus.
    engine::game::effects::attach::attach_to(runner.state_mut(), aura, colossus);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&colossus].controller, P1);

    runner.cast(strike).target_object(source).resolve();
    runner.activate(source, 0).target_object(snake).resolve();
    // CR 614.6: Dralnu replaces its damage with one sacrifice.
    assert!(sacrifice_options(&runner, P1, 1).contains(&colossus));
    assert!(matches!(runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { source_id, .. } if source_id == dralnu
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![colossus],
        })
        .unwrap();

    // CR 120.4c + CR 616.1: P2 orders the Constrictor's infect counters.
    let season_index = |waiting: &WaitingFor| {
        let WaitingFor::ReplacementChoice {
            player: P2,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = waiting
        else {
            panic!("expected P2's counter order, got {waiting:?}");
        };
        assert_eq!(candidates.len(), 2);
        assert!(candidates.iter().any(|c| c.source_id == snake));
        candidates
            .iter()
            .position(|c| c.source_id == season)
            .expect("Doubling Season")
    };
    season_index(&runner.state().waiting_for);
    // CR 104.3a + CR 800.4a: P1 leaves and Control Magic ends immediately.
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(!engine::game::players::is_alive(runner.state(), P1));
    assert_eq!(runner.state().objects[&colossus].controller, P2);
    let index = season_index(&runner.state().waiting_for);
    runner.act(GameAction::ChooseReplacement { index }).unwrap();

    let state = runner.state();
    // CR 701.21a: P1 cannot sacrifice the returned Colossus.
    assert_eq!(state.objects[&colossus].controller, P2);
    assert_eq!(state.objects[&colossus].zone, Zone::Battlefield);
    assert!(state.sacrificed_permanents_this_turn.is_empty());
    // CR 704.5f + CR 614.1a: Rest in Peace exiles the zero-toughness Constrictor.
    assert_eq!(state.objects[&snake].zone, Zone::Exile);
    // CR 608.2n + CR 117.3b: no Colossus graveyard choice interrupts completion.
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// CR 608.2f + CR 614.6 + CR 615.5: both Dralnu substitutions happen together
/// before Swans draws cards for Killer's controller.
#[test]
fn killer_collects_both_dralnu_sacrifices_before_swans_draws() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain"; 3]);
    let target = scenario.add_creature_from_oracle(
        P1, "Aven Wind Mage", 2, 2,
        "Flying\nWhenever you cast an instant or sorcery spell, this creature gets +1/+1 until end of turn.",
    ).with_subtypes(vec!["Bird", "Wizard"]).id();
    let swans = scenario.add_real_card(P1, "Swans of Bryn Argoll", Zone::Battlefield, db);
    let lands = [P0, P1].map(|player| {
        scenario.add_real_card(player, "Dralnu, Lich Lord", Zone::Battlefield, db);
        [(); 3].map(|()| scenario.add_basic_land(player, ManaColor::Red))
    });
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Killer", false, KILLER_ORACLE)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Bird", "Wizard", "Spirit", "Zombie"]
        .map(String::from)
        .into();
    runner.cast(spell).target_object(target).resolve();

    let options = sacrifice_options(&runner, P0, 3);
    assert!(lands[0].iter().all(|id| options.contains(id)));
    runner
        .act(GameAction::SelectCards {
            cards: lands[0].to_vec(),
        })
        .unwrap();
    let options = sacrifice_options(&runner, P1, 3);
    assert!(lands[1].iter().all(|id| options.contains(id)));
    assert!(lands[0]
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
    let result = runner
        .act(GameAction::SelectCards {
            cards: lands[1].to_vec(),
        })
        .unwrap();

    assert_sacrificed_together(&runner, lands.as_flattened());
    let first_draw = result
        .events
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
        .expect("Swans draws after the sacrifices");
    assert_eq!(
        result.events[..first_draw]
            .iter()
            .filter(|event| matches!(event, GameEvent::PermanentSacrificed { .. }))
            .count(),
        6
    );
    assert_eq!(runner.state().players[0].hand.len(), 3);
    assert_eq!(runner.state().objects[&swans].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&swans].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
}

/// CR 704.5j + CR 608.2d + CR 701.21a: Mirror Gallery lets P1 keep two
/// Dralnus. Each permanent can satisfy only one of their sacrifice choices.
#[test]
fn homing_lightning_reserves_distinct_sacrifices_for_one_players_dralnus() {
    let db = shared_card_db().expect("printed card fixture");
    for land_count in [6, 8] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Mirror Gallery", Zone::Battlefield, db);
        let dralnus = [(); 2]
            .map(|()| scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db));
        let mut pool: Vec<_> = (0..land_count)
            .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
            .collect();
        pool.extend(dralnus);
        let spell = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
        scenario.with_mana_pool(P0, red_mana(4));
        let mut runner = scenario.build();
        runner.cast(spell).target_object(dralnus[0]).resolve();

        for reserved in [0, 4] {
            // The second choice can be automatic when only four permanents remain.
            let remaining = &pool[reserved..];
            if remaining.len() == 4
                && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            let options = sacrifice_options(&runner, P1, 4);
            assert_eq!(options.len(), remaining.len());
            assert!(remaining.iter().all(|id| options.contains(id)));
            if reserved == 4 {
                assert!(
                    runner
                        .act(GameAction::SelectCards {
                            cards: pool[..4].to_vec()
                        })
                        .is_err(),
                    "P1 cannot reuse the first four lands"
                );
            }
            runner
                .act(GameAction::SelectCards {
                    cards: remaining[..4].to_vec(),
                })
                .unwrap();
        }
        assert_sacrificed_together(&runner, &pool[..8]);
        for id in &pool[8..] {
            assert_eq!(runner.state().objects[id].zone, Zone::Battlefield);
        }
    }
}

/// CR 101.4 + CR 608.2f + CR 614.6: Homing Lightning's two same-name
/// recipients are one damage instruction even when Dralnu replaces each hit
/// with a controller choice. The active player chooses first, then the next
/// player in turn order; neither Dralnu is dealt damage.
#[test]
fn oracle_text_homing_lightning_orders_dralnu_replacements_apnap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p0_dralnu = scenario
        .add_creature_from_oracle(P0, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p1_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p0_lands: Vec<_> = [
        ManaColor::Red,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Green,
    ]
    .into_iter()
    .chain([ManaColor::Red; 4])
    .map(|color| scenario.add_basic_land(P0, color))
    .collect();
    let p1_lands: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    runner.cast(spell).target_object(p1_dralnu).resolve();

    let WaitingFor::EffectZoneChoice {
        player,
        count,
        min_count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Homing Lightning must pause for the active player's Dralnu replacement choice first, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 4);
    assert_eq!(*min_count, 0);
    assert!(!*up_to);
    runner
        .act(GameAction::SelectCards {
            cards: p0_lands[..4].to_vec(),
        })
        .expect("P0 must choose four permanents before P1's Dralnu choice");

    let WaitingFor::EffectZoneChoice {
        player,
        count,
        min_count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Homing Lightning must pause for P1's Dralnu replacement choice after P0 answers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(*count, 4);
    assert_eq!(*min_count, 0);
    assert!(!*up_to);
    // CR 101.4b: P1 knows exactly which permanents P0 chose before answering.
    let expected_history: Vec<_> = p0_lands[..4]
        .iter()
        .copied()
        .zip(["Mountain", "Island", "Swamp", "Forest"])
        .map(|(id, name)| PublicZoneChoice {
            player: P0,
            chosen: Some(PublicZoneObject {
                id,
                public_name: Some(name.to_owned()),
            }),
            additional_cards: Vec::new(),
        })
        .collect();
    let p1_view = filter_state_for_viewer(runner.state(), P1);
    let spectator_view = filter_state_for_unseated_viewer(runner.state());
    for (viewer, waiting) in [
        ("engine", &runner.state().waiting_for),
        ("P1", &p1_view.waiting_for),
        ("spectator", &spectator_view.waiting_for),
    ] {
        let WaitingFor::EffectZoneChoice {
            player: P1,
            prior_choices,
            ..
        } = waiting
        else {
            panic!("{viewer} must see P1's public sacrifice prompt, got {waiting:?}");
        };
        let history: Vec<PublicZoneChoice> = serde_json::from_value(
            serde_json::to_value(prior_choices).expect("public history serializes"),
        )
        .expect("public history decodes as choice rows");
        assert_eq!(
            history, expected_history,
            "{viewer} must see exactly P0's chosen permanents and their public names"
        );
        let restored: WaitingFor = serde_json::from_value(
            serde_json::to_value(waiting).expect("public sacrifice prompt serializes"),
        )
        .expect("public sacrifice prompt restores");
        assert_eq!(
            &restored, waiting,
            "{viewer}'s restored prompt must preserve P1's choice and P0's selections"
        );
    }
    let selected: Vec<_> = p0_lands[..4]
        .iter()
        .chain(p1_lands[..4].iter())
        .copied()
        .collect();
    // CR 101.4: Both sets of permanents stay on the battlefield during P1's choice.
    for id in &selected {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Battlefield,
            "permanent {id:?} must remain on the battlefield during P1's choice"
        );
    }
    runner
        .act(GameAction::SelectCards {
            cards: p1_lands[..4].to_vec(),
        })
        .expect("P1 must choose four permanents after P0 answers");

    assert!(runner.state().stack.is_empty());
    // CR 117.3b: The active player receives priority after Homing Lightning resolves.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    for id in &selected {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    for id in p0_lands[4..]
        .iter()
        .chain(p1_lands[4..].iter())
        .chain(std::iter::once(&p0_dralnu))
        .chain(std::iter::once(&p1_dralnu))
    {
        assert_eq!(runner.state().objects[id].zone, Zone::Battlefield);
    }
    assert_eq!(
        runner.state().objects[&p0_dralnu].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&p1_dralnu].damage_marked(Reader::Outside),
        0
    );
    for id in &selected {
        let record = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == *id && record.from_zone == Some(Zone::Battlefield))
            .expect("each selected permanent must have one battlefield departure record");
        assert_eq!(
            record.co_departed.len(),
            selected.len() - 1,
            "all eight selected permanents must share one departure group"
        );
        assert!(
            record.co_departed.iter().any(|other| {
                runner.state().objects[other].owner != runner.state().objects[id].owner
            }),
            "the departure group must cross player boundaries"
        );
    }
}

#[test]
fn oracle_text_gisela_replacements_offer_the_affected_player_a_real_order() {
    let run = |choose_double_first: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let p0_gisela = scenario
            .add_creature_from_oracle(P0, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
            .id();
        let p1_gisela = scenario
            .add_creature_from_oracle(P1, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
            .id();
        let source = scenario
            .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
            .id();
        let mut runner = scenario.build();

        runner
            .activate(source, 0)
            .target_object(p1_gisela)
            .resolve();
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("Gisela's noncommuting replacements must open an order prompt");
        };
        assert_eq!(*player, P0);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == p0_gisela));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == p1_gisela));

        let first_source = if choose_double_first {
            p1_gisela
        } else {
            p0_gisela
        };
        let first = candidates
            .iter()
            .position(|candidate| candidate.source_id == first_source)
            .expect("the requested first Gisela replacement must be offered");
        runner
            .act(GameAction::ChooseReplacement { index: first })
            .expect("the affected player chooses the first Gisela replacement");
        let second_source = if first_source == p0_gisela {
            p1_gisela
        } else {
            p0_gisela
        };
        let second = runner
            .state()
            .pending_replacement
            .as_ref()
            .and_then(|pending| {
                pending
                    .candidates
                    .iter()
                    .position(|candidate| candidate.source == second_source)
            })
            .expect("the other Gisela replacement must remain eligible");
        let WaitingFor::ReplacementChoice { player, .. } = &runner.state().waiting_for else {
            panic!("the second Gisela replacement must remain a live choice");
        };
        assert_eq!(
            *player, P1,
            "the affected player must choose the second Gisela replacement"
        );
        runner
            .act(GameAction::ChooseReplacement { index: second })
            .expect("the affected player chooses the second Gisela replacement");
        runner.advance_until_stack_empty();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        (
            runner.state().objects[&p0_gisela].damage_marked(Reader::Outside),
            runner.state().objects[&p1_gisela].damage_marked(Reader::Outside),
        )
    };

    assert_eq!(run(false), (0, 0));
    assert_eq!(run(true), (1, 1));
}

/// CR 101.4 + CR 608.2f + CR 614.6: in a three-player game, two automatic
/// Dralnu substitutions are still one collected sacrifice instruction.  The
/// P1/P2 selections are made without a prompt, depart together, and leave both
/// Dralnus with no damage marked before the resolving spell returns priority.
#[test]
fn oracle_text_homing_lightning_collects_automatic_three_player_dralnu_riders() {
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let p1_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p2_dralnu = scenario
        .add_creature_from_oracle(P2, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p1_lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P1, engine::types::mana::ManaColor::Blue))
        .collect();
    let p2_lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P2, engine::types::mana::ManaColor::Green))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_object(p1_dralnu).resolve();

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "automatic Dralnu collection did not settle: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&p1_dralnu].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&p2_dralnu].damage_marked(Reader::Outside),
        0
    );
    let selected: Vec<_> = p1_lands
        .iter()
        .chain(std::iter::once(&p1_dralnu))
        .chain(p2_lands.iter())
        .chain(std::iter::once(&p2_dralnu))
        .copied()
        .collect();
    for id in &selected {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    for id in &selected {
        let record = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == *id && record.from_zone == Some(Zone::Battlefield))
            .expect("each automatic selection must have one battlefield departure record");
        assert_eq!(record.co_departed.len(), selected.len() - 1);
        assert!(record.co_departed.iter().any(|other| {
            runner.state().objects[other].owner != runner.state().objects[id].owner
        }));
    }
    assert!(outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
}

#[test]
fn oracle_text_homing_lightning_continues_dralnu_choices_after_concession() {
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let p1_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p2_dralnu = scenario
        .add_creature_from_oracle(P2, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p1_lands: Vec<_> = (0..4)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
        .collect();
    let p2_lands: Vec<_> = (0..4)
        .map(|_| scenario.add_basic_land(P2, ManaColor::Green))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let assert_sacrifice_prompt = |waiting: &WaitingFor, chooser, dralnu, lands: &[ObjectId]| {
        let WaitingFor::EffectZoneChoice {
            player,
            cards,
            count: 4,
            up_to: false,
            effect_kind: EffectKind::Sacrifice,
            zone: Zone::Battlefield,
            ..
        } = waiting
        else {
            panic!("expected {chooser:?}'s four-permanent sacrifice prompt, got {waiting:?}");
        };
        assert_eq!(*player, chooser, "sacrifice prompt chooser");
        assert_eq!(cards.len(), lands.len() + 1);
        assert!(cards.contains(&dralnu));
        assert!(lands.iter().all(|id| cards.contains(id)));
    };

    let mut runner = scenario.build();
    runner.cast(spell).target_object(p2_dralnu).resolve();

    // CR 101.4: P1 chooses before P2 even though P2's Dralnu is the target.
    assert_sacrifice_prompt(&runner.state().waiting_for, P1, p1_dralnu, &p1_lands);
    // CR 104.3a + CR 800.4a: P1 can concede during the prompt and their objects leave immediately.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 can concede while choosing permanents");

    assert_sacrifice_prompt(&runner.state().waiting_for, P2, p2_dralnu, &p2_lands);
    for id in p1_lands.iter().chain(std::iter::once(&p1_dralnu)) {
        assert!(!runner.state().battlefield.contains(id));
    }
    runner
        .act(GameAction::SelectCards {
            cards: p2_lands.clone(),
        })
        .expect("P2 can still choose four permanents after P1 concedes");

    let state = runner.state();
    // CR 608.2n + CR 117.3b: Homing Lightning finishes resolving before P0 receives priority.
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    // CR 614.6 + CR 701.21a: P2's sacrifices replace the damage to their Dralnu.
    assert_eq!(state.objects[&p2_dralnu].zone, Zone::Battlefield);
    assert_eq!(state.objects[&p2_dralnu].damage_marked(Reader::Outside), 0);
    for id in &p2_lands {
        assert_eq!(state.objects[id].zone, Zone::Graveyard);
    }
}

#[test]
fn homing_lightning_offers_returned_bears_before_dralnus_sacrifices() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    // CR 303.4f + CR 613.1b: the Bears are the only legal host when Control Magic enters.
    let bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Control Magic", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let dralnu = scenario.add_real_card(P2, "Dralnu, Lich Lord", Zone::Battlefield, db);
    let mut selected = vec![bears];
    selected.extend((0..3).map(|_| scenario.add_basic_land(P2, ManaColor::Green)));
    let spell = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));
    let mut runner = scenario.build();
    runner.cast(spell).target_object(dralnu).resolve();

    // CR 101.4 + CR 104.3a + CR 800.4a: P2 gains a fifth option before their turn to choose.
    assert_eq!(runner.state().objects[&bears].controller, P1);
    assert!(sacrifice_options(&runner, P1, 4).contains(&bears));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(runner.state().objects[&bears].controller, P2);
    let options = sacrifice_options(&runner, P2, 4);
    assert_eq!(options.len(), 5);
    assert!(options.contains(&dralnu));
    assert!(selected.iter().all(|id| options.contains(id)));

    // CR 614.6 + CR 701.21a: sacrifice the returned Bears and three lands, sparing Dralnu.
    runner
        .act(GameAction::SelectCards {
            cards: selected.clone(),
        })
        .unwrap();
    // CR 608.2n + CR 117.3b: the spell finishes and P0 receives priority.
    assert_sacrificed_together(&runner, &selected);
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert_eq!(state.objects[&dralnu].zone, Zone::Battlefield);
    assert_eq!(state.objects[&dralnu].damage_marked(Reader::Outside), 0);
}

struct LastChooserConcession {
    runner: GameRunner,
    events: Vec<GameEvent>,
    spell: ObjectId,
    p0_dralnu: ObjectId,
    p2_permanent: ObjectId,
    selected: Vec<ObjectId>,
}

fn last_chooser_concedes(creature: &str, permanent: &str) -> LastChooserConcession {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let p0_dralnu = scenario.add_real_card(P0, "Dralnu, Lich Lord", Zone::Battlefield, db);
    let p1_dralnu = scenario.add_real_card(P1, "Dralnu, Lich Lord", Zone::Battlefield, db);
    let p2_permanent = scenario.add_real_card(P2, permanent, Zone::Battlefield, db);
    let mut selected = vec![scenario.add_real_card(P0, creature, Zone::Battlefield, db)];
    selected.extend((0..3).map(|_| scenario.add_basic_land(P0, ManaColor::Red)));
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));

    let assert_prompt = |waiting: &WaitingFor, chooser| {
        assert!(
            matches!(waiting, WaitingFor::EffectZoneChoice {
                player, count: 4, up_to: false, effect_kind: EffectKind::Sacrifice, ..
            } if *player == chooser),
            "expected {chooser:?}'s four-permanent sacrifice prompt, got {waiting:?}"
        );
    };
    let mut runner = scenario.build();
    let cast = runner.cast(spell).target_object(p0_dralnu).resolve();
    let mut events = cast.events().to_vec();

    // CR 101.4: P0's selections wait on the battlefield while P1 chooses.
    assert_prompt(&runner.state().waiting_for, P0);
    let choice = runner
        .act(GameAction::SelectCards {
            cards: selected.clone(),
        })
        .expect("P0 chooses the first four permanents");
    events.extend(choice.events);
    assert_prompt(&runner.state().waiting_for, P1);
    for id in &selected {
        assert_eq!(runner.state().objects[id].zone, Zone::Battlefield);
    }

    // CR 104.3a + CR 800.4a: P1 and their Dralnu leave during P1's choice.
    let concession = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes before choosing permanents");
    events.extend(concession.events);
    assert!(!runner.state().battlefield.contains(&p1_dralnu));

    LastChooserConcession {
        runner,
        events,
        spell,
        p0_dralnu,
        p2_permanent,
        selected,
    }
}

impl LastChooserConcession {
    fn resolutions(&self) -> usize {
        self.events.iter().filter(|event| {
            matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == self.spell)
        }).count()
    }

    fn assert_finished(&self, destination: Zone) {
        let state = self.runner.state();
        // CR 614.6: The sacrifices replaced the damage to Dralnu.
        assert_eq!(state.objects[&self.p0_dralnu].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&self.p0_dralnu].damage_marked(Reader::Outside),
            0
        );
        // CR 608.2n + CR 117.3b: Homing Lightning finishes once before priority returns.
        assert_eq!(self.resolutions(), 1);
        assert_eq!(state.objects[&self.spell].zone, destination);
        assert!(state.pending_player_scope_sacrifice_choice.is_none());
        assert!(state.resolving_stack_entry.is_none());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

#[test]
fn homing_lightning_completes_collected_sacrifices_when_last_chooser_concedes() {
    let board = last_chooser_concedes("Grizzly Bears", "Poison-Tip Archer");
    board.assert_finished(Zone::Graveyard);
    let state = board.runner.state();
    let selected = &board.selected;
    // CR 101.4 + CR 701.21a: P0's four selections are sacrificed together.
    for id in selected {
        assert_eq!(state.objects[id].zone, Zone::Graveyard);
        let record = state
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == *id && record.from_zone == Some(Zone::Battlefield))
            .expect("each of P0's selections must have a battlefield departure record");
        assert_eq!(record.co_departed.len(), selected.len() - 1);
        assert!(selected
            .iter()
            .filter(|other| *other != id)
            .all(|other| record.co_departed.contains(other)));
    }
    // CR 603.2c + CR 603.3 + CR 700.4: Only Grizzly Bears died, so P2 has one trigger.
    assert_eq!(state.stack.len(), 1);
    let trigger = state
        .stack
        .back()
        .expect("Poison-Tip Archer's death trigger");
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(
        (trigger.source_id, trigger.controller),
        (board.p2_permanent, P2)
    );
}

#[test]
fn homing_lightning_resumes_nested_replacement_when_last_chooser_concedes() {
    let mut board = last_chooser_concedes("Darksteel Colossus", "Rest in Peace");
    let colossus = board.selected[0];
    let state = board.runner.state();
    // CR 616.1 + CR 608.2n: P0 orders the competing moves before the spell can finish.
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected P0's Colossus replacement choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c.source_id == board.p2_permanent));
    let index = candidates
        .iter()
        .position(|c| c.source_id == colossus)
        .expect("Colossus can replace its own graveyard move");
    assert_eq!(state.objects[&board.spell].zone, Zone::Stack);
    assert_eq!(board.resolutions(), 0);
    for id in &board.selected {
        assert_eq!(state.objects[id].zone, Zone::Battlefield);
    }

    let answer = board
        .runner
        .act(GameAction::ChooseReplacement { index })
        .expect("P0 chooses to shuffle the Colossus into their library");
    board.events.extend(answer.events);
    board.assert_finished(Zone::Exile);
    let state = board.runner.state();
    assert!(state.stack.is_empty());
    // CR 701.21a + CR 616.1f: each selection is sacrificed once despite the changed destinations.
    let sacrifices: Vec<_> = board
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PermanentSacrificed {
                player_id,
                object_id,
                ..
            } => Some((*player_id, *object_id)),
            _ => None,
        })
        .collect();
    assert_eq!(sacrifices.len(), board.selected.len());
    for id in board.selected {
        assert!(sacrifices.contains(&(P0, id)));
        let destination = if id == colossus {
            Zone::Library
        } else {
            Zone::Exile
        };
        assert_eq!(state.objects[&id].zone, destination);
    }
}

#[test]
fn oracle_text_furnace_and_dictate_commute_without_an_order_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Furnace of Rath", FURNACE_ORACLE);
    scenario.add_enchantment_from_oracle(P0, "Dictate of the Twin Gods", DICTATE_ORACLE);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    let mut runner = scenario.build();
    runner.activate(source, 0).target_object(target).resolve();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        4
    );
    assert_eq!(
        runner.state().objects[&same_name].damage_marked(Reader::Outside),
        4
    );
}

#[test]
fn homing_lightning_keeps_dralnu_sacrifice_when_owner_concedes_between_replacements() {
    use engine::types::game_state::ReplacementChoiceKind;

    let db = shared_card_db().expect("printed card fixture");
    for land_count in [4, 5] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let [borrowed, target] = [P1, P2].map(|player| {
            scenario.add_real_card(player, "Dralnu, Lich Lord", Zone::Battlefield, db)
        });
        let furnace = scenario.add_real_card(P2, "Furnace of Rath", Zone::Battlefield, db);
        let ours: Vec<_> = (0..land_count)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Red))
            .collect();
        let theirs = [(); 5].map(|()| scenario.add_basic_land(P2, ManaColor::Red));
        let act = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db);
        let lightning = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
        scenario.with_mana_pool(P0, red_mana(7));
        let mut runner = scenario.build();

        // CR 611.2a: P0 controls P1's Dralnu when Homing Lightning resolves.
        runner.cast(act).target_object(borrowed).resolve();
        assert_eq!(runner.state().objects[&borrowed].controller, P0);
        runner.cast(lightning).target_object(target).resolve();

        // CR 616.1 + CR 101.4: each controller chooses Dralnu before Furnace.
        let dralnu_index = |waiting: &WaitingFor, chooser, dralnu| {
            let WaitingFor::ReplacementChoice {
                player,
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } = waiting
            else {
                panic!("expected {chooser:?}'s replacement order, got {waiting:?}");
            };
            assert_eq!(*player, chooser);
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().any(|c| c.source_id == furnace));
            candidates
                .iter()
                .position(|c| c.source_id == dralnu)
                .expect("affected Dralnu")
        };
        let index = dralnu_index(&runner.state().waiting_for, P0, borrowed);
        runner.act(GameAction::ChooseReplacement { index }).unwrap();
        dralnu_index(&runner.state().waiting_for, P2, target);

        // CR 104.3a + CR 800.4a: the borrowed Dralnu leaves during P2's prompt.
        runner.act(GameAction::Concede { player_id: P1 }).unwrap();
        assert!(!engine::game::players::is_alive(runner.state(), P1));
        assert_eq!(runner.state().objects[&borrowed].zone, Zone::Exile);
        let index = dralnu_index(&runner.state().waiting_for, P2, target);
        runner.act(GameAction::ChooseReplacement { index }).unwrap();

        // CR 614.6 + CR 701.21a: P0 still owes four sacrifices, automatic with four lands.
        if land_count == 5 {
            let options = sacrifice_options(&runner, P0, 4);
            assert_eq!(options.len(), ours.len());
            assert!(ours.iter().all(|id| options.contains(id)));
            runner
                .act(GameAction::SelectCards {
                    cards: ours[..4].to_vec(),
                })
                .unwrap();
        }
        let options = sacrifice_options(&runner, P2, 4);
        assert!(theirs.iter().all(|id| options.contains(id)));
        assert!(ours
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
        runner
            .act(GameAction::SelectCards {
                cards: theirs[1..].to_vec(),
            })
            .expect("P2 can finish both sacrifices after the borrowed Dralnu leaves");

        // CR 101.4 + CR 614.6: both sacrifices happen together in place of damage.
        assert_sacrificed_together(&runner, &[&ours[..4], &theirs[1..]].concat());
        let state = runner.state();
        assert_eq!(state.sacrificed_permanents_this_turn.len(), 8);
        assert_eq!(state.objects[&target].zone, Zone::Battlefield);
        assert_eq!(state.objects[&target].damage_marked(Reader::Outside), 0);
        // CR 608.2n + CR 117.3b: the spell finishes before P0 receives priority.
        assert_eq!(state.objects[&lightning].zone, Zone::Graveyard);
        assert!(state.resolving_stack_entry.is_none());
    }
}

/// CR 614.6 + CR 800.4a: P2 still owes four sacrifices after Dralnu leaves.
/// CR 101.4b + CR 701.21a: P0's borrowed land stays in the public history only.
#[test]
fn oracle_text_homing_lightning_keeps_dralnu_chooser_after_owner_concedes() {
    use engine::types::mana::ManaColor;

    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let dralnu = scenario
        .add_creature_from_oracle(P0, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let borrowed_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .controlled_by(P2)
        .id();
    let borrowed_land = scenario.add_land(P1, "Mountain").controlled_by(P0).id();
    let mountains = [(); 3].map(|()| scenario.add_basic_land(P0, ManaColor::Red));
    let islands = [(); 5].map(|()| scenario.add_basic_land(P2, ManaColor::Blue));
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    runner.cast(spell).target_object(borrowed_dralnu).resolve();
    let picks = [borrowed_land, mountains[0], mountains[1], mountains[2]];
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { player: P0, count: 4, cards, .. }
            if picks.iter().all(|id| cards.contains(id))
    ));
    runner
        .act(GameAction::SelectCards {
            cards: picks.to_vec(),
        })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { player: P2, count: 4, cards, .. }
            if cards.contains(&borrowed_dralnu)
    ));

    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = runner.state();
    assert_eq!(state.objects[&borrowed_dralnu].zone, Zone::Exile);
    assert_eq!(state.objects[&borrowed_land].zone, Zone::Exile);
    let WaitingFor::EffectZoneChoice {
        player: P2,
        count: 4,
        up_to: false,
        cards,
        prior_choices,
        ..
    } = &state.waiting_for
    else {
        panic!("P2 must still choose four permanents after P1 leaves");
    };
    assert_eq!(cards.len(), islands.len());
    assert!(islands.iter().all(|id| cards.contains(id)));
    let history = picks.map(
        |id| serde_json::json!({"player": P0, "chosen": {"id": id, "public_name": "Mountain"}}),
    );
    assert_eq!(serde_json::json!(prior_choices), serde_json::json!(history));

    // The collector skips absent objects, so check pruning before it runs.
    let frame = state.ability_continuation_at_top_or_parent().unwrap();
    let batch = frame
        .pending
        .chain
        .context
        .parked_damage_batch
        .as_ref()
        .unwrap();
    let pending = batch.pending_rider_choices.as_ref().unwrap();
    assert_eq!(pending.entries[0].player, P0);
    assert_eq!(
        pending.entries[0].selected.as_deref(),
        Some(mountains.as_slice())
    );
    assert!(mountains
        .iter()
        .all(|id| state.objects[id].zone == Zone::Battlefield));

    runner
        .act(GameAction::SelectCards {
            cards: islands[1..].to_vec(),
        })
        .expect("P2 can answer without the borrowed Dralnu");
    // CR 608.2n + CR 117.3b: the spell finishes and the active player gets priority.
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert_eq!(state.objects[&borrowed_land].zone, Zone::Exile);
    assert_eq!(state.objects[&dralnu].zone, Zone::Battlefield);
    assert_eq!(state.objects[&islands[0]].zone, Zone::Battlefield);
    for id in mountains.iter().chain(&islands[1..]) {
        assert_eq!(state.objects[id].zone, Zone::Graveyard);
    }
}

/// CR 614.6 + CR 609.3: Once P1 leaves, P2 must sacrifice all four remaining
/// lands or do nothing if no permanents remain. Neither case needs an answer.
#[test]
fn oracle_text_homing_lightning_settles_dralnu_without_a_choice_after_owner_concedes() {
    for surviving_lands in [4, 0] {
        let mut scenario = GameScenario::new_n_player(3, 11);
        scenario.at_phase(Phase::PreCombatMain);
        let dralnu = scenario
            .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
            .controlled_by(P2)
            .id();
        let borrowed = [(); 4].map(|()| scenario.add_land(P1, "Mountain").controlled_by(P2).id());
        let islands: Vec<_> = (0..surviving_lands)
            .map(|_| scenario.add_basic_land(P2, ManaColor::Blue))
            .collect();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
            .id();
        scenario.with_mana_pool(P0, red_mana(4));

        let mut runner = scenario.build();
        runner.cast(spell).target_object(dralnu).resolve();
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::EffectZoneChoice {
                player: P2, count: 4, up_to: false, effect_kind: EffectKind::Sacrifice, cards, ..
            } if cards.contains(&dralnu)
                && borrowed.iter().chain(&islands).all(|id| cards.contains(id))
        ));
        let frame = runner
            .state()
            .ability_continuation_at_top_or_parent()
            .unwrap();
        let pending = frame
            .pending
            .chain
            .context
            .parked_damage_batch
            .as_ref()
            .and_then(|batch| batch.pending_rider_choices.as_deref())
            .expect("Homing Lightning must park the damage batch before concession");
        assert!(matches!(
            pending.entries.as_slice(),
            [entry] if entry.source == dralnu && entry.player == P2 && entry.selected.is_none()
        ));

        // CR 104.3a + CR 800.4a: P1's objects leave during P2's choice.
        let result = runner.act(GameAction::Concede { player_id: P1 }).unwrap();
        let state = runner.state();
        for id in borrowed.into_iter().chain([dralnu]) {
            assert!(!state.battlefield.contains(&id));
        }
        // CR 608.2n + CR 117.3b: The concession itself finishes the spell.
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);

        // CR 701.21a: Only P2's remaining lands were sacrificed.
        let sacrifices: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PermanentSacrificed {
                    player_id,
                    object_id,
                    ..
                } => Some((*player_id, *object_id)),
                _ => None,
            })
            .collect();
        assert_eq!(sacrifices.len(), islands.len());
        for id in islands {
            assert!(sacrifices.contains(&(P2, id)));
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
        }
    }
}

#[test]
fn staticaster_nomads_redirects_converge_before_temple_altisaur() {
    assert_staticaster_redirects_converge(None);
}

#[test]
fn staticaster_nomads_redirects_converge_through_zhalfirin_crusader_before_temple_altisaur() {
    assert_staticaster_redirects_converge(Some("Zhalfirin Crusader"));
}

// CR 614.9 + CR 616.2 + CR 700.1 + CR 615.10. Both points from Staticaster
// reach the same Dinosaur before Altisaur prevents all but one, even if the
// second point first redirects to another creature.
fn assert_staticaster_redirects_converge(intermediate: Option<&str>) {
    use engine::types::ability::TargetRef::Object;

    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
    let [first, second] =
        [(); 2].map(|()| scenario.add_real_card(P1, "Nomads en-Kor", Zone::Battlefield, db));
    let dinosaur = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Temple Altisaur", Zone::Battlefield, db);
    let crusader = intermediate.map(|name| {
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2],
        );
        scenario.add_real_card(P1, name, Zone::Battlefield, db)
    });
    let mut runner = scenario.build();

    // CR 117.3b + CR 117.3d. P0 passes to P1 for each activation.
    let redirects = [(first, dinosaur), (second, crusader.unwrap_or(dinosaur))];
    for (from, to) in redirects
        .into_iter()
        .chain(crusader.map(|id| (id, dinosaur)))
    {
        runner.act(GameAction::PassPriority).unwrap();
        runner.activate(from, 0).target_object(to).resolve();
    }
    let outcome = runner.activate(source, 0).target_object(first).resolve();
    let state = runner.state();
    assert_eq!(state.objects[&dinosaur].damage_marked(Reader::Outside), 1);
    assert_single_hit(outcome.events(), source, Object(dinosaur), 1);
    assert_eq!(
        prevention_events(outcome.events()),
        [(source, &Object(dinosaur), 1)]
    );
    for id in [first, second].into_iter().chain(crusader) {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(state.objects[&id].damage_marked(Reader::Outside), 0);
    }
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.pending_replacement.is_none());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// CR 608.2f + CR 614.9 + CR 700.1: both points redirected to Bears belong
/// to the same damage event for Jade Monolith, even across an ordering choice.
#[test]
fn staticaster_preserves_jade_monolith_redirect_across_replacement_choice() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
    let [first, second] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Nomads en-Kor", Zone::Battlefield, db));
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let jade = scenario.add_real_card(P0, "Jade Monolith", Zone::Battlefield, db);
    let passage = scenario.add_real_card(P0, "Shielded Passage", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2],
    );
    let mut runner = scenario.build();

    let activation = runner.activate(jade, 0).target_object(bears).resolve();
    assert!(matches!(
        activation.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P0, options, .. } if options.contains(&source)
    ));
    runner
        .act(GameAction::ChooseDamageSource { source })
        .unwrap();
    for nomads in [first, second] {
        runner.activate(nomads, 0).target_object(bears).resolve();
    }
    runner.cast(passage).target_object(second).resolve();

    // CR 616.1 + CR 616.2: Jade already applies to the first redirected
    // point when P0 chooses how to handle the second Nomads' damage.
    let life_before = runner.life(P0);
    let damage = runner.activate(source, 0).target_object(first).resolve();
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidate_count: 2,
        candidates,
        ..
    } = damage.final_waiting_for()
    else {
        panic!("expected a replacement choice for the second Nomads");
    };
    assert!(candidates
        .iter()
        .any(|candidate| candidate.description == "Prevent damage with Shielded Passage"));
    let index = candidates
        .iter()
        .position(|candidate| {
            candidate.source_id == second && candidate.description == "One-shot damage replacement"
        })
        .expect("the second Nomads must offer its redirect");
    runner.act(GameAction::ChooseReplacement { index }).unwrap();

    assert_eq!(runner.life(P0), life_before - 2);
    let state = runner.state();
    for id in [bears, first, second] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(state.objects[&id].damage_marked(Reader::Outside), 0);
    }
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}
