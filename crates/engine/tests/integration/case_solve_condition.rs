//! CR 720.3a end-to-end: a Case whose "To solve" condition is a general
//! game-state condition (here "you have no cards in hand", as on Case of the
//! Crimson Pulse) auto-solves at the controller's end step once the condition
//! is met.
//!
//! Before this change `parse_solve_condition` decomposed only the bespoke
//! "you control no <subtype>" phrasing into `SolveCondition::ObjectCount`;
//! every other condition fell to the inert `SolveCondition::Text`, whose
//! evaluator arm returns `false`, so the Case never solved. Routing the
//! parse through the single condition authority (`parse_inner_condition`)
//! produces a `SolveCondition::Condition { condition }` that the end-step
//! evaluator hands to `layers::evaluate_condition` (CR 720.3a).
//!
//! These tests drive the real engine pipeline (build → synthesized end-step
//! `SolveCase` trigger → `TriggerCondition::SolveConditionMet` →
//! `Effect::SolveCase` → `is_solved`), not a hand-constructed expected state.
//! Reverting the parser/evaluator change makes the solve condition parse to
//! `Text` and the positive assertion (`is_solved == true`) flips to false.

use std::sync::{Arc, LazyLock};

use super::rules::{GameRunner, GameScenario, Phase, P0, P1};
use engine::database::card_db::CardDatabase;
use engine::game::game_object::GameObject;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, EffectKind, TargetRef, TriggerConstraint};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CopiedCardData, PersistedGameState, PersistedRestoreFinalization, ReplacementChoiceKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::Value;

// CR 720.3a: "To solve" is a general game-state condition; "Solved" grants a
// dummy keyword-only ability so the line parses, but only the solve trigger
// matters for these assertions.
const CRIMSON_PULSE_LIKE: &str =
    "To solve \u{2014} You have no cards in hand.\nSolved \u{2014} {T}: Add {R}.";

fn is_solved(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .objects
        .get(&id)
        .expect("Case object still present")
        .case_state
        .as_ref()
        .is_some_and(|case| case.is_solved)
}

fn build_case(scenario: &mut GameScenario) -> ObjectId {
    // A Case is an Enchantment with the "Case" subtype. The subtype/type must be
    // set BEFORE `from_oracle_text`, because the parse + synthesis pipeline gates
    // both the solve-condition decomposition and the auto-solve trigger on the
    // "Case" subtype.
    let mut builder = scenario.add_creature(P0, "Test Case", 0, 0);
    builder
        .as_enchantment()
        .with_subtypes(vec!["Case"])
        .from_oracle_text(CRIMSON_PULSE_LIKE);
    builder.id()
}

#[test]
fn case_auto_solves_at_end_step_when_condition_met() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P0 has an empty hand by default — the "you have no cards in hand"
    // condition is met.
    let case = build_case(&mut scenario);

    let mut runner = scenario.build();
    assert!(
        !is_solved(&runner, case),
        "Case starts unsolved before its end step"
    );

    // Advance to (and through) P0's end step; the synthesized auto-solve trigger
    // fires, its `SolveConditionMet` predicate evaluates the hand-size condition
    // via `layers::evaluate_condition`, and `Effect::SolveCase` flips `is_solved`.
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    assert!(
        is_solved(&runner, case),
        "Case must auto-solve at end step when 'you have no cards in hand' is met (CR 720.3a)"
    );
}

#[test]
fn case_does_not_solve_when_condition_unmet() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Give P0 a card in hand so the "you have no cards in hand" condition is NOT met.
    scenario.add_card_to_hand(P0, "Filler Card");
    let case = build_case(&mut scenario);

    let mut runner = scenario.build();
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    assert!(runner.state().objects[&case].case_state.is_some());
    assert!(
        !is_solved(&runner, case),
        "Case must NOT solve while the solve condition is unmet (CR 720.3a — condition gate)"
    );
}

const CRIMSON_PULSE: &str = "Case of the Crimson Pulse";
const COPY_ENCHANTMENT: &str = "Copy Enchantment";

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> =
        LazyLock::new(|| Arc::new(CardDatabase::from_integration_fixture_cached().unwrap()));
    &DB
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    runner
}

fn save(runner: &GameRunner) -> Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()
}

