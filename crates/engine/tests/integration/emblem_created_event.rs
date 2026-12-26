use crate::support::shared_card_db;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{AbilityCost, Effect};
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

#[test]
fn wrenn_ultimate_emits_one_emblem_created() {
    let db = shared_card_db().expect("integration card fixture must load");
    let name = "Wrenn and Realmbreaker";
    let oracle = db
        .get_face_by_name(name)
        .expect("Wrenn is a printed card in the integration fixture")
        .oracle_text
        .as_deref()
        .expect("Wrenn has Oracle text");

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wrenn = scenario
        .add_planeswalker_from_oracle(P0, name, "Wrenn", 10, oracle)
        .id();

    let mut runner = scenario.build();
    assert!(runner.state().command_zone.is_empty());
    let ultimate = runner.state().objects[&wrenn]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Loyalty { amount: -7 })
            ) && matches!(ability.effect.as_ref(), Effect::CreateEmblem { .. })
        })
        .expect("Wrenn's printed ultimate is an emblem-creating loyalty ability");

    let outcome = runner.activate(wrenn, ultimate).resolve();

    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().command_zone.len(),
        1,
        "the printed ultimate must reach emblem creation"
    );
    let emblem = &runner.state().objects[&runner.state().command_zone[0]];
    assert!(emblem.is_emblem);
    assert_eq!(emblem.zone, Zone::Command);
    assert_eq!(emblem.owner, P0);
    assert_eq!(emblem.controller, P0);

    let events =
        serde_json::to_value(outcome.events()).expect("transition events serialize to JSON");
    let events = events
        .as_array()
        .expect("transition events are a JSON array");
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.get("type").and_then(serde_json::Value::as_str) == Some("EmblemCreated")
            })
            .count(),
        1,
        "one completed Wrenn ultimate must publish one EmblemCreated event: {events:?}"
    );
}
