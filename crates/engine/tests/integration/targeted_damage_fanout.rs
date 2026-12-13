//! Runtime coverage for fixed-amount targeted fan-out damage.
//!
//! CR 115.1a + CR 115.10a: only the first creature is a declared target;
//! "each other" is a resolution-time population. CR 120.1 + CR 120.3: the
//! chosen creature receives the primary damage event once, while the matching
//! `DamageAll` population receives the secondary event.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const IZZET_STATICASTER_ORACLE: &str =
    "Haste.\n{T}: Izzet Staticaster deals 1 damage to target creature and each other creature with the same name as that creature.";
const AWE_STRIKE_ORACLE: &str =
    "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const GISELA_ORACLE: &str =
    "Flying\nIf a source would deal damage to an opponent or a permanent an opponent controls, that source deals double that damage to that player or permanent instead.\nIf a source would deal damage to you or a permanent you control, prevent half that damage, rounded up.";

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
    let outcome = runner.activate(source, 1).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 0);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
    assert_eq!(runner.life(P0), life_before + 2);

    runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
    let second = runner.activate(source, 1).target_object(target).resolve();
    assert_eq!(second.damage_marked(target), 1);
    assert_eq!(second.damage_marked(same_name), 1);
    assert_eq!(runner.life(P0), life_before + 2);
}

#[test]
fn oracle_text_joined_damage_preserves_prevention_through_replacement_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    scenario.add_creature_from_oracle(P0, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE);
    let (target, same_name, _, _) = target_board(&mut scenario);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE_ORACLE)
        .id();

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.cast(awe_strike).target_object(source).resolve();
    runner.activate(source, 1).target_object(target).resolve();

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let awe_index = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("replacement choice must retain its candidates")
        .candidates
        .iter()
        .position(|candidate| candidate.source == ObjectId(0))
        .expect("Awe Strike's pending replacement must be offered");
    runner
        .act(GameAction::ChooseReplacement { index: awe_index })
        .expect("choose Awe Strike before the other replacement");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        let next_awe_index = runner
            .state()
            .pending_replacement
            .as_ref()
            .expect("the resumed fan-out choice must retain its candidates")
            .candidates
            .iter()
            .position(|candidate| candidate.source == ObjectId(0))
            .expect("Awe Strike must remain eligible for the joined source run");
        runner
            .act(GameAction::ChooseReplacement {
                index: next_awe_index,
            })
            .expect("choose Awe Strike for the remaining fan-out portion");
    }

    assert_eq!(runner.state().objects[&target].damage_marked, 0);
    assert_eq!(runner.state().objects[&same_name].damage_marked, 0);
    assert_eq!(runner.life(P0), life_before + 2);
}