fn reload(saved: Value) -> GameRunner {
    let state = serde_json::from_str::<PersistedGameState>(&saved.to_string())
        .expect("decode the save")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("prepare the restore")
        .finalize_after_rehydration(|state| {
            state
                .format_config
                .validate_for_player_count(state.players.len() as u8)?;
            state.all_card_names = db().card_names();
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .expect("finalize the restore");
    GameRunner::from_state(state)
}

fn save_without_copied_solve_condition(runner: &GameRunner, copy: ObjectId) -> Value {
    let mut saved = save(runner);
    let board = &mut saved["state"];
    board["objects"][copy.0.to_string()]
        .as_object_mut()
        .unwrap()
        .remove("copied_solve_condition")
        .expect("current saves store the object's copied condition");
    let mut removed = 0;
    for effect in board["transient_continuous_effects"]
        .as_array_mut()
        .unwrap()
    {
        for modification in effect["modifications"].as_array_mut().unwrap() {
            if modification["type"] == "CopyValues" {
                assert_eq!(modification["values"]["name"], CRIMSON_PULSE);
                modification["values"]
                    .as_object_mut()
                    .unwrap()
                    .remove("solve_condition")
                    .expect("current saves store the copy effect's condition");
                removed += 1;
            }
        }
    }
    assert_eq!(removed, 1, "the legacy save still has the copy effect");
    assert!(
        age_solve_triggers(&mut saved) > 0,
        "the legacy save has solve triggers"
    );
    saved
}

/// Give every saved solve trigger the form older saves hold: no turn limit and
/// the earlier description. Returns how many it changed.
fn age_solve_triggers(value: &mut Value) -> usize {
    match value {
        Value::Object(map) => {
            let mut aged = 0;
            if map
                .get("condition")
                .is_some_and(|condition| condition["type"] == "SolveConditionMet")
            {
                map.insert("constraint".into(), Value::Null);
                map.insert(
                    "description".into(),
                    "CR 719.2: Case auto-solve at end step".into(),
                );
                aged += 1;
            }
            aged + map.values_mut().map(age_solve_triggers).sum::<usize>()
        }
        Value::Array(items) => items.iter_mut().map(age_solve_triggers).sum(),
        _ => 0,
    }
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)].hand.len()
}

fn has_solve_ability(object: &GameObject) -> bool {
    object.trigger_definitions.iter_all().any(|entry| {
        entry
            .definition()
            .execute
            .as_ref()
            .is_some_and(|ability| matches!(ability.effect.as_ref(), Effect::SolveCase))
    })
}

fn has_solve_on_stack(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| {
        entry.source_id == id
            && entry
                .ability()
                .is_some_and(|ability| matches!(ability.effect, Effect::SolveCase))
    })
}

fn assert_unsolved_crimson_pulse(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    // CR 707.2a + CR 720.3b: the copy has the solve ability, not the donor's designation.
    assert_eq!(object.name, CRIMSON_PULSE);
    assert!(has_solve_ability(object));
    assert!(!is_solved(runner, id));
}

fn crimson_pulse_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let original = scenario.add_real_card(P0, CRIMSON_PULSE, Zone::Battlefield, db());
    (scenario, original)
}

fn solve_original(runner: &mut GameRunner, original: ObjectId) {
    assert_unsolved_crimson_pulse(runner, original);
    assert_eq!(hand_count(runner, P0), 0);
    runner.advance_to_end_step();
    assert_eq!(runner.state().active_player, P0);
    assert!(has_solve_on_stack(runner, original));
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert!(is_solved(runner, original));
}

fn copy_enchantment_scenario() -> (GameScenario, ObjectId, ObjectId, [ObjectId; 2]) {
    let (mut scenario, original) = crimson_pulse_scenario();
    let copy = scenario.add_real_card(P1, COPY_ENCHANTMENT, Zone::Hand, db());
    for _ in 0..3 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    }
    // Discard the turn draw to the Case's ETB; the two draws can be cast for {0}.
    scenario.add_real_card(P1, "Island", Zone::Library, db());
    let drawn = [
        scenario.add_real_card(P1, "Bone Saw", Zone::Library, db()),
        scenario.add_real_card(P1, "Bone Saw", Zone::Library, db()),
    ];
    (scenario, original, copy, drawn)
}

