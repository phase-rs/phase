use engine::analysis::ability_graph::{
    ability_graph_from_sources, AbilitySlot, AbilitySource, AxisKey,
};
use engine::database::synthesis::synthesize_planechase;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::layers::mark_layers_full;
use engine::game::planechase::{active_plane, reveal_starting_plane};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const SHADOW_PLAYERS: [PlayerId; 4] = [P0, P1, PlayerId(2), PlayerId(3)];
const SHADOW: &str = "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.";
const CRUCIBLE: &str = "You may play lands from your graveyard.";
const THINK_TWICE: &str = "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const ENDSTONE: &str = "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.";
const HORN: &str = "Whenever a player plays a land, that player draws a card.";
const DEMO_TABLES: &str = "Play the Game, See the World — When you planeswalk here, each player may search their library for a basic land card, put it into their hand, then shuffle.\nHere I Rule — Whenever you play a basic land card or a card with a Foundations or core set expansion symbol (Alpha counts!), draw a card.\nIgnite Your Spark — Whenever chaos ensues, you gain life equal to the number of years you've played Magic. Then planeswalk.";

fn shadow_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(4, 42);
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
fn shadow_triggers_only_on_its_controllers_graveyard_land_play() {
    for actor in [P0, P1] {
        let (mut scenario, shadow) = shadow_scenario();
        scenario.add_artifact_from_oracle(actor, "Crucible of Worlds", CRUCIBLE);
        let forest = scenario
            .add_land_to_graveyard(actor, "Forest")
            .as_basic()
            .with_subtypes(vec!["Forest"])
            .id();
        let mut runner = scenario.build();
        runner.state_mut().active_player = actor;
        runner.state_mut().priority_player = actor;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: actor };

        let life_before = SHADOW_PLAYERS.map(|player| runner.life(player));
        play_land(&mut runner, forest);
        // CR 109.5 + CR 603.2c: Only the controller's play triggers the ability, once.
        assert_eq!(
            shadow_triggers_on_stack(&runner, shadow),
            usize::from(actor == P0)
        );
        resolve_land_triggers(&mut runner);
        for (player, life) in SHADOW_PLAYERS.into_iter().zip(life_before) {
            let damage = i32::from(actor == P0 && player != P0);
            assert_eq!(
                runner.life(player),
                life - damage,
                "{actor:?} played, seat {player:?}"
            );
        }
    }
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

    let life_before = SHADOW_PLAYERS.map(|player| runner.life(player));
    play_land(&mut runner, forest);
    // CR 603.2 + CR 701.18b: The origin is part of the trigger event.
    assert_eq!(shadow_triggers_on_stack(&runner, shadow), 0);
    resolve_land_triggers(&mut runner);
    assert_eq!(
        SHADOW_PLAYERS.map(|player| runner.life(player)),
        life_before
    );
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
    for player in SHADOW_PLAYERS {
        hand_cast.assert_life_delta(player, 0);
    }
    let flashback = runner
        .cast(think_twice)
        .casting_variant(CastingVariant::Flashback)
        .resolve();
    // CR 702.34a: A spell cast with flashback goes to exile as it leaves the stack.
    flashback.assert_zone(&[think_twice], Zone::Exile);
    flashback.assert_hand_drawn(P0, 1);
    for player in SHADOW_PLAYERS {
        flashback.assert_life_delta(player, -i32::from(player != P0));
    }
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

#[test]
fn demo_tables_draws_once_for_a_basic_land_and_zero_for_an_unrelated_land() {
    let parsed = parse_oracle_text(
        DEMO_TABLES,
        "Demo Tables",
        &[],
        &["Plane".into()],
        &["MagicCon".into()],
    );
    let mut face = CardFace {
        name: "Demo Tables".into(),
        card_type: CardType {
            core_types: vec![CoreType::Plane],
            subtypes: vec!["MagicCon".into()],
            ..Default::default()
        },
        triggers: parsed.triggers,
        ..Default::default()
    };
    synthesize_planechase(&mut face);

    for (land_name, basic, expected_draws) in [("Forest", true, 1), ("Ancient Tomb", false, 0)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let mut land = scenario.add_land_to_hand(P0, land_name);
        if basic {
            land.as_basic().with_subtypes(vec!["Forest"]);
        }
        let land = land.id();
        let second_draw = scenario.add_card_to_library_top(P0, "Mountain");
        let first_draw = scenario.add_card_to_library_top(P0, "Island");
        let mut runner = scenario.build();
        let plane = create_planar_deck_card(runner.state_mut(), &face, P0);
        reveal_starting_plane(runner.state_mut());
        mark_layers_full(runner.state_mut());
        assert_eq!(active_plane(runner.state()), Some(plane));

        play_land(&mut runner, land);
        assert_eq!(runner.state().stack.len(), expected_draws, "{land_name}");
        resolve_land_triggers(&mut runner);
        let expected_zone = if expected_draws == 1 {
            Zone::Hand
        } else {
            Zone::Library
        };
        assert_eq!(
            runner.state().objects[&first_draw].zone,
            expected_zone,
            "{land_name}"
        );
        assert_eq!(
            runner.state().objects[&second_draw].zone,
            Zone::Library,
            "{land_name}"
        );
    }
}

#[test]
fn endstone_consumes_the_cast_axis_from_its_fused_play_trigger() {
    for (name, oracle_text, mode, requires_casts) in [
        ("The Endstone", ENDSTONE, TriggerMode::PlayCard, true),
        ("Horn of Greed", HORN, TriggerMode::LandPlayed, false),
    ] {
        let parsed = parse_oracle_text(oracle_text, name, &[], &["Artifact".into()], &[]);
        let face = CardFace {
            name: name.into(),
            card_type: CardType {
                core_types: vec![CoreType::Artifact],
                ..Default::default()
            },
            triggers: parsed.triggers,
            ..Default::default()
        };
        assert_eq!(face.triggers[0].mode, mode, "{name}");
        let graph = ability_graph_from_sources(&[AbilitySource::from(&face)]);
        let play = graph
            .node_weights()
            .find(|node| node.origin.slot == AbilitySlot::Trigger(0))
            .expect("the graph must include the play trigger");
        assert_eq!(
            play.requires.contains(&AxisKey::Casts),
            requires_casts,
            "{name}"
        );
    }
}
