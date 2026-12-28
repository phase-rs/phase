use super::*;
use crate::game::zones::create_object;
use crate::types::ability::{
    AbilityDefinition, AbilityKind, CardSelectionMode, ControllerRef, Effect, ModalChoice,
    ModalSelectionConstraint, QuantityExpr, ResolvedAbility, SharedQualityRelation,
    StaticCondition, TargetFilter, TargetRef, TypedFilter,
};
use crate::types::card_type::CoreType;
use crate::types::game_state::{TargetEffectDetail, TargetSelectionConstraint};
use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, TriggerFiring};

/// Completes the CR 603.3c test fixture for a trigger whose choices are still
/// being made. Production construction retains the same firing in both the
/// pending and stack carriers until the entry is committed or removed.
fn mark_ordinary_pending_trigger_construction(state: &mut GameState, entry_id: ObjectId) {
    assert_eq!(
        state.stack_trigger_firings.get(&entry_id),
        Some(&TriggerFiring::Ordinary),
        "test setup must push the ordinary trigger before parking its cursor"
    );
    state.pending_trigger_entry = Some(entry_id);
    state.pending_trigger_firing = Some(TriggerFiring::Ordinary);
}

#[test]
fn trigger_target_selection_select_targets_pushes_to_stack() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // Create two opponent creatures as legal targets
    let target1 = create_object(
        &mut state,
        CardId(10),
        PlayerId(1),
        "Opp Creature 1".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&target1)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);
    state.objects.get_mut(&target1).unwrap().controller = PlayerId(1);

    let target2 = create_object(
        &mut state,
        CardId(11),
        PlayerId(1),
        "Opp Creature 2".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&target2)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);
    state.objects.get_mut(&target2).unwrap().controller = PlayerId(1);

    // Create trigger creature (Banishing Light)
    let trigger_creature = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Banishing Light".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&trigger_creature).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.entered_battlefield_turn = Some(1);
    }

    // Manually set up the pending trigger state (as process_triggers would)
    let ability = crate::types::ability::ResolvedAbility::new(
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            enters_modified_if: None,
            origin: Some(Zone::Battlefield),
            destination: Zone::Exile,
            target: TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::Opponent),
            ),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
        },
        Vec::new(),
        trigger_creature,
        PlayerId(0),
    )
    .duration(crate::types::ability::Duration::UntilHostLeavesPlay);

    // CR 603.3c + CR 603.3d "Push first": match what production does —
    // push the trigger entry to the stack and stash both the pending
    // trigger and the cursor BEFORE entering target selection.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: trigger_creature,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ability),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: None,
        modal: None,
        mode_abilities: vec![],
        description: None,
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);

    let legal_targets = vec![TargetRef::Object(target1), TargetRef::Object(target2)];

    state.waiting_for = WaitingFor::TriggerTargetSelection {
        player: PlayerId(0),
        trigger_controller: None,
        trigger_event: None,
        trigger_events: Vec::new(),
        target_slots: vec![crate::types::game_state::TargetSelectionSlot {
            legal_targets: legal_targets.clone(),
            optional: false,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        }],
        target_constraints: Vec::new(),
        selection: crate::game::ability_utils::begin_target_selection(
            &[crate::types::game_state::TargetSelectionSlot {
                legal_targets: legal_targets.clone(),
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            }],
            &[],
        )
        .unwrap(),
        mode_labels: Vec::new(),
        source_id: None,
        description: None,
    };

    // Player selects target1
    let result = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(target1)],
        },
    )
    .unwrap();

    // Should return Priority
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "Expected Priority, got {:?}",
        result.waiting_for
    );

    // Trigger should be on the stack with the selected target
    assert_eq!(state.stack.len(), 1, "Trigger should be on stack");
    let entry = &state.stack[0];
    assert_eq!(entry.source_id, trigger_creature);
    match &entry.kind {
        crate::types::game_state::StackEntryKind::TriggeredAbility { ability, .. } => {
            assert_eq!(ability.targets, vec![TargetRef::Object(target1)]);
        }
        _ => panic!("Expected TriggeredAbility on stack"),
    }

    // Pending trigger should be consumed
    assert!(state.pending_trigger.is_none());
}

