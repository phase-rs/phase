//! "with all creature types" / "gains all creature types" is a layer-4 type
//! change (CR 205.3 + CR 613.1d), not a granted Changeling keyword (layer 6).
//! A lord whose first application is in layer 6 (Lord of Atlantis: +1/+1 and
//! islandwalk) fixes its affected set there (CR 613.6), so the type must already
//! be in place — and the animated land must never carry the keyword.

use engine::game::scenario::{GameScenario, P0};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;

const MUTAVAULT: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's still a land.";
const LORD_OF_ATLANTIS: &str = "Other Merfolk get +1/+1 and have islandwalk.";

#[test]
fn animated_mutavault_is_in_an_earlier_lords_set_without_changeling_keyword() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    {
        let mut lord =
            scenario.add_creature_from_oracle(P0, "Lord of Atlantis", 2, 2, LORD_OF_ATLANTIS);
        lord.with_subtypes(vec!["Merfolk"]);
    }
    let vault = scenario
        .add_land_from_oracle(P0, "Mutavault", MUTAVAULT)
        .id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Goblin".to_string(), "Merfolk".to_string()];

    runner.activate(vault, 1).resolve();
    runner.advance_until_stack_empty();

    let obj = &runner.state().objects[&vault];
    assert!(obj.card_types.subtypes.iter().any(|s| s == "Merfolk"));
    // CR 613.6: in the lord's set, so 2/2 + 1/+1.
    assert_eq!((obj.power, obj.toughness), (Some(3), Some(3)));
    assert!(
        obj.has_keyword(&Keyword::Landwalk("Island".to_string())),
        "lord's islandwalk must reach the animated land"
    );
    // Mutavault ruling: it has all creature types but not the changeling ability.
    assert!(!obj.has_keyword(&Keyword::Changeling));
}
