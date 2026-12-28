use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastingVariant, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SHADOW: &str = "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.";
const CRUCIBLE: &str = "You may play lands from your graveyard.";
const THINK_TWICE: &str = "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const ENDSTONE: &str = "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.";
const HORN: &str = "Whenever a player plays a land, that player draws a card.";

fn shadow_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadow = scenario
        .add_enchantment_from_oracle(P0, "Shadow of the Goblin", SHADOW)
        .id();
    (scenario, shadow)
}

fn shadow_triggers_on_stack(runner: &GameRunner, shadow: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(entry.kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == shadow)
        })
        .count()
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id: runner.state().objects[&land].card_id,
        })
        .expect("play the land");
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

fn resolve_land_triggers(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn shadow_triggers_on_land_played_from_graveyard() {
    let (mut scenario, shadow) = shadow_scenario();
    scenario.add_artifact_from_oracle(P0, "Crucible of Worlds", CRUCIBLE);
    let forest = scenario
        .add_land_to_graveyard(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let mut runner = scenario.build();

    let life = runner.life(P1);
    play_land(&mut runner, forest);
    // CR 603.2c + CR 701.18b: The land play is one triggering event.
    assert_eq!(shadow_triggers_on_stack(&runner, shadow), 1);
    resolve_land_triggers(&mut runner);
    assert_eq!(runner.life(P1), life - 1);
}

#[test]
fn shadow_ignores_land_played_from_hand() {
    let (mut scenario, shadow) = shadow_scenario();
    scenario.add_artifact_from_oracle(P0, "Crucible of Worlds", CRUCIBLE);
    let forest = scenario
        .add_land_to_hand(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let mut runner = scenario.build();

    let life = runner.life(P1);
    play_land(&mut runner, forest);
    // CR 603.2 + CR 701.18b: The origin is part of the trigger event.
    assert_eq!(shadow_triggers_on_stack(&runner, shadow), 0);
    resolve_land_triggers(&mut runner);
    assert_eq!(runner.life(P1), life);
}

#[test]
fn shadow_triggers_on_flashback_but_ignores_cast_from_hand() {
    let (mut scenario, _) = shadow_scenario();
    let kobolds = scenario
        .add_creature_to_hand(P0, "Kobolds of Kher Keep", 0, 1)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let think_twice = scenario
        .add_spell_to_graveyard(P0, "Think Twice", true)
        .from_oracle_text_with_keywords(&["Flashback"], THINK_TWICE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id();
    scenario.with_library_top(P0, &["Forest"]);
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Colorless, ManaType::Blue]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();

    let hand_cast = runner.cast(kobolds).resolve();
    hand_cast.assert_zone(&[kobolds], Zone::Battlefield);
    hand_cast.assert_life_delta(P1, 0);
    let flashback = runner
        .cast(think_twice)
        .casting_variant(CastingVariant::Flashback)
        .resolve();
    // CR 702.34a: A spell cast with flashback goes to exile as it leaves the stack.
    flashback.assert_zone(&[think_twice], Zone::Exile);
    flashback.assert_hand_drawn(P0, 1);
    flashback.assert_life_delta(P1, -1);
    assert!(flashback.state().stack.is_empty());
    assert!(matches!(
        flashback.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn endstone_draws_once_for_each_kind_of_play() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_artifact_from_oracle(P0, "The Endstone", ENDSTONE)
        .as_legendary();
    let forest = scenario
        .add_land_to_hand(P0, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let kobolds = scenario
        .add_creature_to_hand(P0, "Kobolds of Kher Keep", 0, 1)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let spell_draw = scenario.add_card_to_library_top(P0, "Island");
    let land_draw = scenario.add_card_to_library_top(P0, "Forest");
    let mut runner = scenario.build();

    play_land(&mut runner, forest);
    // CR 603.2c + CR 701.18b: Each play triggers the ability once.
    assert_eq!(runner.state().stack.len(), 1);
    resolve_land_triggers(&mut runner);
    assert_eq!(runner.state().objects[&land_draw].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&spell_draw].zone, Zone::Library);

    let cast = runner.cast(kobolds).resolve();
    cast.assert_hand_drawn(P0, 1);
    cast.assert_zone(&[kobolds], Zone::Battlefield);
    cast.assert_zone(&[spell_draw], Zone::Hand);
    assert!(cast.state().stack.is_empty());
    assert!(matches!(
        cast.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn horn_of_greed_draws_for_the_player_who_played_the_land() {
    for player in [P0, P1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_artifact_from_oracle(P0, "Horn of Greed", HORN);
        let forest = scenario
            .add_land_to_hand(player, "Forest")
            .as_basic()
            .with_subtypes(vec!["Forest"])
            .id();
        let player_draw = scenario.add_card_to_library_top(player, "Island");
        let other = if player == P0 { P1 } else { P0 };
        let other_draw = scenario.add_card_to_library_top(other, "Mountain");
        let mut runner = scenario.build();
        runner.state_mut().active_player = player;
        runner.state_mut().priority_player = player;
        runner.state_mut().waiting_for = WaitingFor::Priority { player };

        play_land(&mut runner, forest);
        assert_eq!(runner.state().stack.len(), 1);
        resolve_land_triggers(&mut runner);
        assert_eq!(runner.state().objects[&player_draw].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&other_draw].zone, Zone::Library);
    }
}
