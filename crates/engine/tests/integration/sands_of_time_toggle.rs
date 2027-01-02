use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::phase::Phase;

const SANDS_OF_TIME_ORACLE: &str = "Each player skips their untap step.\nAt the beginning of each player's upkeep, that player simultaneously untaps each tapped artifact, creature, and land they control and taps each untapped artifact, creature, and land they control.";

// CR 608.2c: Sands of Time's simultaneous pair reads one pre-state — the
// trigger toggles its controller's artifacts, creatures, and lands (including
// itself) instead of tapping everything. P1's permanents pin the
// upkeep-player scoping: P0's trigger must not move them.
//
// NOTE: the test stays inside a single upkeep on purpose. Driving past it
// today dispatches P0's trigger a second time (a duplicate each-player
// dispatch on phase exit, outside this fix's reach — trigger dispatch, not
// parse synthesis), which would toggle the board back and mask the
// assertion. A second-upkeep stale-set leg belongs with that fix.
#[test]
fn sands_of_time_toggles_each_upkeep_including_itself() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let sands = scenario
        .add_artifact_from_oracle(P0, "Sands of Time", SANDS_OF_TIME_ORACLE)
        .id();
    let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let land = scenario.add_land(P0, "Forest").id();
    let artifact_creature = scenario
        .add_creature(P0, "Lead Golem", 3, 5)
        .as_artifact()
        .id();
    let foe_tapped = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let foe_untapped = scenario.add_land(P1, "Island").id();
    let mut runner = scenario.build();

    // The trigger fires unconditionally on entering upkeep (no
    // intervening-if), so the board is set after the trigger enqueues and
    // before it resolves.
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    for id in [sands, creature, foe_tapped] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    runner.advance_until_stack_empty();

    // P0's board toggles exactly (Sands includes itself); P1's does not move.
    let tapped = |id| runner.state().objects[&id].tapped;
    assert_eq!(
        [
            tapped(sands),
            tapped(creature),
            tapped(land),
            tapped(artifact_creature)
        ],
        [false, false, true, true],
        "P0's permanents toggle"
    );
    assert_eq!(
        [tapped(foe_tapped), tapped(foe_untapped)],
        [true, false],
        "P0's trigger leaves P1's permanents alone"
    );
}
