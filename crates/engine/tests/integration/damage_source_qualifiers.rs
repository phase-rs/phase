//! Damage effects limited to a class of sources: "colorless sources",
//! "non-Human sources" and "any source you control".
//!
//! Prodigal Pyromancer is a red Human Wizard; Rod of Ruin is a colorless
//! artifact with no creature type. Each deals 1 damage from its own ability.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const ROD_OF_RUIN: &str = "{3}, {T}: This artifact deals 1 damage to any target.";
const LITHOMANCERS_FOCUS: &str = "Target creature gets +2/+2 until end of turn. Prevent all damage that would be dealt to that creature this turn by colorless sources.";
const REPEL_THE_ABOMINABLE: &str =
    "Prevent all damage that would be dealt this turn by non-Human sources.";
const QUEST_FOR_PURE_FLAME: &str = "Whenever a source you control deals damage to an opponent, you may put a quest counter on this enchantment.\nRemove four quest counters from this enchantment and sacrifice it: If any source you control would deal damage to a permanent or player this turn, it deals double that damage to that permanent or player instead.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn pyromancer(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .with_subtypes(vec!["Human", "Wizard"])
        .with_color(vec![ManaColor::Red])
        .id()
}

/// Rod of Ruin under P0's control with the mana to use it.
fn rod(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    scenario
        .add_artifact_from_oracle(P0, "Rod of Ruin", ROD_OF_RUIN)
        .id()
}

fn life_lost_to(runner: &mut GameRunner, source: ObjectId) -> i32 {
    let before = runner.life(P1);
    runner.activate(source, 0).target_player(P1).resolve();
    before - runner.life(P1)
}

#[test]
fn lithomancers_focus_prevents_damage_from_colorless_sources_only() {
    let mut scenario = scenario();
    let pyromancer = pyromancer(&mut scenario, P0);
    let rod = rod(&mut scenario);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let focus = scenario
        .add_spell_to_hand_from_oracle(P0, "Lithomancer's Focus", true, LITHOMANCERS_FOCUS)
        .id();
    let mut runner = scenario.build();
    runner.cast(focus).target_object(giant).resolve();
    assert_eq!(
        runner.state().objects[&giant].power(Reader::Outside),
        Some(5)
    );

    runner.activate(rod, 0).target_object(giant).resolve();
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        0
    );
    runner
        .activate(pyromancer, 0)
        .target_object(giant)
        .resolve();
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        1
    );
}

#[test]
fn repel_the_abominable_lets_human_sources_deal_damage() {
    let mut scenario = scenario();
    let pyromancer = pyromancer(&mut scenario, P0);
    let rod = rod(&mut scenario);
    let repel = scenario
        .add_spell_to_hand_from_oracle(P0, "Repel the Abominable", true, REPEL_THE_ABOMINABLE)
        .id();
    let mut runner = scenario.build();
    runner.cast(repel).resolve();

    assert_eq!(life_lost_to(&mut runner, rod), 0);
    assert_eq!(life_lost_to(&mut runner, pyromancer), 1);
}

#[test]
fn quest_for_pure_flame_doubles_damage_from_any_source_you_control() {
    let mut scenario = scenario();
    let mine = pyromancer(&mut scenario, P0);
    let theirs = pyromancer(&mut scenario, P1);
    let rod = rod(&mut scenario);
    let quest = scenario
        .add_enchantment_from_oracle(P0, "Quest for Pure Flame", QUEST_FOR_PURE_FLAME)
        .id();
    scenario.with_counter(quest, CounterType::Generic("quest".to_string()), 4);
    let mut runner = scenario.build();
    runner.activate(quest, 0).resolve();
    assert!(!runner.state().battlefield.contains(&quest));

    assert_eq!(life_lost_to(&mut runner, mine), 2);
    assert_eq!(life_lost_to(&mut runner, rod), 2);

    runner
        .act(GameAction::PassPriority)
        .expect("P1 gets priority");
    let before = runner.life(P0);
    runner.activate(theirs, 0).target_player(P0).resolve();
    assert_eq!(before - runner.life(P0), 1);
}