#[test]
fn trigger_target_selection_rejects_illegal_target() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);

    let legal_target = ObjectId(10);
    let illegal_target = ObjectId(99);

    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: ObjectId(1),
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(crate::types::ability::ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                enters_modified_if: None,
                origin: Some(Zone::Battlefield),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: None,
        modal: None,
        mode_abilities: vec![],
        description: None,
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);

    state.waiting_for = WaitingFor::TriggerTargetSelection {
        player: PlayerId(0),
        trigger_controller: None,
        trigger_event: None,
        trigger_events: Vec::new(),
        target_slots: vec![crate::types::game_state::TargetSelectionSlot {
            legal_targets: vec![TargetRef::Object(legal_target)],
            optional: false,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        }],
        mode_labels: Vec::new(),
        target_constraints: Vec::new(),
        selection: crate::types::game_state::TargetSelectionProgress::default(),
        source_id: None,
        description: None,
    };

    // Try to select an illegal target
    let result = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(illegal_target)],
        },
    );

    assert!(result.is_err(), "Should reject illegal target");
}

#[test]
fn triggered_modal_modes_with_targets_wait_for_target_selection() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: ObjectId(20),
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::Unimplemented {
                name: "modal_placeholder".to_string(),
                description: None,
            },
            vec![],
            ObjectId(20),
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(98),
            card_id: CardId(98),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        }),
        modal: Some(ModalChoice {
            min_choices: 2,
            max_choices: 2,
            mode_count: 1,
            mode_descriptions: vec!["Deal 1 damage to target player.".to_string()],
            allow_repeat_modes: true,
            constraints: vec![ModalSelectionConstraint::DifferentTargetPlayers],
            ..Default::default()
        }),
        mode_abilities: vec![AbilityDefinition::new(
            AbilityKind::Database,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Player,
                damage_source: None,
                excess: None,
            },
        )],
        description: Some("Choose two target players".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    state.waiting_for = WaitingFor::AbilityModeChoice {
        player: PlayerId(0),
        modal: ModalChoice {
            min_choices: 2,
            max_choices: 2,
            mode_count: 1,
            mode_descriptions: vec!["Deal 1 damage to target player.".to_string()],
            allow_repeat_modes: true,
            constraints: vec![ModalSelectionConstraint::DifferentTargetPlayers],
            ..Default::default()
        },
        source_id: ObjectId(20),
        mode_abilities: vec![AbilityDefinition::new(
            AbilityKind::Database,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Player,
                damage_source: None,
                excess: None,
            },
        )],
        is_activated: false,
        ability_index: None,
        ability_cost: None,
        activation_cost_snapshot: None,
        unavailable_modes: vec![],
        activation_payment_mode: crate::types::game_state::CastPaymentMode::Auto,
    };

    let result = apply_as_current(
        &mut state,
        GameAction::SelectModes {
            indices: vec![0, 0],
        },
    )
    .unwrap();

    match result.waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_slots,
            target_constraints,
            ..
        } => {
            assert_eq!(target_slots.len(), 2);
            assert_eq!(
                target_constraints,
                vec![TargetSelectionConstraint::DifferentTargetPlayers]
            );
        }
        other => panic!("Expected TriggerTargetSelection, got {other:?}"),
    }
    // CR 603.3c + CR 603.3d "Push first": after mode chosen, the trigger
    // entry remains on the stack in mid-construction (target prompt
    // pending). `pending_trigger_entry` still identifies it.
    assert_eq!(state.stack.len(), 1);
    assert!(state.pending_trigger.is_some());
    assert!(state.pending_trigger_entry.is_some());
    assert_eq!(
        state
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .selected_mode_labels,
        [
            "Deal 1 damage to target player.",
            "Deal 1 damage to target player.",
        ],
        "triggered modal choice retains repeated selected labels while target selection is pending",
    );
}

fn vindictive_lich_modal() -> ModalChoice {
    ModalChoice {
        min_choices: 1,
        max_choices: 3,
        mode_count: 3,
        mode_descriptions: vec![
            "Target opponent sacrifices a creature of their choice.".to_string(),
            "Target opponent discards two cards.".to_string(),
            "Target opponent loses 5 life.".to_string(),
        ],
        constraints: vec![ModalSelectionConstraint::DifferentTargetPlayers],
        ..Default::default()
    }
}

/// CR 701.21a: "Target opponent sacrifices a creature of their choice" announces
/// the opponent and has that player pick the creature at resolution.
fn vindictive_lich_sacrifice_mode() -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Database,
        Effect::Sacrifice {
            target: TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::TargetOpponent),
            ),
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        },
    )
}