fn assert_copy_branch_choice(runner: &GameRunner, copy: ObjectId) {
    // CR 614.1c + CR 614.12a: Copy Enchantment makes its optional choice before entry.
    let WaitingFor::ReplacementChoice {
        player: P1,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Copy Enchantment's optional replacement: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2, "accept and decline");
    assert!(candidates
        .iter()
        .all(|candidate| candidate.source_id == copy));
}

fn cast_copy_enchantment(runner: &mut GameRunner, copy: ObjectId, original: ObjectId) {
    assert!(is_solved(runner, original));
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.cast(copy).commit();
    runner.pass_both_players();
    assert_copy_branch_choice(runner, copy);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    let WaitingFor::CopyTargetChoice {
        player: P1,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the choice of enchantment: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, copy);
    assert_eq!(valid_targets.as_slice(), &[original]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_unsolved_crimson_pulse(runner, copy);
}

fn cast_bone_saws(runner: &mut GameRunner, drawn: [ObjectId; 2]) {
    for card in drawn {
        runner
            .cast(card)
            .resolve()
            .assert_zone(&[card], Zone::Battlefield);
    }
    assert_settled(runner);
    assert_eq!(hand_count(runner, P1), 0);
}

#[test]
fn copy_enchantment_solves_only_with_an_empty_hand_live_and_after_restore() {
    let (scenario, original, copy, drawn) = copy_enchantment_scenario();
    let mut live = build(scenario);
    solve_original(&mut live, original);
    cast_copy_enchantment(&mut live, copy, original);

    for branch in ["live", "current save", "save without copied condition"] {
        let board = match branch {
            "live" => GameRunner::from_state(live.state().clone()),
            "current save" => reload(save(&live)),
            _ => {
                let board = reload(save_without_copied_solve_condition(&live, copy));
                // CR 720.3a: the printed Case takes the current trigger from card data.
                let constraints: Vec<_> = board.state().objects[&original]
                    .trigger_definitions
                    .iter_all()
                    .map(|entry| entry.definition())
                    .filter(|trigger| {
                        trigger.execute.as_ref().is_some_and(|ability| {
                            matches!(ability.effect.as_ref(), Effect::SolveCase)
                        })
                    })
                    .map(|trigger| trigger.constraint.clone())
                    .collect();
                assert_eq!(
                    constraints,
                    [Some(TriggerConstraint::OnlyDuringYourTurn)],
                    "{branch}: one solve trigger, limited to its controller's turn"
                );
                board
            }
        };
        for empty_hand in [true, false] {
            let mut runner = GameRunner::from_state(board.state().clone());
            assert!(is_solved(&runner, original), "{branch}: donor stays solved");
            assert_unsolved_crimson_pulse(&runner, copy);
            assert_eq!(hand_count(&runner, P1), 2, "{branch}: Case ETB drew two");
            if empty_hand {
                cast_bone_saws(&mut runner, drawn);
            }
            assert!(
                !is_solved(&runner, copy),
                "{branch}: still unsolved in main"
            );

            // CR 720.3a: the beginning of your end step checks the hand-size condition.
            runner.advance_to_end_step();
            assert_eq!(runner.state().phase, Phase::End);
            assert_eq!(runner.state().active_player, P1);
            assert_eq!(has_solve_on_stack(&runner, copy), empty_hand, "{branch}");
            assert!(
                !is_solved(&runner, copy),
                "{branch}: not solved before resolution"
            );
            runner.advance_until_stack_empty();
            assert_settled(&runner);
            assert_eq!(is_solved(&runner, copy), empty_hand, "{branch}");
        }
    }
}

#[test]
fn flicker_of_fate_returns_copy_enchantment_unsolved_when_it_declines_to_copy() {
    let (mut scenario, original, copy, drawn) = copy_enchantment_scenario();
    // Draw Flicker after P0's Case solves but before P1 reaches their end step.
    let book = scenario.add_real_card(P0, "Arcane Encyclopedia", Zone::Battlefield, db());
    let flicker = scenario.add_real_card(P0, "Flicker of Fate", Zone::Library, db());
    for _ in 0..5 {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    solve_original(&mut runner, original);
    runner
        .activate(book, 0)
        .resolve()
        .assert_zone(&[flicker], Zone::Hand);
    assert_settled(&runner);
    cast_copy_enchantment(&mut runner, copy, original);
    cast_bone_saws(&mut runner, drawn);
    runner.advance_to_end_step();
    assert!(has_solve_on_stack(&runner, copy));

    for (restore, solve_pending) in [(false, true), (false, false), (true, false)] {
        let mut runner = if restore {
            reload(save(&runner))
        } else {
            GameRunner::from_state(runner.state().clone())
        };
        assert_unsolved_crimson_pulse(&runner, copy);
        assert!(has_solve_on_stack(&runner, copy));
        if !solve_pending {
            runner.advance_until_stack_empty();
            assert_settled(&runner);
        }
        assert_eq!(is_solved(&runner, copy), !solve_pending);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ) {
            runner.pass_holding_team().unwrap();
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        let before = runner.state().objects[&copy].incarnation;
        runner.cast(flicker).target_object(copy).commit();
        runner.resolve_top();
        assert_copy_branch_choice(&runner, copy);
        runner
            .act(GameAction::ChooseReplacement { index: 1 })
            .unwrap();
        assert_eq!(has_solve_on_stack(&runner, copy), solve_pending);

        // CR 400.7 + CR 720.3b: the returned permanent is a new object. Entering clears the
        // designation too, so the reset on leaving is covered by the next test.
        let returned = &runner.state().objects[&copy];
        assert_eq!(runner.state().objects[&flicker].zone, Zone::Graveyard);
        assert_eq!(returned.zone, Zone::Battlefield);
        assert_ne!(returned.incarnation, before);
        assert_eq!(returned.name, COPY_ENCHANTMENT);
        assert!(!is_solved(&runner, copy));
        assert!(returned.copied_solve_condition.is_none());
        assert!(!has_solve_ability(returned));

        // CR 603.4: the solve recheck can't read this new incarnation as its source.
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert!(!is_solved(&runner, copy));
    }
}

/// CR 720.3b: a permanent stays solved only until it leaves the battlefield.
#[test]
fn a_solved_case_destroyed_is_no_longer_solved_in_the_graveyard() {
    let (mut scenario, original) = crimson_pulse_scenario();
    let disenchant = scenario.add_real_card(P1, "Disenchant", Zone::Hand, db());
    for _ in 0..2 {
        scenario.add_real_card(P1, "Plains", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    solve_original(&mut runner, original);
    runner.pass_holding_team().unwrap();
    runner.cast(disenchant).target_object(original).commit();
    runner.resolve_top();

    assert_eq!(runner.state().objects[&original].zone, Zone::Graveyard);
    assert!(
        !is_solved(&runner, original),
        "a card in the graveyard is not solved"
    );
}

#[test]
fn crimson_pulse_solves_under_mirrorweave_and_stays_solved_after_cleanup() {
    let (mut scenario, original) = crimson_pulse_scenario();
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let weave = scenario.add_real_card(P1, "Mirrorweave", Zone::Hand, db());
    for _ in 0..4 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(hand_count(&runner, P0), 0);
    assert_unsolved_crimson_pulse(&runner, original);
    assert!(has_solve_on_stack(&runner, original));

    // CR 613.1d: Opalescence makes Crimson Pulse a creature for Mirrorweave.
    let case = &runner.state().objects[&original];
    assert!(case.card_types.core_types.contains(&CoreType::Creature));
    let incarnation = case.incarnation;
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner.pass_holding_team().unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(weave).target_object(bears).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&weave].zone, Zone::Graveyard);
    let copy = &runner.state().objects[&original];
    assert_eq!(copy.name, "Grizzly Bears");
    assert_eq!(copy.incarnation, incarnation);
    assert!(!has_solve_ability(copy));
    assert!(has_solve_on_stack(&runner, original));
    assert!(!is_solved(&runner, original));

    // CR 603.4: recheck the pending trigger's condition, not the copy's text.
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&original].name, "Grizzly Bears");
    assert!(is_solved(&runner, original));

    // CR 514.2 + CR 720.3b: cleanup ends the copy, not the solve designation.
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    let reverted = &runner.state().objects[&original];
    assert_eq!(reverted.zone, Zone::Battlefield);
    assert_eq!(reverted.incarnation, incarnation);
    assert_eq!(reverted.name, CRIMSON_PULSE);
    assert!(has_solve_ability(reverted));
    assert!(is_solved(&runner, original));
}

/// CR 603.4 + CR 720.3a: the Mirror has the condition only while it is a copy of the Case. The
/// waiting solve trigger keeps it when the Mirror becomes a copy of something else.
#[test]
fn a_mirage_mirror_case_still_solves_after_it_becomes_a_copy_of_something_else() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let original = scenario.add_real_card(P1, CRIMSON_PULSE, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let weave = scenario.add_real_card(P1, "Mirrorweave", Zone::Hand, db());
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db());
    for player in [P0, P0, P1, P1, P1, P1] {
        scenario.add_real_card(player, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    runner.activate(mirror, 0).target_object(original).resolve();
    assert_settled(&runner);
    assert_unsolved_crimson_pulse(&runner, mirror);
    assert_eq!(hand_count(&runner, P0), 0);

    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert!(has_solve_on_stack(&runner, mirror));
    // CR 613.1d: Opalescence makes the copied Case a creature.
    let core_types = &runner.state().objects[&mirror].card_types.core_types;
    assert!(core_types.contains(&CoreType::Creature));
    runner.pass_holding_team().unwrap();
    runner.cast(weave).target_object(bears).commit();
    runner.resolve_top();

    let copy = &runner.state().objects[&mirror];
    assert_eq!(copy.name, "Grizzly Bears");
    assert!(copy.copied_solve_condition.is_none());
    let own = copy.case_state.as_ref();
    assert!(own.is_none_or(|case| case.solve_condition.is_none()));
    assert!(!is_solved(&runner, mirror));
    assert!(has_solve_on_stack(&runner, mirror));

    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(is_solved(&runner, mirror));
}

#[test]
fn mirage_mirror_retains_its_solved_designation_after_the_copy_expires() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let original = scenario.add_real_card(P1, CRIMSON_PULSE, Zone::Battlefield, db());
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db());
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    runner.activate(mirror, 0).target_object(original).resolve();
    assert_settled(&runner);
    assert_unsolved_crimson_pulse(&runner, mirror);
    let incarnation = runner.state().objects[&mirror].incarnation;
    assert_eq!(hand_count(&runner, P0), 0);

    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert!(has_solve_on_stack(&runner, mirror));
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(is_solved(&runner, mirror));

    // CR 514.2 + CR 720.3b: cleanup ends the copy, not the permanent's designation.
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    let reverted = &runner.state().objects[&mirror];
    assert_eq!(reverted.zone, Zone::Battlefield);
    assert_eq!(reverted.incarnation, incarnation);
    assert_eq!(reverted.name, "Mirage Mirror");
    assert!(reverted.copied_solve_condition.is_none());
    assert!(reverted
        .case_state
        .as_ref()
        .unwrap()
        .solve_condition
        .is_none());
    assert!(!has_solve_ability(reverted));
    assert!(is_solved(&runner, mirror));
}

