//! CR 603.10a: a zone-change trigger looks back in time, so the prompt that
//! names its source must use the trigger's captured source, not the live object.
//!
//! Clone enters as a copy of Solemn Simulacrum, then Murder destroys it. The
//! graveyard object is a new object whose printed name is Clone, but the dies
//! trigger is Solemn Simulacrum's, and the optional-effect prompt must carry
//! that captured display name to the display layer.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MURDER: &str = "Destroy target creature.";

fn blue_mana() -> Vec<ManaUnit> {
    let mut mana: Vec<ManaUnit> = (0..3)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect();
    mana.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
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

#[test]
fn a_copied_dies_trigger_names_the_copied_card_after_clone_reverts() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, blue_mana());
    let solemn = scenario.add_real_card(P1, "Solemn Simulacrum", Zone::Battlefield, db);
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", false, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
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
        source_display_name.as_deref(),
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