/// CR 701.9a: "Target opponent discards two cards".
fn vindictive_lich_discard_mode() -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Database,
        Effect::Discard {
            count: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
            selection: CardSelectionMode::Chosen,
            unless_filter: None,
            filter: None,
            min_count: 0,
        },
    )
}

/// CR 119.3: "Target opponent loses 5 life".
fn vindictive_lich_life_mode() -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Database,
        Effect::LoseLife {
            amount: QuantityExpr::Fixed { value: 5 },
            target: Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent),
            )),
        },
    )
}

fn setup_vindictive_lich_pending_trigger(state: &mut GameState) {
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    let source_id = create_object(
        state,
        CardId(4959),
        PlayerId(0),
        "Vindictive Lich".to_string(),
        Zone::Graveyard,
    );
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::unimplemented("modal_placeholder", "modal fixture placeholder"),
            vec![],
            source_id,
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: None,
        modal: Some(vindictive_lich_modal()),
        mode_abilities: vec![
            vindictive_lich_sacrifice_mode(),
            vindictive_lich_discard_mode(),
            vindictive_lich_life_mode(),
        ],
        description: Some("When this creature dies".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id =
        crate::game::triggers::push_pending_trigger_to_stack(state, pending, &mut setup_events);
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(state, entry_id);
}

#[test]
fn vindictive_lich_duel_caps_mode_choice_to_one_opponent() {
    let mut state = GameState::new_two_player(42);
    setup_vindictive_lich_pending_trigger(&mut state);

    let mut selection_events = Vec::new();
    let waiting = begin_pending_trigger_target_selection(&mut state, &mut selection_events)
        .unwrap()
        .expect("modal choice should be required");

    match waiting {
        WaitingFor::AbilityModeChoice {
            modal,
            unavailable_modes,
            ..
        } => {
            // CR 700.2b + CR 115.1: all three modes target an opponent, and a
            // duel has only one legal opponent for the different-player constraint.
            assert_eq!(modal.max_choices, 1);
            assert!(unavailable_modes.is_empty());
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }
}

#[test]
fn vindictive_lich_multiplayer_caps_mode_choice_to_opponent_count() {
    let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
    setup_vindictive_lich_pending_trigger(&mut state);

    let mut selection_events = Vec::new();
    let waiting = begin_pending_trigger_target_selection(&mut state, &mut selection_events)
        .unwrap()
        .expect("modal choice should be required");

    match waiting {
        WaitingFor::AbilityModeChoice { modal, .. } => {
            // CR 700.2b + CR 115.1: three-player free-for-all leaves two legal
            // opponents, so at most two differently targeted modes can be chosen.
            assert_eq!(modal.max_choices, 2);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }
}

#[test]
fn vindictive_lich_duel_rejects_overselected_modes_and_accepts_one() {
    let mut invalid_state = GameState::new_two_player(42);
    setup_vindictive_lich_pending_trigger(&mut invalid_state);
    let mut selection_events = Vec::new();
    invalid_state.waiting_for =
        begin_pending_trigger_target_selection(&mut invalid_state, &mut selection_events)
            .unwrap()
            .expect("modal choice should be required");

    let invalid = apply_as_current(
        &mut invalid_state,
        GameAction::SelectModes {
            indices: vec![0, 1],
        },
    );
    assert!(
        invalid.is_err(),
        "duel cannot choose two differently targeted modes"
    );

    let mut valid_state = GameState::new_two_player(42);
    setup_vindictive_lich_pending_trigger(&mut valid_state);
    let mut selection_events = Vec::new();
    valid_state.waiting_for =
        begin_pending_trigger_target_selection(&mut valid_state, &mut selection_events)
            .unwrap()
            .expect("modal choice should be required");

    let valid = apply_as_current(
        &mut valid_state,
        GameAction::SelectModes { indices: vec![0] },
    )
    .unwrap();
    assert!(matches!(valid.waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn triggered_modal_modes_without_targets_consume_pending_trigger() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    let source_id = ObjectId(21);
    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::Unimplemented {
                name: "modal_placeholder".to_string(),
                description: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(99),
            card_id: CardId(99),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        }),
        modal: Some(ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 2,
            mode_descriptions: vec!["Gain 2 life.".to_string(), "Draw a card.".to_string()],
            allow_repeat_modes: false,
            ..Default::default()
        }),
        mode_abilities: vec![
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                    player: TargetFilter::Controller,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ),
        ],
        description: Some("Whenever you cast your second spell each turn".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    state.waiting_for = WaitingFor::AbilityModeChoice {
        player: PlayerId(0),
        modal: ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 2,
            mode_descriptions: vec!["Gain 2 life.".to_string(), "Draw a card.".to_string()],
            allow_repeat_modes: false,
            ..Default::default()
        },
        source_id,
        mode_abilities: vec![
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                    player: TargetFilter::Controller,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ),
        ],
        is_activated: false,
        ability_index: None,
        ability_cost: None,
        activation_cost_snapshot: None,
        unavailable_modes: vec![],
        activation_payment_mode: crate::types::game_state::CastPaymentMode::Auto,
    };

    let result =
        apply_as_current(&mut state, GameAction::SelectModes { indices: vec![0] }).unwrap();

    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_trigger.is_none());
    assert_eq!(state.stack.len(), 1);
    match &state.stack[0].kind {
        crate::types::game_state::StackEntryKind::TriggeredAbility {
            ability,
            trigger_event,
            description,
            ..
        } => {
            assert!(matches!(ability.effect, Effect::GainLife { .. }));
            assert!(matches!(trigger_event, Some(GameEvent::SpellCast { .. })));
            assert_eq!(
                description.as_deref(),
                Some("Whenever you cast your second spell each turn")
            );
        }
        other => panic!("expected triggered ability on stack, got {other:?}"),
    }
}