#[test]
fn mythos_token_of_a_solved_case_solves_after_restore_without_the_original() {
    let (mut scenario, original) = crimson_pulse_scenario();
    let mythos = scenario.add_real_card(P1, "Mythos of Illuna", Zone::Hand, db());
    for _ in 0..4 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    }
    for _ in 0..2 {
        scenario.add_real_card(P1, "Plains", Zone::Battlefield, db());
    }
    scenario.add_real_card(P1, "Island", Zone::Library, db());
    let disenchant = scenario.add_real_card(P1, "Disenchant", Zone::Library, db());
    let saw = scenario.add_real_card(P1, "Bone Saw", Zone::Library, db());
    let mut runner = build(scenario);
    solve_original(&mut runner, original);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    runner
        .cast(mythos)
        .target_object(original)
        .resolve()
        .assert_zone(&[mythos], Zone::Graveyard);
    assert_settled(&runner);
    // CR 111.3 + CR 720.3b: the token takes the Case's abilities, not its solved designation.
    let token = runner
        .state()
        .battlefield_phased_in_ids()
        .into_iter()
        .find(|id| runner.state().objects[id].is_token)
        .expect("Mythos created its copy token");
    assert_unsolved_crimson_pulse(&runner, token);
    runner
        .cast(disenchant)
        .target_object(original)
        .resolve()
        .assert_zone(&[original], Zone::Graveyard);
    runner
        .cast(saw)
        .resolve()
        .assert_zone(&[saw], Zone::Battlefield);
    assert_settled(&runner);
    assert_eq!(hand_count(&runner, P1), 0);

    let mut restored = reload(save(&runner));
    assert_eq!(restored.state().objects[&original].zone, Zone::Graveyard);
    assert_unsolved_crimson_pulse(&restored, token);
    assert!(restored.state().objects[&token].is_token);
    // CR 720.3a: now the token solves under its own condition.
    restored.advance_to_end_step();
    assert_eq!(restored.state().phase, Phase::End);
    assert!(has_solve_on_stack(&restored, token));
    restored.advance_until_stack_empty();
    assert_settled(&restored);
    assert!(is_solved(&restored, token));
}

