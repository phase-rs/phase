//! "For each <noun> <verbed> this way, create a token that's a copy of it"
//! makes one token per member (CR 608.2c + CR 707.2), not none and not one per
//! member for every member (phase issues #12956 and #8121).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HOUR_OF_ETERNITY: &str = "Exile X target creature cards from your graveyard. For each card exiled this way, create a token that's a copy of that card, except it's a 4/4 black Zombie.";
const FOGGY_SWAMP_VISIONS: &str = "As an additional cost to cast this spell, waterbend {X}. (While paying a waterbend cost, you can tap your artifacts and creatures to help. Each one pays for {1}.)\nExile X target creature cards from graveyards. For each creature card exiled this way, create a token that's a copy of it. At the beginning of your next end step, sacrifice those tokens.";
const MARCH_OF_PROGRESS: &str = "Choose target artifact creature you control. For each creature chosen this way, create a token that's a copy of it.\nOverload {6}{U} (You may cast this spell for its overload cost. If you do, change its text by replacing all instances of \"target\" with \"each.\")";
const RED_SUNS_TWILIGHT: &str = "Destroy up to X target artifacts. If X is 5 or more, for each artifact destroyed this way, create a token that's a copy of it. Those tokens gain haste. Exile them at the beginning of the next end step.";

const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

const ANOINTED_PROCESSION: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";
const LIQUIMETAL_COATING: &str =
    "{T}: Target permanent becomes an artifact in addition to its other types until end of turn.";
const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";
const ADAPTIVE_AUTOMATON: &str = "As this creature enters, choose a creature type.\nThis creature is the chosen type in addition to its other types.\nOther creatures you control of the chosen type get +1/+1.";

/// Enough mana of every color for any spell below.
fn fill_mana_pool(scenario: &mut GameScenario) {
    let mana = [ManaType::Blue, ManaType::Black, ManaType::Red]
        .into_iter()
        .flat_map(|color| (0..8).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![])))
        .collect();
    scenario.with_mana_pool(P0, mana);
}

fn x_cost(colored: &[ManaCostShard], x: usize, generic: u32) -> ManaCost {
    let mut shards = vec![ManaCostShard::X; x];
    shards.extend_from_slice(colored);
    ManaCost::Cost { shards, generic }
}

fn token_names(runner: &GameRunner) -> Vec<String> {
    let state = runner.state();
    let mut names: Vec<String> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token)
        .map(|object| object.name.clone())
        .collect();
    names.sort();
    names
}

fn free_sorcery(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Casts a spell that exiles two creature cards from P0's graveyard with X = 2.
fn graveyard_reanimation(name: &str, text: &str, cost: ManaCost) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(cost)
        .id();
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(spell)
        .x(2)
        .target_objects(&[giant, bears])
        .resolve();
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    runner
}

#[test]
fn hour_of_eternity_makes_one_zombie_copy_of_each_exiled_card() {
    let blue = ManaCostShard::Blue;
    let runner = graveyard_reanimation(
        "Hour of Eternity",
        HOUR_OF_ETERNITY,
        x_cost(&[blue, blue, blue], 2, 0),
    );
    assert_eq!(token_names(&runner), ["Grizzly Bears", "Hill Giant"]);
}

#[test]
fn foggy_swamp_visions_makes_one_copy_of_each_and_sacrifices_them() {
    let black = ManaCostShard::Black;
    let mut runner = graveyard_reanimation(
        "Foggy Swamp Visions",
        FOGGY_SWAMP_VISIONS,
        x_cost(&[black, black], 0, 1),
    );
    assert_eq!(token_names(&runner), ["Grizzly Bears", "Hill Giant"]);

    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();
    assert_eq!(token_names(&runner), Vec::<String>::new());
}