#[test]
fn triggered_commander_modal_cap_uses_controller_board_state() {
    let mut state = GameState::new_two_player(42);
    let source_id = ObjectId(22);
    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::Unimplemented {
                name: "modal_placeholder".to_string(),
                description: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: None,
        modal: Some(ModalChoice {
            min_choices: 1,
            max_choices: 2,
            mode_count: 2,
            mode_descriptions: vec!["Create a token.".to_string(), "Put a counter.".to_string()],
            constraints: vec![ModalSelectionConstraint::ConditionalMaxChoices {
                condition: crate::types::ability::ModalSelectionCondition::Static {
                    condition: StaticCondition::ControlsCommander {
                        ownership: crate::types::ability::CommanderOwnership::Any,
                    },
                },
                max_choices: 2,
                otherwise_max_choices: 1,
            }],
            ..Default::default()
        }),
        mode_abilities: vec![
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ),
        ],
        description: Some("Choose one or both with commander".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);

    let mut selection_events = Vec::new();
    let waiting = begin_pending_trigger_target_selection(&mut state, &mut selection_events)
        .unwrap()
        .expect("modal choice should be required");
    match waiting {
        WaitingFor::AbilityModeChoice { modal, .. } => {
            assert_eq!(modal.max_choices, 1);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }

    let commander_id = create_object(
        &mut state,
        CardId(99),
        PlayerId(0),
        "Commander".to_string(),
        Zone::Battlefield,
    );
    state.objects.get_mut(&commander_id).unwrap().is_commander = true;
    let mut selection_events = Vec::new();
    let waiting = begin_pending_trigger_target_selection(&mut state, &mut selection_events)
        .unwrap()
        .expect("modal choice should still be required");
    match waiting {
        WaitingFor::AbilityModeChoice { modal, .. } => {
            assert_eq!(modal.max_choices, 2);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }
}

#[test]
fn trigger_target_selection_enforces_different_player_constraint() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: ObjectId(30),
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(
            crate::types::ability::ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Player,
                    damage_source: None,
                    excess: None,
                },
                vec![],
                ObjectId(30),
                PlayerId(0),
            )
            .sub_ability(crate::types::ability::ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Player,
                    damage_source: None,
                    excess: None,
                },
                vec![],
                ObjectId(30),
                PlayerId(0),
            )),
        ),
        timestamp: 1,
        target_constraints: vec![TargetSelectionConstraint::DifferentTargetPlayers],
        distribute: None,
        trigger_event: None,
        modal: None,
        mode_abilities: vec![],
        description: None,
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    state.waiting_for = WaitingFor::TriggerTargetSelection {
        player: PlayerId(0),
        trigger_controller: None,
        trigger_event: None,
        trigger_events: Vec::new(),
        target_slots: vec![
            crate::types::game_state::TargetSelectionSlot {
                legal_targets: vec![
                    TargetRef::Player(PlayerId(0)),
                    TargetRef::Player(PlayerId(1)),
                ],
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            },
            crate::types::game_state::TargetSelectionSlot {
                legal_targets: vec![
                    TargetRef::Player(PlayerId(0)),
                    TargetRef::Player(PlayerId(1)),
                ],
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            },
        ],
        mode_labels: Vec::new(),
        target_constraints: vec![TargetSelectionConstraint::DifferentTargetPlayers],
        selection: crate::types::game_state::TargetSelectionProgress::default(),
        source_id: None,
        description: None,
    };

    let invalid = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![
                TargetRef::Player(PlayerId(1)),
                TargetRef::Player(PlayerId(1)),
            ],
        },
    );
    assert!(invalid.is_err(), "same player should be rejected");

    let valid = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
        },
    )
    .unwrap();

    assert!(matches!(valid.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
    match &state.stack[0].kind {
        crate::types::game_state::StackEntryKind::TriggeredAbility { ability, .. } => {
            assert_eq!(
                crate::game::ability_utils::flatten_targets_in_chain(ability),
                vec![
                    TargetRef::Player(PlayerId(0)),
                    TargetRef::Player(PlayerId(1))
                ]
            );
        }
        other => panic!("expected triggered ability on stack, got {other:?}"),
    }
}

#[test]
fn choose_target_action_advances_trigger_selection_from_engine_state() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    let target_slots = vec![
        crate::types::game_state::TargetSelectionSlot {
            legal_targets: vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
            optional: false,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        },
        crate::types::game_state::TargetSelectionSlot {
            legal_targets: vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
            optional: false,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        },
    ];
    let target_constraints = vec![TargetSelectionConstraint::DifferentTargetPlayers];
    let trigger_event = GameEvent::DamageDealt {
        damage_batch_id: Default::default(),
        source_id: ObjectId(31),
        target: TargetRef::Object(ObjectId(99)),
        amount: 3,
        is_combat: true,
        excess: 0,
        source_incarnation: None,
        target_incarnation: None,
    };
    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: ObjectId(31),
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(
            crate::types::ability::ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Player,
                    damage_source: None,
                    excess: None,
                },
                vec![],
                ObjectId(31),
                PlayerId(0),
            )
            .sub_ability(crate::types::ability::ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Player,
                    damage_source: None,
                    excess: None,
                },
                vec![],
                ObjectId(31),
                PlayerId(0),
            )),
        ),
        timestamp: 1,
        target_constraints: target_constraints.clone(),
        distribute: None,
        trigger_event: Some(trigger_event.clone()),
        modal: None,
        mode_abilities: vec![],
        description: None,
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    state.waiting_for = WaitingFor::TriggerTargetSelection {
        player: PlayerId(0),
        trigger_controller: Some(PlayerId(0)),
        trigger_event: Some(trigger_event.clone()),
        trigger_events: vec![trigger_event.clone()],
        target_slots: target_slots.clone(),
        mode_labels: Vec::new(),
        target_constraints: target_constraints.clone(),
        selection: crate::game::ability_utils::begin_target_selection(
            &target_slots,
            &target_constraints,
        )
        .unwrap(),
        source_id: None,
        description: None,
    };

    let intermediate = apply_as_current(
        &mut state,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(PlayerId(0))),
        },
    )
    .unwrap();

    match intermediate.waiting_for {
        WaitingFor::TriggerTargetSelection {
            trigger_controller,
            trigger_event: prompt_event,
            trigger_events,
            selection,
            ..
        } => {
            assert_eq!(trigger_controller, Some(PlayerId(0)));
            assert_eq!(prompt_event, Some(trigger_event.clone()));
            assert_eq!(trigger_events, vec![trigger_event]);
            assert_eq!(selection.current_slot, 1);
            assert_eq!(
                selection.current_legal_targets,
                vec![TargetRef::Player(PlayerId(1))]
            );
        }
        other => panic!("expected trigger target selection, got {other:?}"),
    }

    let completed = apply_as_current(
        &mut state,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(PlayerId(1))),
        },
    )
    .unwrap();

    assert!(matches!(completed.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
}

#[test]
fn triggered_modal_modes_reject_unsatisfiable_target_constraints() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let pending = crate::game::triggers::PendingTrigger {
        source_id: ObjectId(40),
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::Unimplemented {
                name: "modal_placeholder".to_string(),
                description: None,
            },
            vec![],
            ObjectId(40),
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(97),
            card_id: CardId(97),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        }),
        modal: Some(ModalChoice {
            min_choices: 2,
            max_choices: 2,
            mode_count: 1,
            mode_descriptions: vec!["Target opponent reveals their hand.".to_string()],
            allow_repeat_modes: true,
            constraints: vec![ModalSelectionConstraint::DifferentTargetPlayers],
            ..Default::default()
        }),
        mode_abilities: vec![AbilityDefinition::new(
            AbilityKind::Database,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                damage_source: None,
                excess: None,
            },
        )],
        description: Some("Choose different target players".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    state.waiting_for = WaitingFor::AbilityModeChoice {
        player: PlayerId(0),
        modal: ModalChoice {
            min_choices: 2,
            max_choices: 2,
            mode_count: 1,
            mode_descriptions: vec!["Target opponent reveals their hand.".to_string()],
            allow_repeat_modes: true,
            constraints: vec![ModalSelectionConstraint::DifferentTargetPlayers],
            ..Default::default()
        },
        source_id: ObjectId(40),
        mode_abilities: vec![AbilityDefinition::new(
            AbilityKind::Database,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                damage_source: None,
                excess: None,
            },
        )],
        is_activated: false,
        ability_index: None,
        ability_cost: None,
        activation_cost_snapshot: None,
        unavailable_modes: vec![],
        activation_payment_mode: crate::types::game_state::CastPaymentMode::Auto,
    };

    let result = apply_as_current(
        &mut state,
        GameAction::SelectModes {
            indices: vec![0, 0],
        },
    );

    assert!(
        result.is_err(),
        "unsatisfiable target constraints should be rejected"
    );
}

