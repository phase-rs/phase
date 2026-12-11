//! Regression for Nadu's granted MaxTimesPerTurn trigger through Lavaspur Boots.
//!
//! Nadu grants the targeting trigger to each creature separately, and each
//! recipient's ability owns its own "twice each turn" limit. The limit comes from
//! parsing Nadu's printed Oracle text (issue #9694). Each Equip activation below
//! uses the production targeting and trigger-collection pipeline.

use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{ChoiceType, ChosenAttribute, TriggerConstraint};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const NADU_ORACLE: &str = "Flying\nCreatures you control have \"Whenever this creature becomes the target of a spell or ability, reveal the top card of your library. If it's a land card, put it onto the battlefield. Otherwise, put it into your hand. This ability triggers only twice each turn.\"";
const LAVASPUR_BOOTS_ORACLE: &str =
    "Equipped creature gets +1/+0 and has haste and ward {1}.\nEquip {1}";

#[test]
fn nadu_granted_trigger_has_independent_max_times_caps_per_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..9)
            .map(|_| {
                ManaUnit::new(
                    ManaType::Colorless,
                    engine::types::identifiers::ObjectId(0),
                    false,
                    vec![],
                )
            })
            .collect(),
    );
    // Placed bottom-first so the library top reads Forest, Island, Grizzly Bears,
    // Mountain, Plains, Swamp, Island, Mountain, Plains. Grizzly Bears is a
    // nonland sitting among the first six admitted reveals, so Nadu's nonland
    // branch must route it to hand instead of the battlefield.
    for name in [
        "Plains", "Mountain", "Island", "Swamp", "Plains", "Mountain",
    ] {
        scenario.add_land_to_library_top(P0, name);
    }
    // Grizzly Bears is a printed 2/2 Creature — Bear (CR 205.3m).
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    scenario.add_land_to_library_top(P0, "Island");
    scenario.add_land_to_library_top(P0, "Forest");

    scenario.add_creature_from_oracle(P0, "Nadu, Winged Wisdom", 3, 4, NADU_ORACLE);
    let first_target = scenario.add_vanilla(P0, 1, 1);
    let second_target = scenario.add_vanilla(P0, 1, 1);
    let third_target = scenario.add_vanilla(P0, 1, 1);
    let boots = scenario
        .add_creature(P0, "Lavaspur Boots", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(LAVASPUR_BOOTS_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&boots].abilities.len(),
        1,
        "Lavaspur Boots must expose its Equip ability"
    );
    for target in [first_target, second_target, third_target] {
        assert!(
            runner.state().objects[&target]
                .trigger_definitions
                .as_slice()
                .iter()
                .any(|entry| matches!(
                    entry.definition.constraint,
                    Some(TriggerConstraint::MaxTimesPerTurn { max: 2 })
                )),
            "Nadu must grant its targeting trigger with MaxTimesPerTurn=2"
        );
    }
    for target in [
        first_target,
        second_target,
        third_target,
        first_target,
        second_target,
        third_target,
        first_target,
        second_target,
        third_target,
    ] {
        runner.activate(boots, 0).target_object(target).resolve();
    }

    let counts = &runner.state().trigger_fire_counts_this_turn;
    assert_eq!(
        counts.values().sum::<u32>(),
        6,
        "Nadu's granted trigger must fire twice for each creature targeted by Equip"
    );
    assert_eq!(
        counts.len(),
        3,
        "each recipient must own an independent MaxTimesPerTurn ledger entry"
    );
    assert!(
        counts.values().all(|count| *count == 2),
        "each recipient's granted trigger must retain two uses"
    );
    // Reach-guard: five of the six resolved triggers revealed lands that entered
    // the battlefield, and the sixth revealed the nonland Grizzly Bears.
    assert_eq!(
        battlefield_land_count(runner.state(), P0),
        5,
        "each resolved Nadu trigger with a revealed land must put it onto the battlefield"
    );
    let grizzly = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Grizzly Bears")
        .expect("Grizzly Bears must have been revealed from the library");
    assert_eq!(
        grizzly.zone,
        Zone::Hand,
        "a revealed nonland must go to its owner's hand"
    );
    // After the per-creature cap is reached, further Equip targeting must not
    // reveal or remove the next library card.
    let library_top = runner.state().players[P0.0 as usize].library[0];
    assert_eq!(
        runner.state().objects[&library_top].name,
        "Island",
        "subsequent targeting after the cap must leave the next card on top of the library"
    );
}

fn battlefield_land_count(state: &GameState, player: PlayerId) -> usize {
    state
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.controller == player
                && object.card_types.core_types.contains(&CoreType::Land)
        })
        .count()
}

const ROAMING_THRONE_ORACLE: &str = "Ward {2}\nAs this creature enters, choose a creature type.\nThis creature is the chosen type in addition to its other types.\nIf a triggered ability of another creature you control of the chosen type triggers, it triggers an additional time.";

/// Pass priority until a prompt appears or the stack is empty.
fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..60 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::Priority { .. } if !state.stack.is_empty() => {
                let _unused = runner.act(GameAction::PassPriority);
            }
            _ => return,
        }
    }
    panic!("the stack never paused or emptied");
}