/// CR 603.7c: "those tokens" is empty when the spell exiled nothing, so the
/// delayed sacrifice must not pick up tokens some other spell made.
#[test]
fn foggy_swamp_visions_for_zero_sacrifices_no_other_tokens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let earlier = free_sorcery(&mut scenario, "Raise the Alarm", RAISE_THE_ALARM);
    let black = ManaCostShard::Black;
    let visions = scenario
        .add_spell_to_hand_from_oracle(P0, "Foggy Swamp Visions", false, FOGGY_SWAMP_VISIONS)
        .with_mana_cost(x_cost(&[black, black], 0, 1))
        .id();
    let later = free_sorcery(&mut scenario, "Raise the Alarm", RAISE_THE_ALARM);
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(earlier).resolve();
    runner.cast(visions).x(0).resolve();
    assert_eq!(runner.state().objects[&visions].zone, Zone::Graveyard);
    runner.cast(later).resolve();
    assert_eq!(token_names(&runner).len(), 4);

    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();
    assert_eq!(token_names(&runner).len(), 4);
}

/// Advances to the end step and lets the delayed sacrifice resolve.
fn resolve_end_step(runner: &mut GameRunner) {
    runner.advance_to_phase(Phase::End);
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
}

/// CR 603.7c + CR 110.2: the cards are an opponent's, the copies are yours, and
/// "those tokens" takes exactly the copies, not a token made afterwards.
#[test]
fn foggy_swamp_visions_sacrifices_only_its_copies_of_an_opponents_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let black = ManaCostShard::Black;
    let visions = scenario
        .add_spell_to_hand_from_oracle(P0, "Foggy Swamp Visions", false, FOGGY_SWAMP_VISIONS)
        .with_mana_cost(x_cost(&[black, black], 0, 1))
        .id();
    let later = free_sorcery(&mut scenario, "Raise the Alarm", RAISE_THE_ALARM);
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(visions)
        .x(2)
        .target_objects(&[giant, bears])
        .resolve();
    assert_eq!(token_names(&runner), ["Grizzly Bears", "Hill Giant"]);
    let state = runner.state();
    assert!(state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .all(|object| object.controller == P0));
    runner.cast(later).resolve();
    assert_eq!(token_names(&runner).len(), 4);

    resolve_end_step(&mut runner);
    assert_eq!(token_names(&runner), ["Soldier", "Soldier"]);
}

/// CR 614.1a + CR 603.7c: a token doubler's extra copies are among "those
/// tokens" too.
#[test]
fn foggy_swamp_visions_sacrifices_doubled_copies() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Anointed Procession", ANOINTED_PROCESSION);
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let black = ManaCostShard::Black;
    let visions = scenario
        .add_spell_to_hand_from_oracle(P0, "Foggy Swamp Visions", false, FOGGY_SWAMP_VISIONS)
        .with_mana_cost(x_cost(&[black, black], 0, 1))
        .id();
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(visions)
        .x(2)
        .target_objects(&[giant, bears])
        .resolve();
    assert_eq!(
        token_names(&runner),
        ["Grizzly Bears", "Grizzly Bears", "Hill Giant", "Hill Giant"]
    );

    resolve_end_step(&mut runner);
    assert_eq!(token_names(&runner), Vec::<String>::new());
}

/// A copy that stops to ask "as this creature enters" must still be followed by
/// the next copy, and both must be sacrificed.
#[test]
fn foggy_swamp_visions_resumes_after_each_copys_entry_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let automatons = [0, 1].map(|_| {
        scenario
            .add_creature_to_graveyard(P0, "Adaptive Automaton", 2, 2)
            .as_artifact_creature()
            .from_oracle_text(ADAPTIVE_AUTOMATON)
            .id()
    });
    let black = ManaCostShard::Black;
    let visions = scenario
        .add_spell_to_hand_from_oracle(P0, "Foggy Swamp Visions", false, FOGGY_SWAMP_VISIONS)
        .with_mana_cost(x_cost(&[black, black], 0, 1))
        .id();
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(visions)
        .x(2)
        .target_objects(&automatons)
        .resolve();
    for creature_type in ["Elf", "Giant"] {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseOption {
                choice: creature_type.to_string(),
            })
            .expect("choose a creature type");
    }
    assert_eq!(
        token_names(&runner),
        ["Adaptive Automaton", "Adaptive Automaton"]
    );

    resolve_end_step(&mut runner);
    assert_eq!(token_names(&runner), Vec::<String>::new());
}