#[test]
fn a_case_in_hand_hides_its_solve_condition_from_the_opponent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let case = scenario.add_real_card(P0, CRIMSON_PULSE, Zone::Battlefield, db());
    let bounce = scenario.add_real_card(P0, "Into the Roil", Zone::Hand, db());
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    assert_unsolved_crimson_pulse(&runner, case);
    runner
        .cast(bounce)
        .target_object(case)
        .resolve()
        .assert_zone(&[case], Zone::Hand);
    assert_settled(&runner);

    // CR 400.2: the owner sees this card's own ability in hand, not the opponent.
    let owner = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
    assert!(owner.objects[&case]
        .case_state
        .as_ref()
        .unwrap()
        .solve_condition
        .is_some());
    let opponent = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
    assert_eq!(opponent.objects[&case].zone, Zone::Hand);
    let object = serde_json::to_value(&opponent.objects[&case]).unwrap();
    assert!(object.get("case_state").is_none());
    assert!(object.get("copied_solve_condition").is_none());
}

#[test]
fn a_manifested_unsolved_case_does_not_reveal_itself_to_the_opponent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let case = scenario.add_real_card(P1, CRIMSON_PULSE, Zone::Library, db());
    let shift = scenario.add_real_card(P0, "Reality Shift", Zone::Hand, db());
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    // CR 701.40a: the Bears' controller manifests the top card of their library.
    runner.cast(shift).target_object(bears).resolve();
    assert_settled(&runner);
    let manifested = &runner.state().objects[&case];
    assert_eq!(manifested.zone, Zone::Battlefield);
    assert!(manifested.face_down);
    assert!(manifested.case_state.is_some(), "the hidden card is a Case");
    assert!(!is_solved(&runner, case));

    // CR 708.5: the opponent may not look at the face-down permanent.
    let opponent = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
    let object = serde_json::to_value(&opponent.objects[&case]).unwrap();
    assert!(object.get("case_state").is_none());
}