#[test]
fn all_modes_exhausted_clears_pending_trigger() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    let source_id = ObjectId(50);
    let modal = ModalChoice {
        min_choices: 1,
        max_choices: 1,
        mode_count: 2,
        mode_descriptions: vec!["Mode A".to_string(), "Mode B".to_string()],
        constraints: vec![ModalSelectionConstraint::NoRepeatThisTurn],
        ..Default::default()
    };

    // Mark both modes as already chosen this turn by the trigger's source
    // incarnation (CR 400.7: history is keyed by the exact object).
    let source = ObjectIncarnationRef::of(source_id, 0);
    state.modal_modes_chosen_this_turn.insert((source, 0));
    state.modal_modes_chosen_this_turn.insert((source, 1));

    // CR 603.3c + CR 603.3d "Push first" contract migration.
    let mut pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ResolvedAbility::new(
            Effect::Unimplemented {
                name: "placeholder".to_string(),
                description: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        )),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: None,
        modal: Some(modal),
        mode_abilities: vec![
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 4 },
                    player: crate::types::ability::TargetFilter::Controller,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                    player: crate::types::ability::TargetFilter::Controller,
                },
            ),
        ],
        description: None,
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    // The trigger captured its source at incarnation 0 (CR 603.10a).
    pending
        .ability
        .set_test_trigger_source_recursive(0, CardId(50));
    let pending_for_state = pending.clone();
    let stack_before = state.stack.len();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);

    // Call the private function via the engine path.
    let mut selection_events = Vec::new();
    let result = begin_pending_trigger_target_selection(&mut state, &mut selection_events).unwrap();

    // CR 700.2b + CR 603.3c: All modes exhausted — no AbilityModeChoice
    // produced, defensive cleanup pops the in-construction entry and
    // clears both `pending_trigger` and `pending_trigger_entry`.
    assert!(result.is_none());
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_trigger_entry.is_none());
    assert_eq!(
        state.stack.len(),
        stack_before,
        "defensive cleanup must pop the in-construction entry",
    );
}

