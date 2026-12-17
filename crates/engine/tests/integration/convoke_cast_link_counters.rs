//! CR 400.7d + CR 702.51c: a permanent spell's abilities read the creatures that convoked it
//! after it resolves, though the spell itself left the stack.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::counter::CounterType;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ANCIENT_IMPERIOSAUR: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nTrample, ward {2}\nThis creature enters with two +1/+1 counters on it for each creature that convoked it.";

#[test]
fn venerated_loxodon_counters_go_to_its_convokers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [a, b, c] = ["Bear A", "Bear B", "Bear C"].map(|name| {
        scenario
            .add_creature(P0, name, 2, 2)
            .with_color(vec![ManaColor::White])
            .id()
    });
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    let mut runner = scenario.build();
    // The printed {4}{W} becomes {1}{W} so the two convokers pay all of it.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 1,
    };
    let object = runner.state_mut().objects.get_mut(&loxodon).unwrap();
    object.mana_cost = cost.clone();
    object.base_mana_cost = cost;
    runner.cast(loxodon).convoke_with(&[a, b]).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&loxodon].zone, Zone::Battlefield);
    let counters = |id| {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!([counters(a), counters(b), counters(c)], [1, 1, 0]);
}

#[test]
fn ancient_imperiosaur_enters_with_two_counters_per_convoker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let convoker = scenario
        .add_creature(P0, "Bear", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let imperiosaur = {
        let mut builder = scenario.add_creature_to_hand(P0, "Ancient Imperiosaur", 6, 6);
        builder
            .from_oracle_text_with_keywords(&["Convoke", "Trample", "Ward"], ANCIENT_IMPERIOSAUR);
        // The printed {5}{G}{G} becomes {G} so the one convoker pays all of it.
        builder.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        builder.id()
    };
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&imperiosaur]
            .keywords
            .contains(&Keyword::Convoke),
        "reach: the spell has convoke"
    );
    runner.cast(imperiosaur).convoke_with(&[convoker]).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&imperiosaur].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&imperiosaur]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(2)
    );
}
