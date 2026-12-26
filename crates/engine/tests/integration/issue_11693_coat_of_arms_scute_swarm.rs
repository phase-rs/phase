//! Issue #11693: Coat of Arms left creatures already on the battlefield with stale power and
//! toughness when another creature of their type entered.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// CR 611.3a + CR 613.4c: Coat of Arms' bonus isn't locked in, so when Scute Swarm's landfall
/// creates a copy of itself, the original Insect gets +1/+1 for the copy just as the copy does for
/// the original.
#[test]
fn coat_of_arms_updates_the_original_scute_swarm_when_its_copy_enters() {
    let db =
        shared_card_db().expect("card database must be available for the Coat of Arms regression");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Coat of Arms", Zone::Battlefield, db);
    let original = scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    // CR 205.3m: deck loading seeds the creature-type vocabulary that "shares a creature type"
    // reads; the scenario loads no deck.
    runner
        .state_mut()
        .all_creature_types
        .push("Insect".to_string());

    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("the seventh Forest is playable");
    let pt = |state: &engine::types::game_state::GameState, id: ObjectId| {
        (
            state.objects[&id].power(Reader::Outside),
            state.objects[&id].toughness(Reader::Outside),
        )
    };
    assert_eq!(
        runner.state().stack.len(),
        1,
        "landfall must be on the stack"
    );
    assert_eq!(
        pt(runner.state(), original),
        (Some(1), Some(1)),
        "alone, the original shares a type with no other creature"
    );

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "landfall must resolve");

    let state = runner.state();
    let scutes: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == "Scute Swarm")
        .collect();
    assert_eq!(scutes.len(), 2, "landfall must create a copy: {scutes:?}");
    assert_eq!(
        pt(runner.state(), original),
        (Some(2), Some(2)),
        "the original must count the copy that just entered"
    );
    for id in scutes {
        assert_eq!(pt(runner.state(), id), (Some(2), Some(2)), "Scute {id:?}");
    }
}
