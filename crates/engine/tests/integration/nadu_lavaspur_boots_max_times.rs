//! Regression for Nadu's granted MaxTimesPerTurn trigger through Lavaspur Boots.
//!
//! Nadu grants the targeting trigger to each creature separately, and each
//! recipient's ability owns its own "twice each turn" limit. The limit comes from
//! parsing Nadu's printed Oracle text (issue #9694). Each Equip activation below
//! uses the production targeting and trigger-collection pipeline. The cap's
//! interaction with trigger doublers is in `trigger_doubling_firing_limits`.

use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::TriggerConstraint;
use engine::types::card_type::CoreType;
use engine::types::game_state::GameState;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const NADU_ORACLE: &str = "Flying\nCreatures you control have \"Whenever this creature becomes the target of a spell or ability, reveal the top card of your library. If it's a land card, put it onto the battlefield. Otherwise, put it into your hand. This ability triggers only twice each turn.\"";
const LAVASPUR_BOOTS_ORACLE: &str =
    "Equipped creature gets +1/+0 and has haste and ward {1}.\nEquip {1}";

#[test]
fn nadu_granted_trigger_has_independent_max_times_caps_per_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..9)
            .map(|_| {
                ManaUnit::new(
                    ManaType::Colorless,
                    engine::types::identifiers::ObjectId(0),
                    false,
                    vec![],
                )
            })
            .collect(),
    );
    // Placed bottom-first so the library top reads Forest, Island, Grizzly Bears,
    // Mountain, Plains, Swamp, Island, Mountain, Plains. Grizzly Bears is a
    // nonland sitting among the first six admitted reveals, so Nadu's nonland
    // branch must route it to hand instead of the battlefield.
    for name in [
        "Plains", "Mountain", "Island", "Swamp", "Plains", "Mountain",
    ] {
        scenario.add_land_to_library_top(P0, name);
    }
    // Grizzly Bears is a printed 2/2 Creature — Bear (CR 205.3m).
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    scenario.add_land_to_library_top(P0, "Island");
    scenario.add_land_to_library_top(P0, "Forest");

    scenario.add_creature_from_oracle(P0, "Nadu, Winged Wisdom", 3, 4, NADU_ORACLE);
    let first_target = scenario.add_vanilla(P0, 1, 1);
    let second_target = scenario.add_vanilla(P0, 1, 1);
    let third_target = scenario.add_vanilla(P0, 1, 1);
    let boots = scenario
        .add_creature(P0, "Lavaspur Boots", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(LAVASPUR_BOOTS_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&boots].abilities.len(),
        1,
        "Lavaspur Boots must expose its Equip ability"
    );
    for target in [first_target, second_target, third_target] {
        assert!(
            runner.state().objects[&target]
                .trigger_definitions
                .as_slice()
                .iter()
                .any(|entry| matches!(
                    entry.definition.constraint,
                    Some(TriggerConstraint::MaxTimesPerTurn { max: 2 })
                )),
            "Nadu must grant its targeting trigger with MaxTimesPerTurn=2"
        );
    }
    for target in [
        first_target,
        second_target,
        third_target,
        first_target,
        second_target,
        third_target,
        first_target,
        second_target,
        third_target,
    ] {
        runner.activate(boots, 0).target_object(target).resolve();
    }

    let counts = &runner.state().trigger_fire_counts_this_turn;
    assert_eq!(
        counts.values().sum::<u32>(),
        6,
        "Nadu's granted trigger must fire twice for each creature targeted by Equip"
    );
    assert_eq!(
        counts.len(),
        3,
        "each recipient must own an independent MaxTimesPerTurn ledger entry"
    );
    assert!(
        counts.values().all(|count| *count == 2),
        "each recipient's granted trigger must retain two uses"
    );
    // Reach-guard: five of the six resolved triggers revealed lands that entered
    // the battlefield, and the sixth revealed the nonland Grizzly Bears.
    assert_eq!(
        battlefield_land_count(runner.state(), P0),
        5,
        "each resolved Nadu trigger with a revealed land must put it onto the battlefield"
    );
    let grizzly = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Grizzly Bears")
        .expect("Grizzly Bears must have been revealed from the library");
    assert_eq!(
        grizzly.zone,
        Zone::Hand,
        "a revealed nonland must go to its owner's hand"
    );
    // After the per-creature cap is reached, further Equip targeting must not
    // reveal or remove the next library card.
    let library_top = runner.state().players[P0.0 as usize].library[0];
    assert_eq!(
        runner.state().objects[&library_top].name,
        "Island",
        "subsequent targeting after the cap must leave the next card on top of the library"
    );
}

fn battlefield_land_count(state: &GameState, player: PlayerId) -> usize {
    state
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.controller == player
                && object.card_types.core_types.contains(&CoreType::Land)
        })
        .count()
}
