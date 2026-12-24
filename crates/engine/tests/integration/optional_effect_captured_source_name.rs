//! A triggered ability's source is the object whose ability triggered
//! (CR 113.7). The ability exists independently of its source (CR 113.7a), and
//! the prompt preserves the source name recorded on the stack.
//!
//! Clone enters as a copy of Solemn Simulacrum, then printed Murder destroys it:
//! the graveyard object is a new object named Clone, but the dies trigger is
//! Solemn Simulacrum's. Detection of the copied dies trigger is a look-back
//! case (CR 603.10a). A second row turns Solemn face down with printed Cyber
//! Conversion while its enters trigger is on the stack; the live name is then
//! empty (CR 708.2), but the stack still belongs to Solemn Simulacrum.

use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::engine::apply;
use engine::game::mulligan::start_mulligan;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction, MulliganChoice};
use engine::types::game_state::{CastingVariant, StackEntryKind, WaitingFor};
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
    let envelope =
        serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P0))).unwrap();
    assert_eq!(
        envelope["derived"]["choice_presentation"]["source"],
        serde_json::json!({"name": "Solemn Simulacrum", "object_id": null}),
        "the graveyard Clone is a new object"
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

#[test]
fn face_down_source_name_is_redacted_from_the_parked_mana_resume() {
    use engine::types::game_state::{CastPaymentMode, ManaAbilityResume, PendingManaAbility};

    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P1, "Sneaky", 2, 2).id();
    let mut runner = scenario.build();
    let source_object = runner
        .state_mut()
        .objects
        .get_mut(&source)
        .expect("the source exists");
    source_object.face_down = true;
    source_object.back_face = Some(engine::game::game_object::BackFaceData {
        name: "Sneaky".to_string(),
        ..Default::default()
    });
    let resume = ManaAbilityResume::OptionalEffectPayment {
        player: P0,
        decision_subject_id: None,
        source_id: source,
        source_display_name: engine::types::display_only::DisplayOnly::new(Some(
            "Sneaky".to_string(),
        )),
        description: None,
        may_trigger_key: None,
        same_card_may_trigger_choice_available: false,
    };
    runner.state_mut().waiting_for = WaitingFor::ManaAbilityManaPayment {
        player: P0,
        pending_mana_ability: Box::new(PendingManaAbility {
            player: P0,
            source_id: source,
            ability_index: None,
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        }),
    };

    let projected = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::ManaAbilityManaPayment {
        pending_mana_ability,
        ..
    } = &projected.waiting_for
    else {
        panic!(
            "projection changed the mana prompt: {:?}",
            projected.waiting_for
        );
    };
    let ManaAbilityResume::OptionalEffectPayment {
        source_display_name,
        ..
    } = &pending_mana_ability.resume
    else {
        panic!("projection changed the mana resume");
    };
    assert!(
        source_display_name.is_none(),
        "a face-down source's captured name must not reach an opponent through the parked resume"
    );

    let WaitingFor::ManaAbilityManaPayment {
        pending_mana_ability,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("authoritative prompt changed");
    };
    let ManaAbilityResume::OptionalEffectPayment {
        source_display_name,
        ..
    } = &pending_mana_ability.resume
    else {
        panic!("authoritative resume changed");
    };
    assert_eq!(
        source_display_name.get().as_deref(),
        Some("Sneaky"),
        "the authoritative prompt keeps the captured name"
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
        source_display_name.get().as_deref(),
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
    assert_eq!(
        source_display_name.get().as_deref(),
        Some("Leyline of the Void")
    );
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
    assert!(
        source_display_name.is_none(),
        "CR 400.2: the opponent must not learn the hand card's name through the prompt"
    );
    assert_eq!(
        opponent_view.objects[&leyline].name, HIDDEN_CARD_NAME,
        "CR 400.2: the projected object is hidden too"
    );
}

#[test]
fn a_face_down_aura_trigger_publishes_no_empty_prompt_name() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 5]);
    scenario.with_library_top(P1, &["Island"; 5]);
    scenario.with_mana_pool(P0, mana(3, &[ManaType::Green]));
    let willbender = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
    let sixth_sense = scenario.add_real_card(P0, "Sixth Sense", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner
        .cast(willbender)
        .casting_variant(CastingVariant::FaceDown)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    assert!(runner.state().objects[&willbender].face_down);
    assert_eq!(
        runner.state().objects[&willbender].name,
        "",
        "CR 708.2: a face-down permanent has no name"
    );

    runner.cast(sixth_sense).target_object(willbender).resolve();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(willbender, AttackTarget::Player(P1))])
        .expect("the face-down 2/2 attacks unblocked");

    for _ in 0..80 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        let _ = runner.act(GameAction::PassPriority);
    }
    let WaitingFor::OptionalEffectChoice {
        source_id,
        source_display_name,
        description,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Sixth Sense draw offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, willbender);
    assert!(
        source_display_name.get().is_none(),
        "an empty captured/live name is absent, not Some(\"\")"
    );
    assert!(
        description
            .as_deref()
            .is_some_and(|text| text.contains("draw")),
        "the prompt describes the optional draw, found {description:?}"
    );

    let controller_view = filter_state_for_viewer(runner.state(), P0);
    assert_eq!(
        controller_view.objects[&willbender].name, "Willbender",
        "CR 708.5: the controller may look at the card, so its projection names it"
    );
}
