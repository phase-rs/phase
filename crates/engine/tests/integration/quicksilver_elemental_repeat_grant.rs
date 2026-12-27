//! Issue #12626: two resolved grants of the same ability are two instances
//! (CR 113.2c), each with its own "activate only once each turn" limit
//! (CR 602.5b). Quicksilver Elemental's ruling (2004-10-04) allows collecting
//! abilities from "the same creature more than once".

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::CastPaymentMode;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The Elemental's indices of the abilities it gained from Wall of Roots.
fn wall_instances(runner: &GameRunner, elemental: ObjectId) -> Vec<usize> {
    runner.state().objects[&elemental]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| matches!(ability.effect.as_ref(), Effect::Mana { .. }))
        .map(|(index, _)| index)
        .collect()
}

fn gain_abilities_of(runner: &mut GameRunner, elemental: ObjectId, donor: ObjectId) {
    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::Blue,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.activate(elemental, 0).target_object(donor).resolve();
}

fn activate(runner: &mut GameRunner, elemental: ObjectId, ability_index: usize) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: elemental,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_ok()
}

fn wall_counters(runner: &GameRunner, elemental: ObjectId) -> u32 {
    let counter = CounterType::PowerToughness {
        power: 0,
        toughness: -1,
    };
    runner.state().objects[&elemental]
        .counters(Reader::Outside)
        .get(&counter)
        .copied()
        .unwrap_or(0)
}

#[test]
fn same_creature_gained_twice_gives_two_once_each_turn_instances() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P0, "Wall of Roots", Zone::Battlefield, db);
    let mut runner = scenario.build();

    gain_abilities_of(&mut runner, elemental, wall);
    let first = wall_instances(&runner, elemental);
    assert_eq!(first.len(), 1, "one grant gives one instance");
    assert!(activate(&mut runner, elemental, first[0]));
    assert!(
        !activate(&mut runner, elemental, first[0]),
        "CR 602.5b: the single instance is spent"
    );

    gain_abilities_of(&mut runner, elemental, wall);
    let both = wall_instances(&runner, elemental);
    assert_eq!(
        both.len(),
        2,
        "CR 113.2c: the second grant is a new instance"
    );
    assert!(
        !activate(&mut runner, elemental, both[0]),
        "the first instance stays spent after the second grant"
    );
    assert!(activate(&mut runner, elemental, both[1]));
    assert!(!activate(&mut runner, elemental, both[1]));
    assert_eq!(wall_counters(&runner, elemental), 2);
}
