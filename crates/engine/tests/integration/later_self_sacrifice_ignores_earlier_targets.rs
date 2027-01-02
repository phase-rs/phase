//! "Sacrifice this" after a targeted instruction sacrifices the source, not the
//! earlier target.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GOBLIN_CANNON: &str =
    "{2}: This artifact deals 1 damage to any target. Sacrifice this artifact.";

/// CR 700.7 + CR 608.2c: "this artifact" is the Cannon, whoever controls the
/// creature it damaged.
#[test]
fn goblin_cannon_sacrifices_itself_not_the_creature_it_damaged() {
    for creature_controller in [P0, P1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(P0, vec![mana.clone(), mana]);
        let cannon = scenario
            .add_artifact_from_oracle(P0, "Goblin Cannon", GOBLIN_CANNON)
            .id();
        let creature = scenario
            .add_creature(creature_controller, "Grizzly Bears", 2, 2)
            .id();
        let mut runner = scenario.build();

        let outcome = runner.activate(cannon, 0).target_object(creature).resolve();

        assert_eq!(
            outcome.damage_marked(creature),
            1,
            "{creature_controller:?}"
        );
        assert_eq!(
            outcome.zone_of(creature),
            Zone::Battlefield,
            "{creature_controller:?}"
        );
        assert_eq!(
            outcome.zone_of(cannon),
            Zone::Graveyard,
            "{creature_controller:?}"
        );
    }
}