#[test]
fn modal_mode_tracking_resets_on_new_turn() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;

    let source = ObjectIncarnationRef::of(ObjectId(50), 0);
    state.modal_modes_chosen_this_turn.insert((source, 0));
    state.modal_modes_chosen_this_turn.insert((source, 1));
    state.modal_modes_chosen_this_game.insert((source, 0));

    // Simulate new turn.
    let mut events = Vec::new();
    super::turns::start_next_turn(&mut state, &mut events);

    // Turn-scoped should be cleared.
    assert!(state.modal_modes_chosen_this_turn.is_empty());
    // Game-scoped should persist.
    assert!(state.modal_modes_chosen_this_game.contains(&(source, 0)));
}

/// CR 603.3d: "If a choice is required when the triggered ability goes on the
/// stack but no legal choices can be made for it ... the ability is simply
/// removed from the stack." Removing it must release EVERY in-flight
/// construction cursor, including `pending_trigger_event_batch`.
///
/// Regression: Nimble Obstructionist ("When you cycle this card, counter target
/// activated or triggered ability you don't control") cycled with nothing legal
/// to counter took this drop path. The drop cleared `pending_trigger` and
/// `pending_trigger_firing` but leaked the batch, latching a dead `Cycled`
/// event into the game state permanently — it then poisoned the trigger event
/// context of every later trigger that paused for a choice (firing "whenever a
/// player cycles" / "whenever you draw" observers for a cycle that never
/// happened) and permanently failed the settled-state gate that lets contiguous
/// inert trigger runs skip priority.
#[test]
fn no_legal_target_trigger_drop_releases_pending_trigger_event_batch() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    let source_id = create_object(
        &mut state,
        CardId(20),
        PlayerId(0),
        "Cycled Trigger Source".to_string(),
        Zone::Graveyard,
    );

    // The battlefield is deliberately empty, so a creature-targeting trigger has
    // no legal target at choose-time — the CR 603.3d removal branch.
    let ability = ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Typed(TypedFilter::creature()),
            damage_source: None,
            excess: None,
        },
        Vec::new(),
        source_id,
        PlayerId(0),
    );

    let cycled_event = GameEvent::Cycled {
        player_id: PlayerId(0),
        object_id: source_id,
    };
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ability),
        timestamp: 1,
        target_constraints: Vec::new(),
        distribute: None,
        trigger_event: Some(cycled_event.clone()),
        modal: None,
        mode_abilities: vec![],
        description: Some("When you cycle this card, counter target ability".to_string()),
        may_trigger_origin: None,
        subject_match_count: None,
        damage_total: None,
        die_result: None,
        provenance: None,
    };
    let pending_for_state = pending.clone();
    let mut setup_events = Vec::new();
    let entry_id = crate::game::triggers::push_pending_trigger_to_stack(
        &mut state,
        pending,
        &mut setup_events,
    );
    state.pending_trigger = Some(Box::new(pending_for_state));
    mark_ordinary_pending_trigger_construction(&mut state, entry_id);
    // Production installs the carrier AFTER the push (the push drains it), which
    // is exactly the state a paused construction is re-entered in.
    state.pending_trigger_event_batch = vec![cycled_event];

    // Non-vacuity guard: the assertion below is only meaningful if the carrier is
    // actually populated going in. `push_pending_trigger_to_stack` DRAINS the
    // batch, so a future reordering of this fixture would silently turn the
    // regression assert into a tautology that passes with the fix reverted.
    assert!(
        !state.pending_trigger_event_batch.is_empty(),
        "fixture must enter the drop path with a populated carrier"
    );

    let mut selection_events = Vec::new();
    let waiting = crate::game::engine::begin_pending_trigger_target_selection(
        &mut state,
        &mut selection_events,
    )
    .expect("no-legal-target drop is not an engine error");

    assert!(
        waiting.is_none(),
        "CR 603.3d: a trigger with no legal target must not surface a prompt"
    );
    assert!(
        state.pending_trigger_event_batch.is_empty(),
        "CR 603.3d: removing the ability must release its event-batch carrier, \
         not latch a dead event into the game state"
    );
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_trigger_entry.is_none());
    assert!(state.pending_trigger_firing.is_none());
}

