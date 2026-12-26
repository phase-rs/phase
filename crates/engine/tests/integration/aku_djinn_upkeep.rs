use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::PlayerId;

const AKU_DJINN_ORACLE: &str =
    "Trample\nAt the beginning of your upkeep, put a +1/+1 counter on each creature each opponent controls.";

// CR 503.1a: the upkeep trigger goes on the stack before priority.
// CR 102.3: both opposing players count and teammates do not. CR 115.10a + CR 702.11b:
// the mass effect can put a counter on a creature with hexproof.
#[test]
fn upkeep_counters_all_opposing_creatures_without_targeting_them() {
    let opponent = PlayerId(2);
    let other_opponent = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::Untap);
    let djinn = scenario
        .add_creature_from_oracle(P0, "Aku Djinn", 5, 6, AKU_DJINN_ORACLE)
        .id();
    let teammate = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let protected = scenario
        .add_creature(opponent, "Gladecover Scout", 1, 1)
        .with_keyword(Keyword::Hexproof)
        .id();
    let other_creature = scenario
        .add_creature(other_opponent, "Grizzly Bears", 2, 2)
        .id();
    let land = scenario.add_land(opponent, "Forest").id();
    let mut runner = scenario.build();

    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().phase, Phase::Upkeep);
    let recipients = [djinn, teammate, protected, other_creature, land];
    assert_eq!(
        recipients.map(|id| {
            runner.state().objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or_default()
        }),
        [0, 0, 1, 1, 0]
    );
}