#[test]
fn a_solved_case_turned_face_down_shows_the_opponent_solved_but_not_its_condition() {
    let (mut scenario, case) = crimson_pulse_scenario();
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db());
    let conversion = scenario.add_real_card(P1, "Cyber Conversion", Zone::Hand, db());
    scenario.add_real_card(P1, "Island", Zone::Library, db());
    for _ in 0..2 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    solve_original(&mut runner, case);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.cast(conversion).target_object(case).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&conversion].zone, Zone::Graveyard);
    let turned_down = &runner.state().objects[&case];
    assert!(turned_down.face_down);
    let state = turned_down.case_state.as_ref().unwrap();
    assert!(state.is_solved && state.solve_condition.is_some());

    // CR 708.2 + CR 720.3b: the condition is printed text; the designation is public.
    let opponent = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
    let object = serde_json::to_value(&opponent.objects[&case]).unwrap();
    assert_eq!(object["case_state"]["is_solved"], true);
    assert!(object["case_state"].get("solve_condition").is_none());
}

/// "You control no suspected Skeletons." Its condition counts permanents, so it is checked again
/// even after the Case has left or phased out.
const STASHED_SKELETON: &str = "Case of the Stashed Skeleton";

/// Stops with the solve trigger of P0's Case waiting and P1 holding `spell`. With `mirrored`,
/// the Case is a Mirage Mirror that copies P1's.
fn waiting_solve_trigger(
    case: &str,
    mirrored: bool,
    spell: &str,
    extra: &[&str],
    older_recording: bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let owner = if mirrored { P1 } else { P0 };
    let original = scenario.add_real_card(owner, case, Zone::Battlefield, db());
    let mirror =
        mirrored.then(|| scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db()));
    let spell = scenario.add_real_card(P1, spell, Zone::Hand, db());
    scenario.add_real_card(P1, "Shock", Zone::Hand, db());
    for name in extra {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    // Enough cards that the draws of a returned Case don't end the game.
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Island", Zone::Library, db());
        }
    }
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    for land in [
        "Plains", "Plains", "Plains", "Island", "Island", "Mountain", "Mountain",
    ] {
        scenario.add_real_card(P1, land, Zone::Battlefield, db());
    }
    let mut runner = build(scenario);
    if older_recording {
        runner.state_mut().copied_card_data = CopiedCardData::HeldByPermanent;
    }
    let source = match mirror {
        Some(mirror) => {
            runner.activate(mirror, 0).target_object(original).resolve();
            assert_settled(&runner);
            assert_eq!(runner.state().objects[&mirror].name, case);
            mirror
        }
        None => original,
    };
    assert_eq!(hand_count(&runner, P0), 0);
    runner.advance_to_end_step();
    assert_eq!(runner.state().active_player, P0);
    (runner, source, spell)
}

