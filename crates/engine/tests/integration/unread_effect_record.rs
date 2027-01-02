//! A game records each card whose ability it can't read, also when nothing of the ability is read.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const HORN: &str =
    "{2}, {T}: Prevent all combat damage that would be dealt by target creature this turn.";
const HYMN: &str =
    "Count the number of cards in your library. Your life total becomes that number.";
const ILLUSION: &str = "You choose how each player votes this turn.\nDraw a card.";
const COUNTERSPELL: &str = "Counter target spell.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const DISPLAY: &str = "Choose one \u{2014}\n\u{2022} Destroy target blue or black noncreature permanent.\n\u{2022} Permanents you control can't be the targets of blue or black spells your opponents control this turn.";
const LINK: &str = "Enchant creature\nAll damage that would be dealt to enchanted creature is dealt to its controller instead.";
const MURDER: &str = "Destroy target creature.";
const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn begins_unread(state: &GameState, card: ObjectId) -> bool {
    is_unread(state, card, 0)
}

fn is_unread(state: &GameState, card: ObjectId, ability: usize) -> bool {
    matches!(
        *state.objects[&card].abilities[ability].effect,
        Effect::Unimplemented { .. }
    )
}

/// `player`, who has priority or gets it next, casts `spell` at `target` and lets it resolve.
fn respond(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, target: ObjectId) {
    if runner.state().priority_player != player {
        runner.act(GameAction::PassPriority).expect("a pass");
    }
    runner.cast(spell).target_object(target).commit();
    while runner.state().stack.iter().any(|entry| entry.id == spell) {
        runner.act(GameAction::PassPriority).expect("a pass");
    }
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

/// CR 701.6a: a countered spell doesn't resolve.
#[test]
fn a_countered_spell_is_not_recorded() {
    let mut scenario = main_phase();
    let hymn = scenario
        .add_spell_to_hand_from_oracle(P0, "Invincible Hymn", false, HYMN)
        .id();
    let counterspell = scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL)
        .id();
    let mut runner = scenario.build();
    assert!(begins_unread(runner.state(), hymn));
    runner.cast(hymn).commit();
    respond(&mut runner, P1, counterspell, hymn);
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&hymn].zone, Zone::Graveyard);
    assert!(recorded(state).is_empty());
}

/// CR 707.10: a copy of the spell resolves as the spell does.
#[test]
fn a_spell_is_recorded_when_it_or_its_copy_resolves() {
    let mut scenario = main_phase();
    let hymn = scenario
        .add_spell_to_hand_from_oracle(P0, "Invincible Hymn", false, HYMN)
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .id();
    let counterspell = scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL)
        .id();
    let mut runner = scenario.build();
    assert!(begins_unread(runner.state(), hymn));
    runner.cast(hymn).commit();
    respond(&mut runner, P0, twincast, hymn);
    assert_eq!(runner.state().stack.len(), 2, "the spell and its copy");
    assert!(recorded(runner.state()).is_empty());
    respond(&mut runner, P1, counterspell, hymn);
    assert_eq!(runner.state().stack.len(), 1, "the copy");
    assert!(recorded(runner.state()).is_empty());
    runner.resolve_top();
    assert_eq!(recorded(runner.state()), ["Invincible Hymn"]);
}

/// CR 700.2a: only the mode chosen is an instruction of the spell.
#[test]
fn the_chosen_mode_is_recorded() {
    for (mode, expected) in [(0, &[][..]), (1, &["Display of Dominance"])] {
        let db = shared_card_db().expect("the card fixture");
        let mut scenario = main_phase();
        let display = scenario
            .add_spell_to_hand_from_oracle(P0, "Display of Dominance", true, DISPLAY)
            .id();
        let necropotence = scenario.add_real_card(P1, "Necropotence", Zone::Battlefield, db);
        let mut runner = scenario.build();
        assert!(!is_unread(runner.state(), display, 0));
        assert!(is_unread(runner.state(), display, 1));
        let cast = runner.cast(display).modes(&[mode]);
        let cast = if mode == 0 {
            cast.target_object(necropotence)
        } else {
            cast
        };
        let outcome = cast.resolve();
        let state = outcome.state();
        assert_eq!(state.battlefield.contains(&necropotence), mode == 1);
        assert_eq!(recorded(state), expected, "mode {mode}");
    }
}

/// CR 608.2b: an Aura whose creature is gone doesn't resolve.
#[test]
fn an_unread_aura_without_its_creature_is_not_recorded() {
    for (is_destroyed, expected) in [(true, &[][..]), (false, &["Treacherous Link"])] {
        let mut scenario = main_phase();
        let bears = scenario.add_vanilla(P1, 2, 2);
        let link = scenario
            .add_spell_to_hand(P0, "Treacherous Link", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], LINK)
            .id();
        let murder = scenario
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let mut runner = scenario.build();
        assert!(begins_unread(runner.state(), link));
        runner.cast(link).target_object(bears).commit();
        if is_destroyed {
            respond(&mut runner, P1, murder, bears);
        }
        runner.advance_until_stack_empty();
        let state = runner.state();
        assert_eq!(state.battlefield.contains(&link), !is_destroyed);
        assert_eq!(recorded(state), expected);
    }
}