#[test]
fn required_target_loss_during_vandal_construction_reports_the_pending_entry() {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::events::StackResolutionOutcome;
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
    // CR 117.1a + CR 702.8a: the creature needs a real flash permission
    // to leave Reach Through Mists below it.
    s.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, &db);
    let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, &db);
    let source = s
        .add_creature_to_hand_from_oracle(
            P0,
            "Manic Vandal",
            2,
            2,
            "When this creature enters, destroy target artifact.",
        )
        .with_subtypes(vec!["Human", "Warrior"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    let first = s.add_real_card(P1, "Ornithopter", Zone::Battlefield, &db);
    let second = s.add_real_card(P1, "Ornithopter", Zone::Battlefield, &db);
    let mut pool: Vec<_> = (0..3)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect();
    pool.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    s.with_mana_pool(P0, pool);
    let mut r = s.build();
    r.cast(lower).commit();
    r.cast(source).commit();
    r.act(GameAction::PassPriority).unwrap();
    let placed = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        placed.waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    let entry = r.state().pending_trigger_entry.unwrap();
    assert_eq!(r.state().stack.back().unwrap().id, entry);
    assert_eq!(
        r.state().pending_trigger_firing,
        r.state().stack_trigger_firings.get(&entry).copied()
    );
    // Recovery invariant: the real Vandal construction above has two legal
    // artifacts. No public action can insert an unresolved X at this point.
    // Give a copy the X-sized target count used by Curse of the Swine,
    // without the X its caster would already have chosen.
    let mut unresolved = r.state().clone();
    let ability = &mut unresolved.pending_trigger.as_mut().unwrap().ability;
    ability.multi_target = Some(crate::types::ability::MultiTargetSpec::exact(
        QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::Variable { name: "X".into() },
        },
    ));
    ability.chosen_x = None;
    ability.trigger_source = None;
    *unresolved.stack.back_mut().unwrap().ability_mut().unwrap() = ability.as_ref().clone();
    let mut incompatible = unresolved.clone();
    assert!(matches!(
        crate::game::ability_utils::build_target_slots_for_announcement(
            &unresolved,
            &unresolved.pending_trigger.as_ref().unwrap().ability
        )
        .unwrap(),
        crate::game::ability_utils::TargetSlotBuildOutcome::RequiresChosenX
    ));
    let mut unknown_events = Vec::new();
    assert!(
        begin_pending_trigger_target_selection(&mut unresolved, &mut unknown_events)
            .expect("an unresolved target count retires the construction")
            .is_none()
    );
    assert!(unresolved.pending_trigger.is_none() && unresolved.pending_trigger_entry.is_none());
    assert!(
        unresolved.pending_trigger_firing.is_none()
            && unresolved.pending_trigger_event_batch.is_empty()
    );
    assert!(!unresolved.stack_trigger_firings.contains_key(&entry));
    assert!(!unresolved.stack_trigger_event_batches.contains_key(&entry));
    assert_eq!(unresolved.stack.len(), 1);
    assert_eq!(unresolved.stack.back().unwrap().id, lower);
    assert!(!unknown_events
        .iter()
        .any(|event| matches!(event, GameEvent::StackResolved { .. })));

    // With X supplied, both individual slots can be built. As on Lagrella,
    // the Magpie, a different-controller constraint can still disallow a pair.
    // Both available artifacts here belong to P1. Starting selection must
    // return its own error and leave recovery to the action boundary.
    let pending = incompatible.pending_trigger.as_mut().unwrap();
    pending.ability.chosen_x = Some(2);
    incompatible
        .stack
        .back_mut()
        .unwrap()
        .ability_mut()
        .unwrap()
        .chosen_x = Some(2);
    pending
        .target_constraints
        .push(TargetSelectionConstraint::ObjectControllers {
            relation: SharedQualityRelation::DoesNotShare,
        });
    let slots = crate::game::ability_utils::build_trigger_target_slots(
        &incompatible,
        &incompatible.pending_trigger.as_ref().unwrap().ability,
    )
    .unwrap()
    .expect("both artifacts are individually targetable");
    assert_eq!(slots.len(), 2);
    let mut output = Vec::new();
    assert!(
        matches!(begin_pending_trigger_target_selection(&mut incompatible, &mut output),
        Err(EngineError::ActionNotAllowed(message)) if message == "No legal target combinations available")
    );
    assert_eq!(incompatible.pending_trigger_entry, Some(entry));
    assert_eq!(incompatible.stack.back().unwrap().id, entry);
    assert!(output.is_empty());

    // Supplemental coherence recovery only: construction grants no response window.
    let mut departures = Vec::new();
    for target in [first, second] {
        crate::game::zones::move_to_zone(r.state_mut(), target, Zone::Graveyard, &mut departures);
    }
    let mut output = Vec::new();
    assert!(
        begin_pending_trigger_target_selection(r.state_mut(), &mut output)
            .unwrap()
            .is_none()
    );
    assert_eq!(output.iter().filter(|event| matches!(event,
        GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::NoLegalTarget } if *object_id == entry)).count(), 1);
    assert!(!output.iter().any(|event| matches!(
        event,
        GameEvent::StackPushed { .. } | GameEvent::AbilityTriggered { .. }
    )));
    assert!(r.state().pending_trigger.is_none() && r.state().pending_trigger_entry.is_none());
    assert!(
        r.state().pending_trigger_firing.is_none()
            && r.state().pending_trigger_event_batch.is_empty()
    );
    assert!(!r.state().stack_trigger_firings.contains_key(&entry));
    assert!(!r.state().stack_trigger_event_batches.contains_key(&entry));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack.back().unwrap().id, lower);
    assert!(!output.iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == lower)
    ));
}