/// Cast Roaming Throne from hand and choose Bird as the creature type.
fn cast_throne_choose_bird(runner: &mut GameRunner, throne: ObjectId) {
    let cast = runner.cast(throne);
    let commit = cast.commit();
    drop(commit);
    pass_until_prompt(runner);
    // Answer the "choose a creature type" prompt from Roaming Throne's replacement effect.
    let state = runner.state();
    if let WaitingFor::NamedChoice {
        choice_type: ChoiceType::CreatureType { .. },
        ..
    } = &state.waiting_for
    {
        let _unused = runner.act(GameAction::ChooseOption {
            choice: "Bird".to_string(),
        });
    }
    pass_until_prompt(runner);
}

#[test]
fn nadu_roaming_throne_respects_max_times_per_turn() {
    // Two-player game: P0 controls Nadu, Lavaspur Boots, and Roaming Throne (choosing Bird).
    // P1 is the opponent.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..12)
            .map(|_| {
                ManaUnit::new(
                    ManaType::Colorless,
                    engine::types::identifiers::ObjectId(0),
                    false,
                    vec![],
                )
            })
            .collect(),
    );
    // Library: 5 lands, then Grizzly Bears, then 2 lands.
    // First Equip (2 firings) should reveal 2 lands → battlefield.
    // Second Equip should produce 0 firings (cap reached).
    for name in ["Plains", "Island", "Swamp", "Mountain", "Forest"] {
        scenario.add_land_to_library_top(P0, name);
    }
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    scenario.add_land_to_library_top(P0, "Island");
    scenario.add_land_to_library_top(P0, "Forest");

    // P0's permanents: Nadu and Lavaspur Boots on battlefield, Roaming Throne in hand.
    // Nadu is a Bird Wizard — add Bird subtype so Roaming Throne's IsChosenCreatureType matches.
    let nadu = scenario
        .add_creature_from_oracle(P0, "Nadu, Winged Wisdom", 3, 4, NADU_ORACLE)
        .with_subtypes(vec!["Bird", "Wizard"])
        .id();
    let boots = scenario
        .add_creature(P0, "Lavaspur Boots", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(LAVASPUR_BOOTS_ORACLE)
        .id();
    let throne = scenario
        .add_creature_to_hand_from_oracle(P0, "Roaming Throne", 4, 4, ROAMING_THRONE_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());

    // Cast Roaming Throne from hand, choosing Bird as the creature type.
    cast_throne_choose_bird(&mut runner, throne);
    evaluate_layers(runner.state_mut());

    // Verify Throne chose Bird.
    let throne_obj = runner.state().objects.get(&throne).unwrap();
    assert!(
        throne_obj
            .chosen_attributes
            .iter()
            .any(|a| matches!(a, ChosenAttribute::CreatureType(t) if t == "Bird")),
        "Roaming Throne must have chosen Bird"
    );

    // Verify Throne has DoubleTriggers static ability.
    let has_doubler = throne_obj.static_definitions.iter_all().any(|def| {
        matches!(
            def.mode,
            engine::types::statics::StaticMode::DoubleTriggers { .. }
        )
    });
    assert!(
        has_doubler,
        "Roaming Throne must have DoubleTriggers static ability"
    );

    // Nadu's granted trigger on Nadu should have MaxTimesPerTurn=2.
    let nadu_obj = runner.state().objects.get(&nadu).unwrap();
    let nadu_key = nadu_obj
        .trigger_definitions
        .as_slice()
        .iter()
        .find(|entry| {
            matches!(
                entry.definition.constraint,
                Some(TriggerConstraint::MaxTimesPerTurn { max: 2 })
            )
        })
        .map(|entry| nadu_obj.trigger_definition_ref(entry))
        .expect("Nadu must have granted trigger with MaxTimesPerTurn");

    // Activate Equip targeting Nadu twice.
    // First activation: should produce 2 firings (original + Roaming Throne double).
    // Both should reveal lands and put them on battlefield.
    // Second activation: should produce 0 firings (cap of 2 reached).

    runner.activate(boots, 0).target_object(nadu).resolve();

    // After first Equip: should have 2 firings recorded (original + doubled), 2 lands on battlefield.
    let counts_after_first = runner.state().trigger_fire_counts_this_turn.clone();
    let nadu_count_after_first = counts_after_first.get(&nadu_key).copied().unwrap_or(0);
    assert_eq!(
        nadu_count_after_first, 2,
        "After first Equip, Nadu's trigger must have fired twice (original + Roaming Throne double), got {}",
        nadu_count_after_first
    );
    assert_eq!(
        battlefield_land_count(runner.state(), P0),
        2,
        "First Equip's two firings must reveal two lands"
    );

    runner.activate(boots, 0).target_object(nadu).resolve();

    // After second Equip: should still have 2 firings (cap reached), no additional lands.
    let counts_after_second = runner.state().trigger_fire_counts_this_turn.clone();
    let nadu_count_after_second = counts_after_second.get(&nadu_key).copied().unwrap_or(0);
    assert_eq!(
        nadu_count_after_second, 2,
        "After second Equip, Nadu's trigger must still be at cap of 2, got {}",
        nadu_count_after_second
    );
    assert_eq!(
        battlefield_land_count(runner.state(), P0),
        2,
        "Second Equip must produce zero firings (cap reached)"
    );

    // The next library card should be Grizzly Bears (nonland), still on top.
    let library_top = runner.state().players[P0.0 as usize].library[0];
    assert_eq!(
        runner.state().objects[&library_top].name,
        "Grizzly Bears",
        "second Equip must not reveal or remove the next card"
    );
}
