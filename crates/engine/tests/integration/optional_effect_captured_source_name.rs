//! CR 603.10a: a zone-change trigger looks back in time, so the prompt that
//! names its source must use the trigger's captured source, not the live object.
//!
//! Clone enters as a copy of Solemn Simulacrum, then Murder destroys it. The
//! graveyard object is a new object whose printed name is Clone, but the dies
//! trigger is Solemn Simulacrum's, and the optional-effect prompt must carry
//! that captured display name to the display layer.

use engine::game::engine::apply;
use engine::game::mulligan::start_mulligan;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, MulliganChoice};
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

#[test]
fn begin_game_prompt_source_display_name_is_hidden_from_opponents() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let mut events = Vec::new();
    let waiting = start_mulligan(runner.state_mut(), &mut events);
    runner.state_mut().waiting_for = waiting;
    for seat in [P0, P1] {
        apply(
            runner.state_mut(),
            seat,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        )
        .expect("both seats keep their opening hand");
    }

    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        source_display_name,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the begin-game offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, leyline);
    assert_eq!(
        source_display_name.as_deref(),
        Some("Leyline of the Void"),
        "reach: the authoritative prompt names the hand card for its owner"
    );

    let owner_view = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::OptionalEffectChoice {
        source_display_name,
        ..
    } = &owner_view.waiting_for
    else {
        panic!(
            "the owner must still see the begin-game offer, got {:?}",
            owner_view.waiting_for
        );
    };
    assert_eq!(source_display_name.as_deref(), Some("Leyline of the Void"));
    assert_eq!(owner_view.objects[&leyline].name, "Leyline of the Void");

    let opponent_view = filter_state_for_viewer(runner.state(), P1);
    let WaitingFor::OptionalEffectChoice {
        source_id,
        source_display_name,
        ..
    } = &opponent_view.waiting_for
    else {
        panic!(
            "the opponent must still see the prompt, got {:?}",
            opponent_view.waiting_for
        );
    };
    assert_eq!(
        *source_id, leyline,
        "provenance stays; only the hidden display name is removed"
    );
    assert_eq!(
        *source_display_name, None,
        "CR 400.2: the opponent must not learn the hand card's name through the prompt"
    );
    assert_eq!(
        opponent_view.objects[&leyline].name, HIDDEN_CARD_NAME,
        "CR 400.2: the projected object is hidden too"
    );
}