/// P0 passes and P1 casts `spell` on the Case while its solve trigger waits.
fn respond_to_solve_trigger(runner: &mut GameRunner, source: ObjectId, spell: ObjectId) {
    assert!(has_solve_on_stack(runner, source));
    runner.pass_holding_team().unwrap();
    runner.cast(spell).target_object(source).commit();
    runner.resolve_top();
    assert!(has_solve_on_stack(runner, source));
}

/// The Case of the Stashed Skeleton that returned makes a suspected Skeleton, and its condition is
/// "You control no suspected Skeletons". P1 kills it with Shock while the old solve trigger waits.
fn remove_the_new_skeleton(runner: &mut GameRunner, source: ObjectId) {
    while runner.state().stack.len() > 1 {
        runner.resolve_top();
    }
    let find = |runner: &GameRunner, name: &str, zone: Zone| {
        let objects = runner.state().objects.values();
        let mut found = objects.filter(|object| object.name == name && object.zone == zone);
        found.next().map(|object| object.id)
    };
    let skeleton =
        find(runner, "Skeleton Token", Zone::Battlefield).expect("the Case makes a Skeleton");
    let shock = find(runner, "Shock", Zone::Hand).unwrap();
    runner.pass_holding_team().unwrap();
    runner.cast(shock).target_object(skeleton).commit();
    runner.resolve_top();
    assert!(find(runner, "Skeleton Token", Zone::Battlefield).is_none());
    assert!(has_solve_on_stack(runner, source));
}

const WAITING_CASES: [(&str, bool); 4] = [
    (STASHED_SKELETON, true),
    (STASHED_SKELETON, false),
    (CRIMSON_PULSE, true),
    (CRIMSON_PULSE, false),
];

/// CR 400.7: the permanent that returns is a new object, which the waiting trigger can't mark.
#[test]
fn a_waiting_solve_trigger_does_not_solve_a_flickered_permanent() {
    let case = STASHED_SKELETON;
    for mirrored in [true, false] {
        let (mut runner, source, flicker) =
            waiting_solve_trigger(case, mirrored, "Flicker of Fate", &[], false);
        let before = runner.state().objects[&source].incarnation;
        respond_to_solve_trigger(&mut runner, source, flicker);
        assert_ne!(runner.state().objects[&source].incarnation, before);
        if !mirrored {
            remove_the_new_skeleton(&mut runner, source);
        }

        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
        assert!(
            !is_solved(&runner, source),
            "{case}, mirrored: {mirrored}: the returned permanent is not solved"
        );
    }
}