fn artifact_creatures(scenario: &mut GameScenario) -> [ObjectId; 2] {
    let myr = scenario
        .add_creature(P0, "Myr", 1, 1)
        .as_artifact_creature()
        .id();
    let golem = scenario
        .add_creature(P0, "Golem", 3, 3)
        .as_artifact_creature()
        .id();
    [myr, golem]
}

#[test]
fn march_of_progress_copies_the_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [_, golem] = artifact_creatures(&mut scenario);
    let spell = free_sorcery(&mut scenario, "March of Progress", MARCH_OF_PROGRESS);
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[golem]).resolve();

    assert_eq!(token_names(&runner), ["Golem"]);
}

#[test]
fn overloaded_march_of_progress_copies_each_artifact_creature_you_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    artifact_creatures(&mut scenario);
    scenario
        .add_creature(P1, "Opposing Golem", 2, 2)
        .as_artifact_creature();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "March of Progress", false, MARCH_OF_PROGRESS)
        .with_mana_cost(x_cost(&[ManaCostShard::Blue], 0, 2))
        .with_keyword(Keyword::Overload(x_cost(&[ManaCostShard::Blue], 0, 6)))
        .id();
    // Seven mana: enough to overload, the only cost that copies more than one.
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();

    assert_eq!(token_names(&runner), ["Golem", "Myr"]);
}

#[test]
fn red_suns_twilight_skips_the_artifact_that_survived() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut targets: Vec<ObjectId> = ["Relic A", "Relic B", "Relic C", "Relic D"]
        .into_iter()
        .map(|name| scenario.add_creature(P1, name, 0, 0).as_artifact().id())
        .collect();
    targets.push(
        scenario
            .add_creature(P1, "Idol", 0, 0)
            .as_artifact()
            .with_keyword(Keyword::Indestructible)
            .id(),
    );
    let red = ManaCostShard::Red;
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Red Sun's Twilight", false, RED_SUNS_TWILIGHT)
        .with_mana_cost(x_cost(&[red, red], 1, 0))
        .id();
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(spell).x(5).target_objects(&targets).resolve();

    assert_eq!(
        token_names(&runner),
        ["Relic A", "Relic B", "Relic C", "Relic D"]
    );
}

/// CR 608.2h: "each artifact destroyed this way" is judged as the permanent was
/// when it was destroyed, even if only an effect had made it an artifact.
#[test]
fn red_suns_twilight_copies_a_creature_destroyed_while_it_was_an_artifact() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let coating = scenario
        .add_artifact_from_oracle(P0, "Liquimetal Coating", LIQUIMETAL_COATING)
        .id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let red = ManaCostShard::Red;
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Red Sun's Twilight", false, RED_SUNS_TWILIGHT)
        .with_mana_cost(x_cost(&[red, red], 1, 0))
        .id();
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(coating, 0).target_object(giant).resolve();
    runner.cast(spell).x(5).target_objects(&[giant]).resolve();

    assert_eq!(runner.state().objects[&giant].zone, Zone::Graveyard);
    assert_eq!(token_names(&runner), ["Hill Giant"]);
}

/// CR 608.2b + CR 608.2c: a card that leaves before the spell resolves was not
/// exiled "this way" and gets no copy.
#[test]
fn hour_of_eternity_makes_no_copy_of_a_card_removed_in_response() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let blue = ManaCostShard::Blue;
    let hour = scenario
        .add_spell_to_hand_from_oracle(P0, "Hour of Eternity", false, HOUR_OF_ETERNITY)
        .with_mana_cost(x_cost(&[blue, blue, blue], 2, 0))
        .id();
    let cremate = scenario
        .add_spell_to_hand_from_oracle(P1, "Cremate", true, CREMATE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P1, "Island");
    fill_mana_pool(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(hour)
        .x(2)
        .target_objects(&[giant, bears])
        .commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(cremate).target_object(giant).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&hour].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(token_names(&runner), ["Grizzly Bears"]);
}
