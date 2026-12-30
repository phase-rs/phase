//! Oathkeeper, Takeno's Daisho — "Equipped creature gets +3/+1. Whenever
//! equipped creature dies, return that card to the battlefield under your
//! control if it's a Samurai card. When Oathkeeper is put into a graveyard from
//! the battlefield, exile equipped creature. Equip {2}" (CR 608.2c + CR 400.7e).
//!
//! These tests drive the dies trigger through the real zone-change and trigger
//! pipeline: a Samurai returns to the battlefield under the Equipment's
//! controller, and a non-Samurai stays in the graveyard.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::triggers::process_triggers;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::card_type::CoreType;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const OATHKEEPER: &str = "Equipped creature gets +3/+1.\nWhenever equipped creature dies, return that card to the battlefield under your control if it's a Samurai card.\nWhen Oathkeeper is put into a graveyard from the battlefield, exile equipped creature.\nEquip {2}";

fn setup(is_samurai: bool) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut equip =
        scenario.add_artifact_from_oracle(P0, "Oathkeeper, Takeno's Daisho", OATHKEEPER);
    equip.with_subtypes(vec!["Equipment"]);
    let equip_id = equip.id();
    let creature_id = if is_samurai {
        let mut c = scenario.add_creature(P0, "Devoted Retainer", 1, 1);
        c.with_subtypes(vec!["Human", "Samurai"]);
        c.id()
    } else {
        let mut c = scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        c.with_subtypes(vec!["Bear"]);
        c.id()
    };
    let mut runner = scenario.build();
    let state = runner.state_mut();
    if let Some(obj) = state.objects.get_mut(&equip_id) {
        if !obj.card_types.core_types.contains(&CoreType::Artifact) {
            obj.card_types.core_types.push(CoreType::Artifact);
        }
        obj.attached_to = Some(engine::game::game_object::AttachTarget::Object(creature_id));
        obj.base_card_types = obj.card_types.clone();
    }
    if let Some(obj) = state.objects.get_mut(&creature_id) {
        obj.attachments.push(equip_id);
    }
    (runner, creature_id)
}

fn kill_creature(runner: &mut GameRunner, creature_id: ObjectId) {
    let mut events = Vec::new();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(creature_id, Zone::Graveyard, creature_id),
        &mut events
    ));
    process_triggers(runner.state_mut(), &events);
    runner.advance_until_stack_empty();
}

#[test]
fn oathkeeper_returns_equipped_samurai_when_it_dies() {
    let (mut runner, retainer) = setup(true);
    kill_creature(&mut runner, retainer);

    assert_eq!(
        runner.state().objects[&retainer].zone,
        Zone::Battlefield,
        "equipped Samurai returns to the battlefield when it dies; state waiting_for={:?}, log={:?}",
        runner.state().waiting_for,
        runner
            .state()
            .objects
            .values()
            .find(|o| o.name.contains("Oathkeeper"))
            .map(|o| &o.trigger_definitions)
    );
    assert_eq!(
        runner.state().objects[&retainer].controller,
        P0,
        "returns under Oathkeeper's controller"
    );
}

#[test]
fn oathkeeper_leaves_equipped_non_samurai_in_graveyard() {
    let (mut runner, bear) = setup(false);
    kill_creature(&mut runner, bear);

    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "non-Samurai stays in the graveyard"
    );
}
