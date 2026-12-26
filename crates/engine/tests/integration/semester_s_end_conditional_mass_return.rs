//! Production-path coverage for Semester's End's conditional mass return.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityDefinition, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SEMESTERS_END: &str = "Exile any number of target creatures and/or planeswalkers you control. At the beginning of the next end step, return each of them to the battlefield under its owner's control. Each of them enters with an additional +1/+1 counter on it if it's a creature and an additional loyalty counter on it if it's a planeswalker.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.";

fn assert_no_unimplemented_ability(ability: &AbilityDefinition) {
    assert!(!matches!(
        ability.effect.as_ref(),
        Effect::Unimplemented { .. }
    ));
    if let Some(sub_ability) = ability.sub_ability.as_deref() {
        assert_no_unimplemented_ability(sub_ability);
    }
    if let Some(else_ability) = ability.else_ability.as_deref() {
        assert_no_unimplemented_ability(else_ability);
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = ability.effect.as_ref() {
        assert_no_unimplemented_ability(effect);
    }
}

fn finish_delayed_return(outcome: &engine::game::scenario::CastOutcome) -> GameRunner {
    let mut runner = GameRunner::from_state(outcome.state().clone());
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner
}

fn counter_count(runner: &GameRunner, object: ObjectId, counter: CounterType) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&counter)
        .copied()
        .unwrap_or_default()
}

/// CR 614.1c + CR 614.12: each returned object evaluates its own entry gate;
/// CR 110.2a: the explicit owner's-control instruction returns each object to
/// its owner rather than to the spell's controller.
#[test]
fn semester_end_returns_each_type_with_its_counter_and_owner_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Semester's End", false, SEMESTERS_END)
        .id();
    let creature = scenario.add_creature(P0, "Returned Creature", 2, 2).id();
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .as_planeswalker_with_loyalty("Jace", 3)
        .id();
    let unrelated = scenario
        .add_artifact_from_oracle(P0, "Unrelated Artifact", "")
        .id();
    let mut runner = scenario.build();

    let ability = runner.state().objects[&spell].abilities[0].clone();
    assert_no_unimplemented_ability(&ability);

    let outcome = runner
        .cast(spell)
        .target_objects(&[creature, walker])
        .resolve();
    assert_eq!(outcome.state().objects[&creature].zone, Zone::Exile);
    assert_eq!(outcome.state().objects[&walker].zone, Zone::Exile);
    assert_eq!(outcome.state().objects[&unrelated].zone, Zone::Battlefield);

    let runner = finish_delayed_return(&outcome);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&walker].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&unrelated].zone, Zone::Battlefield);
    assert_eq!(counter_count(&runner, creature, CounterType::Plus1Plus1), 1);
    assert_eq!(counter_count(&runner, walker, CounterType::Loyalty), 4);
    assert_eq!(
        counter_count(&runner, unrelated, CounterType::Plus1Plus1),
        0
    );
}

#[test]
fn semester_end_returns_a_controlled_opponent_owned_creature_to_its_owner() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Semester's End", false, SEMESTERS_END)
        .id();
    let borrowed = scenario.add_creature(P1, "Borrowed Creature", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&borrowed)
        .unwrap()
        .controller = P0;
    runner
        .state_mut()
        .objects
        .get_mut(&borrowed)
        .unwrap()
        .base_controller = Some(P0);

    let outcome = runner.cast(spell).target_objects(&[borrowed]).resolve();
    assert_eq!(outcome.state().objects[&borrowed].zone, Zone::Exile);
    let runner = finish_delayed_return(&outcome);
    assert_eq!(runner.state().objects[&borrowed].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&borrowed].owner, P1);
    assert_eq!(runner.state().objects[&borrowed].controller, P1);
    assert_eq!(counter_count(&runner, borrowed, CounterType::Plus1Plus1), 1);
}

/// CR 616.1: a replacement-order pause must preserve the concrete entry plans
/// for members that have not yet been delivered.
#[test]
fn semester_end_preserves_remaining_member_counters_across_entry_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Semester's End", false, SEMESTERS_END)
        .id();
    let first = scenario
        .add_creature(P0, "First Returned Creature", 2, 2)
        .id();
    let second = scenario
        .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .as_planeswalker_with_loyalty("Jace", 3)
        .id();
    let mut runner = scenario.build();
    assert!(
        runner
            .state()
            .objects
            .values()
            .filter(
                |object| object.name == "Hardened Scales" || object.name == "Branching Evolution"
            )
            .all(|object| !object.replacement_definitions.is_empty()),
        "entry replacement fixtures must be live"
    );

    let commit = runner.cast(spell).target_objects(&[first, second]).commit();
    drop(commit);
    runner
        .act(GameAction::PassPriority)
        .expect("the committed spell must resolve");
    runner.advance_to_end_step();
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && !runner.state().stack.is_empty()
        {
            runner
                .act(GameAction::PassPriority)
                .expect("the delayed return must resolve at the end step");
        } else {
            break;
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "expected entry pause, got {:?}",
        runner.state().waiting_for
    );
    let remaining = [first, second]
        .into_iter()
        .filter(|object| runner.state().objects[object].zone == Zone::Exile)
        .count();
    assert_eq!(
        remaining, 1,
        "one member remains staged while the other pauses"
    );

    let mut prompts = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("the entry replacement ordering choice must resume the mass move");
        prompts += 1;
        assert!(
            prompts <= 4,
            "each member should need at most one ordering pause"
        );
    }
    assert!(prompts >= 1, "positive reach guard: the entry batch paused");

    while !runner.state().stack.is_empty() {
        runner
            .act(GameAction::PassPriority)
            .expect("the spell should finish after replacement choices");
    }
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&first].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&second].zone, Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(counter_count(&runner, first, CounterType::Plus1Plus1) >= 3);
    assert_eq!(counter_count(&runner, second, CounterType::Loyalty), 4);
}