/// CR 702.26b: a phased-out permanent can't be affected.
#[test]
fn a_waiting_solve_trigger_does_not_mark_a_phased_out_permanent() {
    for (case, mirrored) in WAITING_CASES {
        let (mut runner, source, slip) =
            waiting_solve_trigger(case, mirrored, "Slip Out the Back", &["Opalescence"], false);
        respond_to_solve_trigger(&mut runner, source, slip);
        assert!(runner.state().objects[&source].is_phased_out());

        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert!(runner.state().objects[&source].is_phased_out());
        assert!(
            !is_solved(&runner, source),
            "{case}, mirrored: {mirrored}: a phased-out permanent is not marked"
        );
    }
}

/// CR 113.7a + CR 603.4 + CR 720.3a: the trigger exists without its source's abilities, and its
/// condition is checked again. CR 110.5a + CR 708.2: turning face down changes its status and
/// characteristics, not which object this is, and CR 720.3b lets any permanent have the solved designation. So the face-down permanent is solved.
#[test]
fn a_waiting_solve_trigger_solves_its_source_after_it_is_turned_face_down() {
    for (case, mirrored) in WAITING_CASES {
        let (mut runner, source, conversion) =
            waiting_solve_trigger(case, mirrored, "Cyber Conversion", &["Opalescence"], false);
        respond_to_solve_trigger(&mut runner, source, conversion);
        let face_down = &runner.state().objects[&source];
        assert!(face_down.face_down);
        assert!(!has_solve_ability(face_down));

        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert!(runner.state().objects[&source].face_down);
        assert!(
            is_solved(&runner, source),
            "{case}, mirrored: {mirrored}: the face-down permanent is solved"
        );
    }
}

/// CR 603.4 + CR 720.3a: "not solved" is read from the permanent when the trigger resolves. Strionic
/// Resonator makes a second solve trigger, and the one that resolves last does nothing.
#[test]
fn a_second_waiting_solve_trigger_does_nothing_once_the_case_is_solved() {
    for (case, mirrored) in WAITING_CASES {
        let (mut runner, source, _) = waiting_solve_trigger(
            case,
            mirrored,
            "Disenchant",
            &["Strionic Resonator", "Island", "Island"],
            false,
        );
        let waiting = |runner: &GameRunner| {
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == source)
                .count()
        };
        let trigger = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.source_id == source)
            .expect("the solve trigger waits")
            .id;
        let resonator = runner
            .state()
            .objects
            .values()
            .find(|object| object.name == "Strionic Resonator")
            .unwrap()
            .id;
        runner
            .act(GameAction::ActivateAbility {
                source_id: resonator,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .unwrap();
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(trigger)),
                })
                .unwrap();
        }
        runner.pass_both_players();
        assert_eq!(waiting(&runner), 2, "{case}: the copy of the trigger waits");
        runner.pass_both_players();
        assert!(is_solved(&runner, source));
        assert_eq!(waiting(&runner), 1);

        let mut events = Vec::new();
        while !runner.state().stack.is_empty() {
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::SolveCase,
                    source_id,
                    ..
                } if *source_id == source
            )),
            "{case}, mirrored: {mirrored}: the second trigger does not resolve"
        );
    }
}

#[test]
fn an_older_recording_does_not_solve_a_mirage_mirror_copy_of_a_case() {
    for case in [STASHED_SKELETON, CRIMSON_PULSE] {
        let (mut runner, source, _) = waiting_solve_trigger(case, true, "Disenchant", &[], true);
        assert!(
            !has_solve_on_stack(&runner, source),
            "{case}: the copy has no solve trigger in an older recording"
        );
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert!(
            !is_solved(&runner, source),
            "{case}: the copy is not solved in an older recording"
        );
    }
}

/// Recordings from before replay format version 14 marked whichever Case had the id when the
/// trigger resolved, here the one that Flicker of Fate returned.
#[test]
fn an_older_recording_solves_a_flickered_case() {
    let (mut runner, source, flicker) =
        waiting_solve_trigger(STASHED_SKELETON, false, "Flicker of Fate", &[], true);
    respond_to_solve_trigger(&mut runner, source, flicker);
    remove_the_new_skeleton(&mut runner, source);
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        is_solved(&runner, source),
        "an older recording marks the returned Case"
    );
}
