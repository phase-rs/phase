//! CR 603.10a: a trigger's source is the object it observed, so the prompt that
//! names it must use the captured source even after the live object changes.
//!
//! Clone enters as a copy of Solemn Simulacrum, then printed Murder destroys it:
//! the graveyard object is a new object named Clone, but the dies trigger is
//! Solemn Simulacrum's. A second row turns Solemn face down with printed Cyber
//! Conversion while its enters trigger is on the stack; the live name is then
//! empty (CR 708.2), but the stack still belongs to Solemn Simulacrum.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn mana(colorless: usize, colors: &[ManaType]) -> Vec<ManaUnit> {
    let mut mana: Vec<ManaUnit> = (0..colorless)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect();
    for color in colors {
        mana.push(ManaUnit::new(*color, ObjectId(0), false, vec![]));
    }
    mana
}

/// Pass priority while the stack is resolving and no player is being asked
/// anything else, stopping at the next prompt.
fn pass_to_prompt(runner: &mut GameRunner) {
    for _ in 0..80 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return,
        }
    }
    panic!("the stack never paused at a prompt");
}

/// Pass priority until `source_id` has a triggered ability on the stack.
fn pass_until_trigger_on_stack(runner: &mut GameRunner, source_id: ObjectId) {
    for _ in 0..40 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.iter().any(|entry| {
                entry.source_id == source_id
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            })
        {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected priority while the trigger waited, got {other:?}"),
        }
    }
    panic!("the trigger never reached the stack");
}

#[test]
fn a_copied_dies_trigger_names_the_copied_card_after_clone_reverts() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Clone {3}{U}, then printed Murder {1}{B}{B}.
    scenario.with_mana_pool(
        P0,
        mana(4, &[ManaType::Blue, ManaType::Black, ManaType::Black]),
    );
    let solemn = scenario.add_real_card(P1, "Solemn Simulacrum", Zone::Battlefield, db);
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.cast(clone).commit();
    pass_to_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "precondition: Clone offers its copy replacement, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept Clone's copy replacement");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyTargetChoice { .. }
        ),
        "precondition: Clone asks what to copy, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(solemn)),
        })
        .expect("copy Solemn Simulacrum");

    // The copied enters trigger asks whether to search; decline it.
    pass_to_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "precondition: the copied enters trigger prompts, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the enters trigger");
    pass_to_prompt(&mut runner);
    assert!(
        runner.state().stack.is_empty(),
        "the enters trigger resolved"
    );

    assert_eq!(runner.state().objects[&clone].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&clone].name,
        "Solemn Simulacrum",
        "precondition: Clone has the copied name on the battlefield"
    );

    runner.cast(murder).target_object(clone).commit();
    pass_to_prompt(&mut runner);

    let WaitingFor::OptionalEffectChoice {
        source_id,
        source_display_name,
        description,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the copied dies trigger, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, clone);
    assert_eq!(
        runner.state().objects[&clone].zone,
        Zone::Graveyard,
        "the live object is the graveyard card"
    );
    assert_eq!(
        runner.state().objects[&clone].name,
        "Clone",
        "the live object has reverted to its printed name"
    );
    assert_eq!(
        source_display_name.get().as_deref(),
        Some("Solemn Simulacrum"),
        "the prompt keeps the trigger's captured source name"
    );
    assert!(
        description
            .as_deref()
            .is_some_and(|text| text.contains("dies") && text.contains('~')),
        "the prompt describes the self-referential dies trigger, found {description:?}"
    );
}

#[test]
fn a_trigger_keeps_the_name_captured_before_its_source_turns_face_down() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Solemn Simulacrum {4}, then Cyber Conversion {U}{U} in response.
    scenario.with_mana_pool(P0, mana(4, &[ManaType::Blue, ManaType::Blue]));
    let solemn = scenario.add_real_card(P0, "Solemn Simulacrum", Zone::Hand, db);
    let conversion = scenario.add_real_card(P0, "Cyber Conversion", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.cast(solemn).commit();
    pass_until_trigger_on_stack(&mut runner, solemn);
    assert_eq!(
        runner.state().objects[&solemn].name,
        "Solemn Simulacrum",
        "reach: the name is still live when the trigger is put on the stack"
    );

    runner.cast(conversion).target_object(solemn).commit();
    pass_to_prompt(&mut runner);

    let WaitingFor::OptionalEffectChoice {
        source_id,
        source_display_name,
        description,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the face-down source's optional trigger, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, solemn);
    assert!(
        runner.state().objects[&solemn].face_down,
        "reach: Cyber Conversion turned the source face down"
    );
    assert_eq!(
        runner.state().objects[&solemn].name,
        "",
        "the live face-down permanent has no name (CR 708.2)"
    );
    assert_eq!(
        source_display_name.get().as_deref(),
        Some("Solemn Simulacrum"),
        "the prompt keeps the name captured when the trigger was created"
    );
    assert!(
        description
            .as_deref()
            .is_some_and(|text| text.contains("search")),
        "the prompt describes the enters trigger, found {description:?}"
    );
}
