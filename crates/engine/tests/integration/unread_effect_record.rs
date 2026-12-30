//! A game records each card whose ability it can't read, also when nothing of the ability is read.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::Effect;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;

const HORN: &str =
    "{2}, {T}: Prevent all combat damage that would be dealt by target creature this turn.";
const HYMN: &str =
    "Count the number of cards in your library. Your life total becomes that number.";
const ILLUSION: &str = "You choose how each player votes this turn.\nDraw a card.";
const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn begins_unread(state: &GameState, card: ObjectId) -> bool {
    matches!(
        *state.objects[&card].abilities[0].effect,
        Effect::Unimplemented { .. }
    )
}

fn recorded(state: &GameState) -> Vec<&str> {
    state
        .unimplemented_oracle_ids
        .iter()
        .map(String::as_str)
        .collect()
}

#[test]
fn an_activated_ability_that_is_wholly_unread_is_recorded() {
    let mut scenario = main_phase();
    let horn = scenario
        .add_artifact_from_oracle(P0, "Horn of Deafening", HORN)
        .id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    assert!(begins_unread(runner.state(), horn));
    let outcome = runner.activate(horn, 0).resolve();
    let state = outcome.state();
    assert!(state.objects[&horn].tapped, "the ability was activated");
    assert_eq!(recorded(state), ["Horn of Deafening"]);
}

#[test]
fn a_spell_whose_first_instruction_is_unread_is_recorded() {
    for (name, instant, text) in [
        ("Invincible Hymn", false, HYMN),
        ("Illusion of Choice", true, ILLUSION),
    ] {
        let mut scenario = main_phase();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, instant, text)
            .id();
        let mut runner = scenario.build();
        assert!(begins_unread(runner.state(), spell), "{name}");
        let outcome = runner.cast(spell).resolve();
        assert_eq!(recorded(outcome.state()), [name]);
    }
}

#[test]
fn a_permanent_spell_that_is_read_is_not_recorded() {
    let mut scenario = main_phase();
    let bears = scenario.add_vanilla(P1, 2, 2);
    let aura = scenario
        .add_spell_to_hand(P0, "Holy Strength", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], HOLY_STRENGTH)
        .id();
    let bear_card = scenario
        .add_creature_to_hand(P0, "Runeclaw Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    runner.cast(aura).target_object(bears).resolve();
    let outcome = runner.cast(bear_card).resolve();
    let state = outcome.state();
    assert_eq!(state.objects[&bears].power(Reader::Outside), Some(3));
    assert!(state.battlefield.contains(&bear_card));
    assert!(recorded(state).is_empty());
}
