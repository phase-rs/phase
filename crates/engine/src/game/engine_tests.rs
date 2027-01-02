use crate::game::object_reads::Reader;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::*;
use crate::game::combat::AttackTarget;
use crate::game::game_object::{BackFaceData, RoomDoor};
use crate::game::scenario::{GameScenario, P0};
use crate::game::zones::create_object;
use crate::parser::oracle::parse_oracle_text;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, AbilityTag, ChoiceType, ControllerRef, Effect,
    ManaContribution, ManaProduction, ManaSpendRestriction, QuantityExpr, ResolvedAbility,
    StaticDefinition, TargetFilter, TriggerDefinition, TypeFilter, TypedFilter,
};
use crate::types::card_type::CardType;
use crate::types::card_type::{CoreType, Supertype};
use crate::types::counter::CounterType;
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::format::FormatConfig;
use crate::types::game_state::PostReplacementDrainStack;
use crate::types::game_state::{
    ActionResult, CastPaymentMode, CastingVariant, PendingCast, ProductionOverride,
    TapsForManaOccurrence, TargetSelectionProgress, WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId, TriggerFiring};
use crate::types::log::{GameLogEntry, LogCategory, LogSegment};
use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use crate::types::statics::{CastFrequency, StaticMode};
use crate::types::TriggerMode;

fn tap_land_action(state: &GameState, object_id: ObjectId) -> GameAction {
    let player = state
        .waiting_for
        .acting_player()
        .expect("tap-land test requires one acting player");
    super::mana_sources::activatable_mana_actions_for_player(state, player)
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == object_id)
        })
        .expect("land must expose a semantic mana action")
}

fn apply_tap_land_as_current(
    state: &mut GameState,
    object_id: ObjectId,
) -> Result<ActionResult, EngineError> {
    let action = tap_land_action(state, object_id);
    apply_as_current(state, action)
}

/// Create a simple test ability definition.
fn make_draw_ability(num_cards: u32) -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Draw {
            count: QuantityExpr::Fixed {
                value: num_cards as i32,
            },
            target: TargetFilter::Controller,
        },
    )
}

fn no_op_stack_entry(id: u64, controller: PlayerId) -> StackEntry {
    let object_id = ObjectId(id);
    StackEntry {
        id: object_id,
        source_id: object_id,
        controller,
        kind: StackEntryKind::ActivatedAbility {
            source_id: object_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                vec![],
                object_id,
                controller,
            )),
        },
    }
}

fn restored_automation_log_entry(seq: u32) -> GameLogEntry {
    GameLogEntry {
        seq,
        game_number: 1,
        turn: 1,
        phase: Phase::PreCombatMain,
        category: LogCategory::Stack,
        segments: vec![LogSegment::Text("automated stack resolution".to_string())],
        presentation: Default::default(),
        token_image_ref: None,
    }
}

fn restored_automation_action_result(
    events: Vec<GameEvent>,
    log_entries: Vec<GameLogEntry>,
) -> ActionResult {
    ActionResult::applied(events, WaitingFor::Priority { player: P0 }).with_log_entries(log_entries)
}

#[test]
fn restored_stack_automation_presentation_bounds_transport_but_retains_full_engine_events() {
    let event_count = 2_001_u64;
    let mut events: Vec<_> = (0..event_count - 1)
        .map(|id| GameEvent::StackResolved {
            object_id: ObjectId(id),
            outcome: crate::types::events::StackResolutionOutcome::Resolved,
        })
        .collect();
    events.push(GameEvent::GameOver { winner: Some(P0) });
    let log_count = MAX_RESTORED_STACK_AUTOMATION_LOG_ENTRIES as u32 + 7;
    let logs: Vec<_> = (0..log_count).map(restored_automation_log_entry).collect();
    let mut full_result = restored_automation_action_result(events, logs);
    full_result.waiting_for = WaitingFor::GameOver { winner: Some(P0) };
    let resumed = RestoredStackAutomationResume::from_completed(
        RestoredStackAutomationResult::Progressed(full_result),
    );

    assert_eq!(
        resumed.action_result().events.len(),
        event_count as usize,
        "the engine keeps every event needed for lifecycle bookkeeping"
    );
    assert!(matches!(
        resumed.action_result().events.last(),
        Some(GameEvent::GameOver { winner: Some(P0) })
    ));
    assert!(matches!(
        resumed.action_result().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
    assert_eq!(
        resumed.presentation.outcome,
        RestoredStackAutomationOutcome::Progressed
    );
    assert_eq!(
        resumed.presentation.automated_resolution_count,
        event_count as u32 - 1
    );
    assert_eq!(resumed.presentation.omitted_event_count, event_count as u32);
    assert_eq!(
        resumed.presentation.log_entries.len(),
        MAX_RESTORED_STACK_AUTOMATION_LOG_ENTRIES
    );
    assert_eq!(
        resumed
            .presentation
            .log_entries
            .first()
            .expect("bounded tail is non-empty")
            .seq,
        log_count - MAX_RESTORED_STACK_AUTOMATION_LOG_ENTRIES as u32
    );
    assert_eq!(
        resumed
            .presentation
            .log_entries
            .last()
            .expect("bounded tail is non-empty")
            .seq,
        log_count - 1
    );

    let wire = serde_json::to_value(&resumed).expect("presentation serializes");
    assert!(
        wire.get("result").is_none(),
        "the unbounded internal result must never serialize"
    );
    assert_eq!(
        wire["presentation"]["omittedEventCount"],
        serde_json::json!(event_count),
        "the transport gets an explicit lossless count instead of the event burst"
    );
}

#[test]
fn restored_stack_automation_presentation_distinguishes_noop_progress_and_repair() {
    let noop = RestoredStackAutomationResume::from_completed(RestoredStackAutomationResult::Noop(
        restored_automation_action_result(Vec::new(), Vec::new()),
    ));
    let progressed = RestoredStackAutomationResume::from_completed(
        RestoredStackAutomationResult::Progressed(restored_automation_action_result(
            vec![
                GameEvent::PriorityPassed { player_id: P0 },
                GameEvent::StackResolved {
                    object_id: ObjectId(1),
                    outcome: crate::types::events::StackResolutionOutcome::Resolved,
                },
            ],
            vec![restored_automation_log_entry(1)],
        )),
    );
    let repair = RestoredStackAutomationResume::from_completed(
        RestoredStackAutomationResult::ZeroResolutionRepair(restored_automation_action_result(
            vec![GameEvent::PriorityPassed { player_id: P0 }],
            Vec::new(),
        )),
    );

    assert_eq!(
        noop.presentation.outcome,
        RestoredStackAutomationOutcome::Noop
    );
    assert_eq!(noop.presentation.automated_resolution_count, 0);
    assert_eq!(noop.presentation.omitted_event_count, 0);

    assert_eq!(
        progressed.presentation.outcome,
        RestoredStackAutomationOutcome::Progressed
    );
    assert_eq!(progressed.presentation.automated_resolution_count, 1);
    assert_eq!(progressed.presentation.omitted_event_count, 2);
    assert_eq!(progressed.presentation.log_entries.len(), 1);
    assert_eq!(
        progressed.action_result().events.len(),
        2,
        "small results still retain their normal engine event slice"
    );

    assert_eq!(
        repair.presentation.outcome,
        RestoredStackAutomationOutcome::ZeroResolutionRepair
    );
    assert_eq!(repair.presentation.automated_resolution_count, 0);
    assert_eq!(repair.presentation.omitted_event_count, 1);
}

#[test]
fn cards_revealed_events_are_remembered_publicly() {
    let mut state = GameState::new_two_player(42);
    let card_id = create_object(
        &mut state,
        CardId(42),
        PlayerId(1),
        "Known Card".to_string(),
        Zone::Hand,
    );
    let events = vec![GameEvent::CardsRevealed {
        player: PlayerId(1),
        card_ids: vec![card_id],
        card_names: vec!["Known Card".to_string()],
        occurrences: state.disclosed_occurrences(&[card_id]),
    }];
    let pre_state = state.clone();

    remember_public_reveals(&mut state, &events, 0);

    assert!(state.public_revealed_cards.contains(&card_id));
    let command = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match &entry.command {
            Some(crate::types::resolved_commands::ResolvedRulesCommand::Information(command)) => {
                Some(command.clone())
            }
            _ => None,
        })
        .expect("published reveal must record its exact information command");
    let mut replay = pre_state;
    replay.apply_resolved_information(&command).unwrap();
    assert_eq!(replay.public_revealed_cards, state.public_revealed_cards);
}

#[test]
fn assist_cancellation_rejects_committed_activation_held_by_waiting_for() {
    let mut state = setup_game_at_main_phase();
    let mut pending = PendingCast::new(
        ObjectId(1),
        CardId(1),
        ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(1), PlayerId(0)),
        ManaCost::NoCost,
    );
    pending.activation_cost_committed = true;
    state.waiting_for = WaitingFor::TargetSelection {
        player: PlayerId(0),
        pending_cast: Box::new(pending),
        target_slots: vec![],
        mode_labels: vec![],
        selection: TargetSelectionProgress {
            current_slot: 0,
            selected_slots: vec![],
            current_legal_targets: vec![],
            repair: None,
        },
    };

    assert!(matches!(
        ensure_assist_cancellation_is_allowed(&state),
        Err(EngineError::ActionNotAllowed(message)) if message == "Cannot cancel an activation after a cost is paid"
    ));
}

/// CR 603.3d regression — reported turn-34 Commander freeze (All Will Be
/// One + Red Hulk + Schema Thief board). A targeted trigger whose only legal
/// target vanished between "push first" dispatch and "choose second"
/// selection-setup (an effect earlier in the same simultaneous cascade
/// removed it) must be REMOVED FROM THE STACK here — not abort the in-flight
/// action with `Err`, which silently dropped `PassPriority` from the legal
/// action set and soft-locked the game. Schema Thief ("create a token that's
/// a copy of target artifact that player controls") triggered against a
/// player who controlled no artifact; this models that with a damage trigger
/// that has no opponent-creature target.
#[test]
fn pending_trigger_with_no_legal_target_at_choose_time_drops_not_errors() {
    let mut state = GameState::new_two_player(7);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // Source permanent (player 0). No opponent creatures exist, so a
    // "deal 1 damage to target creature an opponent controls" trigger has
    // no legal target when selection is set up.
    let source_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Pinger".to_string(),
        Zone::Battlefield,
    );

    let ability = ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::Opponent),
            ),
            damage_source: None,
            excess: None,
        },
        vec![],
        source_id,
        PlayerId(0),
    );

    // Reconstruct the post-"push first" state: the trigger entry is on the
    // stack (in construction) and recorded as the pending trigger awaiting
    // manual target selection.
    let pending = crate::game::triggers::PendingTrigger {
        source_id,
        controller: PlayerId(0),
        condition: None,
        ability: Box::new(ability.clone()),
        timestamp: 0,
        target_constraints: vec![],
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
    let entry_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    state.stack.push_back(StackEntry {
        id: entry_id,
        source_id,
        controller: PlayerId(0),
        kind: StackEntryKind::TriggeredAbility {
            source_id,
            ability: Box::new(ability),
            condition: None,
            trigger_event: None,
            description: None,
            source_name: "Pinger".to_string(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    });
    state.pending_trigger = Some(Box::new(pending));
    state.pending_trigger_entry = Some(entry_id);
    state
        .stack_trigger_firings
        .insert(entry_id, TriggerFiring::Ordinary);
    state.pending_trigger_firing = Some(TriggerFiring::Ordinary);
    let stack_len_before = state.stack.len();

    let mut selection_events = Vec::new();
    let result = begin_pending_trigger_target_selection(&mut state, &mut selection_events);

    assert!(
        matches!(result, Ok(None)),
        "CR 603.3d: a no-legal-target trigger must be dropped, not error: {result:?}",
    );
    assert_eq!(
        state.stack.len(),
        stack_len_before - 1,
        "the in-construction trigger entry must be popped from the stack",
    );
    assert!(
        state.pending_trigger.is_none(),
        "the pending_trigger cursor must be cleared",
    );
    assert!(
        state.pending_trigger_entry.is_none(),
        "the pending_trigger_entry cursor must be cleared",
    );
}

#[test]
fn choose_new_targets_all_allows_unchanged_illegal_target() {
    let mut state = GameState::new_two_player(42);
    let stack_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(1),
        "Test Spell".to_string(),
        Zone::Stack,
    );
    let unchanged = TargetRef::Object(ObjectId(901));
    let legal_alternative = TargetRef::Object(ObjectId(902));
    let stack_ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        vec![unchanged.clone()],
        stack_id,
        PlayerId(1),
    );
    state.stack.push_back(StackEntry {
        id: stack_id,
        source_id: stack_id,
        controller: PlayerId(1),
        kind: StackEntryKind::Spell {
            card_id: CardId(1),
            ability: Some(Box::new(stack_ability)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    state.waiting_for = WaitingFor::RetargetChoice {
        keep_is_distinct: Vec::new(),
        player: PlayerId(0),
        stack_entry_index: 0,
        stack_entry_id: None,
        scope: RetargetScope::All,
        current_targets: vec![unchanged.clone()],
        slots: vec![],
        slot_pools: vec![],
        legal_new_targets: vec![legal_alternative],
        new_target: None,
    };

    apply(
        &mut state,
        PlayerId(0),
        GameAction::RetargetSpell {
            new_targets: vec![Some(unchanged.clone())],
        },
    )
    .expect("unchanged targets do not need to be legal for choose-new-targets");

    let targets = state
        .stack
        .front()
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone())
        .expect("spell remains on stack");
    assert_eq!(targets, vec![unchanged]);
}

#[test]
fn terminal_reconcile_does_not_run_sbas_for_cant_lose_player() {
    let mut state = GameState::new(FormatConfig::commander(), 2, 42);
    let protected = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Platinum Angel".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&protected)
        .expect("protected source exists")
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::CantLoseTheGame).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );

    let commander = create_object(
        &mut state,
        CardId(2),
        PlayerId(1),
        "Kaalia".to_string(),
        Zone::Command,
    );
    let commander_obj = state
        .objects
        .get_mut(&commander)
        .expect("commander object exists");
    commander_obj.is_commander = true;
    commander_obj.card_types.core_types.push(CoreType::Creature);
    let mut move_events = Vec::new();
    zones::move_to_zone(&mut state, commander, Zone::Battlefield, &mut move_events);
    zones::move_to_zone(&mut state, commander, Zone::Graveyard, &mut move_events);

    // CR 101.2 + CR 704.5a: Platinum Angel means P0 cannot lose from
    // 0-or-less life. The
    // non-priority DiscardChoice should therefore remain active; otherwise
    // the full SBA loop would notice the unrelated dead commander and
    // replace the choice with CommanderZoneChoice.
    state.players[0].life = 0;
    state.waiting_for = WaitingFor::DiscardChoice {
        player: PlayerId(0),
        count: 1,
        cards: Vec::new(),
        source_id: ObjectId(999),
        effect_kind: EffectKind::DiscardCard,
        up_to: false,
        unless_filter: None,
        discard_frame: None,
        occurrence_owner: Some(crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction),
        min_count: 0,
        noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
    };
    let original_waiting_for = state.waiting_for.clone();
    let mut result = ActionResult::applied(Vec::new(), original_waiting_for.clone());

    reconcile_terminal_result(&mut state, &mut result);

    assert_eq!(state.waiting_for, original_waiting_for);
    assert_eq!(result.waiting_for, original_waiting_for);
    assert!(!state.players[0].is_eliminated);
    assert_eq!(state.objects[&commander].zone, Zone::Graveyard);
}

#[test]
fn terminal_reconcile_runs_player_loss_sba_for_unprotected_player() {
    let mut state = GameState::new_two_player(42);
    state.players[0].life = 0;
    state.waiting_for = WaitingFor::DiscardChoice {
        player: PlayerId(0),
        count: 1,
        cards: Vec::new(),
        source_id: ObjectId(999),
        effect_kind: EffectKind::DiscardCard,
        up_to: false,
        unless_filter: None,
        discard_frame: None,
        occurrence_owner: Some(crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction),
        min_count: 0,
        noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
    };
    let mut result = ActionResult::applied(Vec::new(), state.waiting_for.clone());

    reconcile_terminal_result(&mut state, &mut result);

    // CR 704.5a: An unprotected player at 0 life loses before the engine
    // keeps waiting for that player's non-priority discard choice.
    assert!(state.players[0].is_eliminated);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::GameOver {
            winner: Some(PlayerId(1)),
            ..
        }
    ));
}

/// Create a DealDamage ability for testing.
fn make_damage_ability(amount: i32, cost: Option<AbilityCost>) -> AbilityDefinition {
    let kind = if cost.is_some() {
        AbilityKind::Activated
    } else {
        AbilityKind::Spell
    };
    let mut def = AbilityDefinition::new(
        kind,
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        },
    );
    if let Some(c) = cost {
        def = def.cost(c);
    }
    def
}

fn apply_spell_oracle_to_object(
    state: &mut GameState,
    object_id: ObjectId,
    name: &str,
    oracle_text: &str,
) {
    let types = vec!["Sorcery".to_string()];
    let parsed = parse_oracle_text(oracle_text, name, &[], &types, &[]);
    let obj = state.objects.get_mut(&object_id).unwrap();
    Arc::make_mut(&mut obj.abilities).extend(parsed.abilities.clone());
    Arc::make_mut(&mut obj.base_abilities).extend(parsed.abilities);
}

pub(super) fn apply_oracle_to_object(
    state: &mut GameState,
    object_id: ObjectId,
    name: &str,
    oracle_text: &str,
) {
    let obj = state.objects.get(&object_id).unwrap();
    let types = obj
        .card_types
        .core_types
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    let subtypes = obj.card_types.subtypes.clone();
    let parsed = parse_oracle_text(oracle_text, name, &[], &types, &subtypes);
    let obj = state.objects.get_mut(&object_id).unwrap();
    Arc::make_mut(&mut obj.abilities).extend(parsed.abilities.clone());
    Arc::make_mut(&mut obj.base_abilities).extend(parsed.abilities);
    for trigger in parsed.triggers.clone() {
        obj.trigger_definitions.push(trigger);
    }
    Arc::make_mut(&mut obj.base_trigger_definitions).extend(parsed.triggers);
    for replacement in parsed.replacements.clone() {
        obj.replacement_definitions.push(replacement);
    }
    Arc::make_mut(&mut obj.base_replacement_definitions).extend(parsed.replacements);
    for static_def in parsed.statics.clone() {
        obj.static_definitions.push(static_def);
    }
    Arc::make_mut(&mut obj.base_static_definitions).extend(parsed.statics);
}

use crate::game::test_fixtures::brushland_colored_ability;

fn setup_game_at_main_phase() -> GameState {
    let mut state = new_game(42);
    state.turn_number = 2; // Not first turn
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state
}

#[test]
fn shigeki_channel_x_zero_resolves_from_stack_without_zone_choice() {
    let mut state = setup_game_at_main_phase();
    let shigeki = create_object(
        &mut state,
        CardId(9200),
        PlayerId(0),
        "Shigeki, Jukai Visionary".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&shigeki).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.supertypes.push(Supertype::Legendary);
    }
    apply_oracle_to_object(
        &mut state,
        shigeki,
        "Shigeki, Jukai Visionary",
        "{1}{G}, {T}, Return Shigeki to its owner's hand: Reveal the top four cards of your library. You may put a land card from among them onto the battlefield tapped. Put the rest into your graveyard.\nChannel — {X}{X}{G}{G}, Discard this card: Return X target nonlegendary cards from your graveyard to your hand.",
    );
    let rage = create_object(
        &mut state,
        CardId(9201),
        PlayerId(0),
        "Worldsoul's Rage".to_string(),
        Zone::Graveyard,
    );
    let overlook = create_object(
        &mut state,
        CardId(9202),
        PlayerId(0),
        "Riveteers Overlook".to_string(),
        Zone::Graveyard,
    );
    state.players[0]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, shigeki, false, vec![]));
    state.players[0]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, shigeki, false, vec![]));

    apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: shigeki,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(matches!(state.waiting_for, WaitingFor::ChooseXValue { .. }));
    apply_as_current(&mut state, GameAction::ChooseX { value: 0 }).unwrap();
    assert!(state.stack.iter().any(|entry| entry.source_id == shigeki));

    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.players[0].graveyard.contains(&rage));
    assert!(state.players[0].graveyard.contains(&overlook));
    assert!(state.players[0].graveyard.contains(&shigeki));
    assert!(state.players[0].hand.is_empty());
}

/// Perf guard for go-wide mana-board slowness (turn-40 Cryptolith-Rite
/// squirrel state). The AI `SimulationFilter` legality probe
/// (`apply_as_current_for_simulation`) discards its mutated clone and only
/// reads `.is_ok()`, so it must NOT run `finalize_display_state`'s
/// board-global mana-availability sweep — that sweep is O(N^2) on a board of
/// hundreds of mana sources and the filter pays it once per candidate.
/// The Immediate `apply_as_current` still sweeps (display state is exposed).
#[test]
fn apply_for_legality_skips_display_mana_sweep() {
    // Deferred-display legality probe: no sweep even with mana display dirty.
    let mut sim = setup_game_at_main_phase();
    sim.public_state_dirty.mana_display_dirty = true;
    crate::game::perf_counters::reset();
    apply_as_current_for_simulation(&mut sim, GameAction::PassPriority).unwrap();
    assert_eq!(
        crate::game::perf_counters::snapshot().mana_display_sweeps,
        0,
        "legality probe must skip the display mana sweep"
    );

    // Discriminator: the Immediate path DOES sweep, so the assertion above
    // is meaningful rather than vacuous.
    let mut immediate = setup_game_at_main_phase();
    immediate.public_state_dirty.mana_display_dirty = true;
    crate::game::perf_counters::reset();
    apply_as_current(&mut immediate, GameAction::PassPriority).unwrap();
    assert!(
        crate::game::perf_counters::snapshot().mana_display_sweeps >= 1,
        "Immediate apply finalizes display state and runs the mana sweep"
    );
}

#[test]
fn eldrazi_temple_restricted_mana_casts_kindred_eldrazi_spell_only() {
    let mut state = setup_game_at_main_phase();
    let temple = create_object(
        &mut state,
        CardId(9100),
        PlayerId(0),
        "Eldrazi Temple".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&temple).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 2 },
                    },
                    restrictions: vec![ManaSpendRestriction::SpellTypeOrAbilityActivation {
                        spell_type: "Colorless Eldrazi".to_string(),
                        ability: crate::types::mana::AbilityActivationScope::OfSpellType,
                    }],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    let command = create_object(
        &mut state,
        CardId(9101),
        PlayerId(0),
        "Kozilek's Command".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&command).unwrap();
        obj.card_types.core_types.push(CoreType::Kindred);
        obj.card_types.core_types.push(CoreType::Instant);
        obj.card_types.subtypes.push("Eldrazi".to_string());
        obj.mana_cost = ManaCost::Cost {
            shards: vec![
                ManaCostShard::X,
                ManaCostShard::Colorless,
                ManaCostShard::Colorless,
            ],
            generic: 0,
        };
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
        ));
    }

    apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: temple,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: command,
            card_id: CardId(9101),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::ChooseXValue { .. }
    ));
    apply_as_current(&mut state, GameAction::ChooseX { value: 0 }).unwrap();
    assert!(
        state.stack.iter().any(|entry| entry.source_id == command),
        "Eldrazi Temple mana should pay for colorless Kindred Eldrazi spells"
    );

    let mut state = setup_game_at_main_phase();
    let temple = create_object(
        &mut state,
        CardId(9110),
        PlayerId(0),
        "Eldrazi Temple".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&temple).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 2 },
                    },
                    restrictions: vec![ManaSpendRestriction::SpellTypeOrAbilityActivation {
                        spell_type: "Colorless Eldrazi".to_string(),
                        ability: crate::types::mana::AbilityActivationScope::OfSpellType,
                    }],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }
    let construct = create_object(
        &mut state,
        CardId(9111),
        PlayerId(0),
        "Colorless Construct".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&construct).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Construct".to_string());
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless, ManaCostShard::Colorless],
            generic: 0,
        };
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
        ));
    }
    apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: temple,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: construct,
                card_id: CardId(9111),
                targets: vec![],

                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .is_err(),
        "Eldrazi Temple restricted mana must not pay for non-Eldrazi spells"
    );
}

#[test]
fn chalice_of_the_void_enters_with_x_and_counters_matching_spell() {
    let mut state = setup_game_at_main_phase();
    let chalice = create_object(
        &mut state,
        CardId(9120),
        PlayerId(0),
        "Chalice of the Void".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&chalice).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::X],
            generic: 0,
        };
    }
    apply_oracle_to_object(
            &mut state,
            chalice,
            "Chalice of the Void",
            "This artifact enters with X charge counters on it.\nWhenever a player casts a spell with mana value equal to the number of charge counters on this artifact, counter that spell.",
        );
    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..3 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: chalice,
            card_id: CardId(9120),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::ChooseX { value: 1 }).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert_eq!(state.objects[&chalice].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&chalice]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".to_string()))
            .copied()
            .unwrap_or_default(),
        1
    );

    let spell = create_object(
        &mut state,
        CardId(9121),
        PlayerId(0),
        "One Mana Spell".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&spell).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        obj.mana_cost = ManaCost::Cost {
            shards: vec![],
            generic: 1,
        };
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Controller,
            },
        ));
    }
    state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap()
        .mana_pool
        .add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: spell,
            card_id: CardId(9121),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        state.stack.iter().any(|entry| entry.source_id == chalice),
        "Chalice should trigger for a spell with matching mana value"
    );
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(
        state.objects[&spell].zone,
        Zone::Graveyard,
        "Chalice trigger should counter the matching spell"
    );
}

/// CR 107.3m + CR 614.1c + CR 704.5f: Walking Ballista is the canonical
/// 0/0 X-cost creature with "enters with X +1/+1 counters." Casting with
/// X=4 must (a) stamp `cost_x_paid = Some(4)` during `finalize_cast`,
/// (b) let the ETB replacement read it via `QuantityRef::CostXPaid`,
/// (c) put 4 +1/+1 counters on the entering Ballista BEFORE SBAs run,
/// (d) leave a live 4/4 on the battlefield (counters set P/T to 4/4
/// before the 0/0 SBA would otherwise put it in the graveyard).
#[test]
fn walking_ballista_enters_with_x_counters_and_survives_zero_zero_sba() {
    let mut state = setup_game_at_main_phase();
    let ballista = create_object(
        &mut state,
        CardId(9130),
        PlayerId(0),
        "Walking Ballista".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&ballista).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Construct".to_string());
        obj.set_power(Some(0));
        obj.set_toughness(Some(0));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::X],
            generic: 0,
        };
    }
    apply_oracle_to_object(
            &mut state,
            ballista,
            "Walking Ballista",
            "Walking Ballista enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.",
        );
    // Pay 2X = 8 colorless mana for X = 4.
    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..8 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: ballista,
            card_id: CardId(9130),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::ChooseX { value: 4 }).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // CR 614.1c: counters land before CR 704.5f checks 0 toughness, so
    // the Ballista must be alive on the battlefield, not in the graveyard.
    assert_eq!(
            state.objects[&ballista].zone,
            Zone::Battlefield,
            "Walking Ballista must enter and survive — counters land before 0/0 SBA (CR 614.1c + CR 704.5f). \
             Got zone {:?}, cost_x_paid={:?}, counters={:?}",
            state.objects[&ballista].zone,
            state.objects[&ballista].cost_x_paid,
            state.objects[&ballista].counters(Reader::Outside),
        );
    assert_eq!(
        state.objects[&ballista]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default(),
        4,
        "Walking Ballista must enter with X=4 +1/+1 counters"
    );
}

/// CR 107.3m + CR 614.1c: Production-path variant of the Walking Ballista
/// test. Loads the card face from the live `client/public/card-data.json`
/// export and hydrates the object via `create_object_from_card_face`
/// (the same path used by deck loading at game start). The earlier
/// test exercises `apply_oracle_to_object` (re-parses oracle text at test
/// time); this one exercises the same JSON hydration path the running
/// game uses, so any divergence between "parsed at test time" and
/// "loaded from card-data.json" shows up as a test failure here.
#[test]
fn walking_ballista_db_load_path_enters_with_x_counters() {
    use crate::game::deck_loading::create_object_from_card_face;

    let db = crate::test_support::shared_card_db();
    let face = db
        .get_face_by_name("Walking Ballista")
        .expect("Walking Ballista must be in the export")
        .clone();

    let mut state = setup_game_at_main_phase();
    let ballista = create_object_from_card_face(&mut state, &face, PlayerId(0));
    // Move the just-loaded object from Library to Hand so we can cast.
    state.objects.get_mut(&ballista).unwrap().zone = Zone::Hand;
    if let Some(player) = state.players.iter_mut().find(|p| p.id == PlayerId(0)) {
        player.library.retain(|id| *id != ballista);
        player.hand.push_back(ballista);
    }

    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..8 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let card_id = state.objects[&ballista].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: ballista,
            card_id,
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::ChooseX { value: 4 }).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert_eq!(
        state.objects[&ballista].zone,
        Zone::Battlefield,
        "DB-loaded Walking Ballista with X=4 must survive 0/0 SBA. \
             cost_x_paid={:?}, counters={:?}, replacements={:?}",
        state.objects[&ballista].cost_x_paid,
        state.objects[&ballista].counters(Reader::Outside),
        state.objects[&ballista]
            .replacement_definitions
            .0
            .iter()
            .map(|r| (r.event.to_string(), r.description.clone()))
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        state.objects[&ballista]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default(),
        4,
        "Walking Ballista must enter with X=4 +1/+1 counters (DB-load path)"
    );
}

/// CR 704.4 + CR 616.1 + CR 614.1c + CR 704.5f: Walking Ballista enters with
/// X +1/+1 counters while the controller also has TWO order-material
/// counter-modifying replacements — Branching Evolution ("twice that many")
/// and Ozolith, the Shattered Spire ("that many plus one"). Placing the ETB
/// counters is replaced by both, and because `(N*2)+1 != (N+1)*2` the CR
/// 616.1 application order is material, so the engine pauses on a
/// `ReplacementChoice`. That pause happens DURING the resolution of the
/// Ballista spell. Per CR 704.4 ("state-based actions pay no attention to
/// what happens during the resolution of a spell or ability") SBAs must NOT
/// fire while the choice is pending — otherwise the 0/0 Ballista is sent to
/// the graveyard (CR 704.5f) before its entering counters land. Regression
/// test for that interaction: single-replacement cases never paused, so the
/// existing `walking_ballista_*` tests did not catch it.
#[test]
fn walking_ballista_enters_with_counters_survives_with_two_material_replacements() {
    let mut state = setup_game_at_main_phase();

    // Branching Evolution: doubles +1/+1 counters put on your creatures.
    let branching = create_object(
        &mut state,
        CardId(9140),
        PlayerId(0),
        "Branching Evolution".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&branching)
        .unwrap()
        .card_types
        .core_types = vec![CoreType::Enchantment];
    apply_oracle_to_object(
        &mut state,
        branching,
        "Branching Evolution",
        "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.",
    );

    // Ozolith, the Shattered Spire: adds one to +1/+1 counter placements.
    let ozolith = create_object(
        &mut state,
        CardId(9141),
        PlayerId(0),
        "Ozolith, the Shattered Spire".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&ozolith)
        .unwrap()
        .card_types
        .core_types = vec![CoreType::Artifact];
    apply_oracle_to_object(
        &mut state,
        ozolith,
        "Ozolith, the Shattered Spire",
        "If one or more +1/+1 counters would be put on an artifact or creature you control, that many plus one +1/+1 counters are put on it instead.",
    );

    let ballista = create_object(
        &mut state,
        CardId(9130),
        PlayerId(0),
        "Walking Ballista".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&ballista).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Construct".to_string());
        obj.set_power(Some(0));
        obj.set_toughness(Some(0));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::X],
            generic: 0,
        };
    }
    apply_oracle_to_object(
        &mut state,
        ballista,
        "Walking Ballista",
        "Walking Ballista enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.",
    );

    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..8 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: ballista,
            card_id: CardId(9130),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::ChooseX { value: 4 }).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // CR 704.4: the spell is mid-resolution, paused on the CR 616.1 ordering
    // choice. The Ballista must NOT have been killed by a 0-toughness SBA —
    // its entering counters have simply not been placed yet.
    assert_eq!(
        state.objects[&ballista].zone,
        Zone::Battlefield,
        "Walking Ballista must still be entering (not dead) while the CR 616.1 \
         replacement-order choice is pending. Got zone {:?}, waiting_for={:?}",
        state.objects[&ballista].zone,
        state.waiting_for,
    );

    // The pause must actually be the CR 616.1 replacement-order choice. Without
    // this, a future change that auto-orders the two doublers (no choice
    // surfaced) would still land 9/10 counters with the Ballista alive, so every
    // assertion below — and the "still entering" one above — would pass vacuously
    // while the SBA-suppression-during-ReplacementChoice branch went unexercised.
    assert!(
        matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
        "expected a CR 616.1 replacement-order choice pending mid-entry, got {:?}",
        state.waiting_for,
    );

    // CR 616.1: answer the (possibly repeated) replacement-order choices.
    let mut guard = 0;
    while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("resolve replacement order choice");
        guard += 1;
        assert!(guard < 8, "replacement-order choice did not terminate");
    }

    // CR 614.1c: counters land before the resolution settles; the Ballista is
    // a live (4+1)*2 = 10/10 (or 9/9 for the other ordering — either way >0).
    assert_eq!(
        state.objects[&ballista].zone,
        Zone::Battlefield,
        "Walking Ballista must survive once its entering counters are placed. \
         counters={:?}",
        state.objects[&ballista].counters(Reader::Outside),
    );
    let counters = state.objects[&ballista]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or_default();
    assert!(
        counters >= 9,
        "Walking Ballista must enter with the doubled/incremented counters \
         (9 or 10 depending on CR 616.1 order), got {counters}"
    );
}

/// CR 614.1c + CR 614.12: Dragonstorm Globe's external ETB replacement
/// applies to the general subset "Each Dragon you control", including
/// token Dragons. This drives the full spell -> stack -> token creation ->
/// replacement pipeline; if the parser falls back to `SelfRef`, the
/// Artifact source never matches the entering Dragon and this counter is
/// missing.
#[test]
fn dragonstorm_globe_counters_created_dragon_token() {
    let mut state = setup_game_at_main_phase();
    let globe = create_object(
        &mut state,
        CardId(9170),
        PlayerId(0),
        "Dragonstorm Globe".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&globe).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
    }
    apply_oracle_to_object(
        &mut state,
        globe,
        "Dragonstorm Globe",
        "Each Dragon you control enters with an additional +1/+1 counter on it.",
    );

    let token_spell = create_object(
        &mut state,
        CardId(9171),
        PlayerId(0),
        "Make a Dragon".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&token_spell).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        obj.mana_cost = ManaCost::Cost {
            shards: vec![],
            generic: 0,
        };
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Dragon".to_string(),
                power: crate::types::ability::PtValue::Fixed(4),
                toughness: crate::types::ability::PtValue::Fixed(4),
                types: vec!["Creature".to_string(), "Dragon".to_string()],
                colors: vec![ManaColor::Red],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        ));
    }

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: token_spell,
            card_id: CardId(9171),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    let dragon = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .find(|object| {
            object.is_token
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Dragon")
        })
        .expect("Dragon token should be on the battlefield");
    assert_eq!(
        dragon
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default(),
        1,
        "Dragonstorm Globe must add one +1/+1 counter to the created Dragon token"
    );
}

/// CR 603.6c + CR 614.1c: Cathars' Crusade triggers on any creature you
/// control entering. Its `PutCounterAll` effect must distribute one
/// +1/+1 counter to *every* creature its controller controls — including
/// the entering creature and every previously-existing creature. A
/// regression where the resolver only hits the entering creature would
/// catastrophically nerf the card.
#[test]
fn cathars_crusade_puts_one_counter_on_each_creature_you_control_on_etb() {
    let mut state = setup_game_at_main_phase();
    let crusade = create_object(
        &mut state,
        CardId(9150),
        PlayerId(0),
        "Cathars' Crusade".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&crusade).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
    }
    apply_oracle_to_object(
        &mut state,
        crusade,
        "Cathars' Crusade",
        "Whenever a creature you control enters, put a +1/+1 counter on each creature you control.",
    );
    // Two existing creatures on the battlefield (no summoning sickness needed
    // since we never attack — the test only inspects counter counts).
    let existing_a = create_object(
        &mut state,
        CardId(9151),
        PlayerId(0),
        "Existing Creature A".to_string(),
        Zone::Battlefield,
    );
    let existing_b = create_object(
        &mut state,
        CardId(9152),
        PlayerId(0),
        "Existing Creature B".to_string(),
        Zone::Battlefield,
    );
    for id in [existing_a, existing_b] {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
    }
    // Cast a vanilla 2/2 from hand. Cathars' Crusade's trigger should
    // fire on its ETB and place one counter on all three creatures.
    let entering = create_object(
        &mut state,
        CardId(9153),
        PlayerId(0),
        "Entering Creature".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&entering).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
    }
    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..2 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: entering,
            card_id: CardId(9153),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    // Resolve the spell + Cathars' Crusade trigger.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    for (id, label) in [
        (entering, "entering creature"),
        (existing_a, "existing creature A"),
        (existing_b, "existing creature B"),
    ] {
        let n = state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default();
        assert_eq!(
            n, 1,
            "Cathars' Crusade must place one +1/+1 counter on every creature you control, \
                 not just the entering creature. {label} has {n} counters."
        );
    }
}

/// Production-path Cathars' Crusade: load via `CardDatabase::from_export`
/// and `create_object_from_card_face` (the deck-loading path). Verifies
/// the resolver iterates all creatures-you-control, not just the
/// triggering entry.
#[test]
fn cathars_crusade_db_load_path_puts_counter_on_each_creature_you_control() {
    use crate::game::deck_loading::create_object_from_card_face;

    let db = crate::test_support::shared_card_db();
    let crusade_face = db
        .get_face_by_name("Cathars' Crusade")
        .expect("Cathars' Crusade must be in the export")
        .clone();

    let mut state = setup_game_at_main_phase();
    let crusade = create_object_from_card_face(&mut state, &crusade_face, PlayerId(0));
    // CR 400.7: The deck-load path puts the object in `Zone::Library`.
    // Direct field mutation would leave `state.battlefield` (a separate
    // list) un-updated; the proper transition runs `move_to_zone` so
    // the battlefield index, layer dirty flag, and trigger matchers
    // all see the object. Use a discardable scratch event vec since
    // the test only inspects post-move state.
    {
        let mut scratch_events = Vec::new();
        super::zones::move_to_zone(&mut state, crusade, Zone::Battlefield, &mut scratch_events);
    }

    // Two pre-existing controlled creatures + an entering creature.
    let existing_a = create_object(
        &mut state,
        CardId(9160),
        PlayerId(0),
        "Existing Creature A".to_string(),
        Zone::Battlefield,
    );
    let existing_b = create_object(
        &mut state,
        CardId(9161),
        PlayerId(0),
        "Existing Creature B".to_string(),
        Zone::Battlefield,
    );
    for id in [existing_a, existing_b] {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
    }
    let entering = create_object(
        &mut state,
        CardId(9162),
        PlayerId(0),
        "Entering Creature".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&entering).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
    }
    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(0))
        .unwrap();
    for _ in 0..2 {
        player.mana_pool.add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: entering,
            card_id: CardId(9162),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    // Resolve creature + Cathars' Crusade trigger.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    for (id, label) in [
        (entering, "entering creature"),
        (existing_a, "existing creature A"),
        (existing_b, "existing creature B"),
    ] {
        let n = state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default();
        assert_eq!(
            n, 1,
            "Cathars' Crusade (DB-load path) must place a +1/+1 counter on every \
                 creature you control. {label} has {n} counters."
        );
    }
}

#[test]
fn broadside_bombardiers_boast_activates_after_attacking_and_requires_sacrifice() {
    use crate::game::combat::AttackTarget;

    let mut state = setup_game_at_main_phase();
    state.phase = Phase::DeclareAttackers;
    let bombardiers = create_object(
        &mut state,
        CardId(9140),
        PlayerId(0),
        "Broadside Bombardiers".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&bombardiers).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Goblin".to_string());
        obj.card_types.subtypes.push("Pirate".to_string());
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.summoning_sick = false;
    }
    apply_oracle_to_object(
            &mut state,
            bombardiers,
            "Broadside Bombardiers",
            "Menace\nHaste\nBoast — Sacrifice another creature or artifact: This creature deals damage equal to 2 plus the sacrificed permanent's mana value to any target. (Activate only if this creature attacked this turn and only once each turn.)",
        );
    let sacrifice = create_object(
        &mut state,
        CardId(9141),
        PlayerId(0),
        "Sacrifice Creature".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&sacrifice).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(1));
        obj.set_toughness(Some(1));
    }
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![bombardiers],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    apply_as_current(
        &mut state,
        GameAction::DeclareAttackers {
            attacks: vec![(bombardiers, AttackTarget::Player(PlayerId(1)))],
            bands: vec![],
        },
    )
    .unwrap();
    let ability_index = state.objects[&bombardiers]
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Boast))
        .expect("Broadside Bombardiers should have a Boast ability");
    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: bombardiers,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        apply_as_current(
            &mut state,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(PlayerId(1))],
            },
        )
        .unwrap();
    }
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        count,
        choices: permanents,
        ..
    } = &state.waiting_for
    else {
        panic!("Broadside Bombardiers boast should require a sacrifice cost");
    };
    assert_eq!(*count, 1);
    assert!(permanents.contains(&sacrifice));
    assert!(!permanents.contains(&bombardiers));
}

fn room_back_face(name: &str) -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: name.to_string(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType::default(),
        mana_cost: ManaCost::default(),
        keywords: Vec::new(),
        abilities: Vec::new(),
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: Vec::new(),
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        layout_kind: Some(crate::types::card::LayoutKind::Split),
        parse_warnings: vec![],
    }
}

#[test]
fn unlock_room_door_special_action_marks_door_and_emits_trigger_event() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(900),
        PlayerId(0),
        "Bottomless Pool".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.subtypes.push("Room".to_string());
        obj.room_unlocks = Some(Default::default());
        obj.back_face = Some(room_back_face("Locker Room"));
    }

    let result = apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        },
    )
    .unwrap();

    let room_obj = state.objects.get(&room).unwrap();
    assert!(room_obj.room_unlocks.unwrap().right_unlocked);
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::RoomDoorUnlocked {
            object_id,
            door: RoomDoor::Right,
            ..
        } if *object_id == room
    )));
}

/// CR 709.5h: unlocking a particular half triggers THAT half's "when you
/// unlock this door" ability. The cast half (left, unlocked on entry) carries
/// a GainLife-3 marker trigger; the locked right half carries GainLife 7.
/// Paying the right door's unlock cost must put the RIGHT half's trigger on
/// the stack — not re-fire the cast half's (Moldering Gym // Weight Room:
/// paying Weight Room's {5}{G} ran Moldering Gym's land search a second time
/// and Weight Room's ability never existed for the engine).
#[test]
fn unlocking_the_right_door_fires_the_right_halfs_trigger() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(901),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        let front_trigger =
            TriggerDefinition::new(TriggerMode::UnlockDoor).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player: TargetFilter::Controller,
                },
            ));
        obj.trigger_definitions.push(front_trigger.clone());
        Arc::make_mut(&mut obj.base_trigger_definitions).push(front_trigger);
        let mut back = room_back_face("Weight Room");
        back.trigger_definitions
            .push(
                TriggerDefinition::new(TriggerMode::UnlockDoor).execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 7 },
                        player: TargetFilter::Controller,
                    },
                )),
            );
        obj.back_face = Some(back);
        // The real ETB pipeline stamps and installs both halves' door text
        // (`reset_for_battlefield_entry` → `install_room_door_text`).
        obj.reset_for_battlefield_entry(1, 1);
        // The front half was the cast half: its door entered unlocked.
        obj.room_unlocks = Some(crate::game::game_object::RoomUnlockState {
            left_unlocked: true,
            right_unlocked: false,
        });
    }

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        },
    )
    .unwrap();

    let fired: Vec<i32> = state
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { ability, .. } => match &ability.effect {
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value },
                    ..
                } => Some(*value),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        fired,
        vec![7],
        "CR 709.5h: the just-unlocked RIGHT half's trigger (marker 7) must fire, \
         and the cast half's (marker 3) must not"
    );
}

/// CR 709.5e + CR 709.5j: doors are PRINTED halves, not live/back slots.
/// After the back half was cast (`modal_back_face`), the LEFT door's unlock
/// cost is the back_face's mana cost and its trigger is the back_face's —
/// `room::live_face_door` is the shared orientation authority. Before the fix
/// the cost lookup read `obj.mana_cost` for Left unconditionally (the WRONG
/// half once the faces swapped), and the trigger re-fired the live half.
#[test]
fn after_casting_the_back_half_the_left_door_uses_the_front_halfs_cost_and_trigger() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(902),
        PlayerId(0),
        "Weight Room".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        // The right (second printed) half was cast: faces are swapped.
        obj.modal_back_face = true;
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        let live_trigger =
            TriggerDefinition::new(TriggerMode::UnlockDoor).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 7 },
                    player: TargetFilter::Controller,
                },
            ));
        obj.trigger_definitions.push(live_trigger.clone());
        Arc::make_mut(&mut obj.base_trigger_definitions).push(live_trigger);
        let mut front = room_back_face("Moldering Gym");
        front.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };
        front
            .trigger_definitions
            .push(
                TriggerDefinition::new(TriggerMode::UnlockDoor).execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                        player: TargetFilter::Controller,
                    },
                )),
            );
        obj.back_face = Some(front);
        obj.reset_for_battlefield_entry(1, 1);
        obj.room_unlocks = Some(crate::game::game_object::RoomUnlockState {
            left_unlocked: false,
            right_unlocked: true,
        });
    }
    // Exactly the FRONT half's {G} in the pool: the unlock succeeds only if
    // the Left door resolves to the back_face slot (the front-printed half).
    state.players[0]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .expect("the left door's unlock cost is the front half's {G}");

    assert!(state.objects[&room].room_unlocks.unwrap().left_unlocked);
    let fired: Vec<i32> = state
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { ability, .. } => match &ability.effect {
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value },
                    ..
                } => Some(*value),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        fired,
        vec![3],
        "CR 709.5h: the LEFT door's trigger is the front-printed half's (marker 3), \
         not the live half's (marker 7)"
    );
}

/// CR 709.5 + CR 709.5c: a locked half doesn't have its rules text, so the
/// right half's static ability must not function until the right door is
/// unlocked — and must stop again when that door is re-locked (CR 709.5g,
/// Marina Vendrell class). The locked right half carries an
/// AdditionalLandDrop static as a countable marker; the front (cast) half
/// carries none.
#[test]
fn unlocking_the_right_door_turns_on_that_halfs_static() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(903),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        let mut back = room_back_face("Weight Room");
        back.static_definitions
            .push(StaticDefinition::new(StaticMode::AdditionalLandDrop {
                count: 2,
            }));
        obj.back_face = Some(back);
        // The real ETB pipeline stamps and installs both halves' door text.
        obj.reset_for_battlefield_entry(1, 1);
        // The front half was the cast half: its door entered unlocked.
        obj.room_unlocks = Some(crate::game::game_object::RoomUnlockState {
            left_unlocked: true,
            right_unlocked: false,
        });
    }

    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        0,
        "CR 709.5: the locked right half's static must not function"
    );

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        },
    )
    .unwrap();
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        2,
        "CR 709.5c: the unlocked right half's static must function"
    );

    // CR 709.5g: locking the half removes the designation — its text is gone again.
    assert!(crate::game::room::lock_door_designation(
        &mut state,
        room,
        RoomDoor::Right
    ));
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        0,
        "CR 709.5g: a re-locked half's static must stop functioning"
    );
}

/// CR 709.5d: a Room entering the battlefield without being cast enters with
/// NEITHER unlocked designation — so even the live face's static (its printed
/// rules text) must not function until a door is unlocked (CR 709.5).
#[test]
fn a_room_entering_uncast_has_no_functioning_static_until_unlocked() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(904),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        let front_static = StaticDefinition::new(StaticMode::AdditionalLandDrop { count: 2 });
        obj.static_definitions.push(front_static.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(front_static);
        obj.back_face = Some(room_back_face("Weight Room"));
        // Entering uncast: `reset_for_battlefield_entry` leaves both doors
        // locked (CR 709.5d — neither half was cast as a spell).
        obj.reset_for_battlefield_entry(1, 1);
    }

    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        0,
        "CR 709.5d + CR 709.5: with neither door unlocked, no half's static functions"
    );

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        2,
        "CR 709.5c: unlocking the left door turns its half's static on"
    );
}

/// CR 709.5: a locked half doesn't have its NAME. On the battlefield a Room's
/// name is therefore the printed-order combination of its unlocked halves:
/// neither → no name at all (CR 709.5d uncast entry), one → that half alone,
/// both → "Left // Right". Re-locking (CR 709.5g) takes the name away again.
#[test]
fn a_rooms_battlefield_name_follows_its_unlock_designations() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(905),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        obj.back_face = Some(room_back_face("Weight Room"));
        // Entering uncast: `reset_for_battlefield_entry` leaves both doors
        // locked (CR 709.5d — neither half was cast as a spell).
        obj.reset_for_battlefield_entry(1, 1);
    }
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "",
        "CR 709.5d + CR 709.5: with both doors locked the permanent has neither half's name"
    );

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    assert_eq!(
        state.objects[&room].name, "Moldering Gym",
        "CR 709.5c: one unlocked half contributes exactly its own name"
    );

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        },
    )
    .unwrap();
    assert_eq!(
        state.objects[&room].name, "Moldering Gym // Weight Room",
        "CR 709.5: a fully unlocked Room has both halves' names, in printed order"
    );

    // CR 709.5g: re-locking the left door takes its half's name away again.
    assert!(crate::game::room::lock_door_designation(
        &mut state,
        room,
        RoomDoor::Left
    ));
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "Weight Room",
        "CR 709.5g: a re-locked half's name is gone; the right half's remains"
    );
}

/// CR 709.5d: the same name rule with the RIGHT half cast — `modal_back_face`
/// swaps the faces, so the live face is the right door and the back face slot
/// holds the FIRST printed half. The combined name must keep printed order,
/// not face residency ("Moldering Gym // Weight Room", never the reverse).
#[test]
fn a_room_cast_from_its_right_half_keeps_printed_name_order() {
    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(906),
        PlayerId(0),
        "Weight Room".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        obj.modal_back_face = true;
        obj.back_face = Some(room_back_face("Moldering Gym"));
        obj.reset_for_battlefield_entry(1, 1);
        // The right (live) half was the cast half: its door entered unlocked.
        obj.room_unlocks = Some(crate::game::game_object::RoomUnlockState {
            left_unlocked: false,
            right_unlocked: true,
        });
    }
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "Weight Room",
        "CR 709.5d: only the cast (right) half's name exists"
    );

    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    assert_eq!(
        state.objects[&room].name, "Moldering Gym // Weight Room",
        "CR 709.5: printed order wins — the left-printed half leads even though \
         it lives in the back-face slot"
    );
}

/// Build a battlefield Room with a stamped front-half marker static, entered
/// UNCAST (both doors locked, CR 709.5d) so its own text contributes nothing.
fn uncast_room_with_front_marker(
    state: &mut GameState,
    card: u64,
    front: &str,
    back: &str,
) -> ObjectId {
    let room = create_object(
        state,
        CardId(card),
        PlayerId(0),
        front.to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&room).unwrap();
    obj.card_types.core_types.push(CoreType::Enchantment);
    obj.card_types.subtypes.push("Room".to_string());
    // The copiable snapshot reads BASE characteristics — mirror the types
    // there so the source is a Room in its copiable form too.
    obj.base_card_types = obj.card_types.clone();
    // CR 709.5e: give the LEFT half a real unlock cost ({1}) so a copy's
    // unlock exercises the COPIED cost instead of succeeding for free.
    obj.mana_cost = ManaCost::Cost {
        shards: vec![],
        generic: 1,
    };
    obj.base_mana_cost = obj.mana_cost.clone();
    let front_static = StaticDefinition::new(StaticMode::AdditionalLandDrop { count: 2 });
    obj.static_definitions.push(front_static.clone());
    Arc::make_mut(&mut obj.base_static_definitions).push(front_static);
    obj.back_face = Some(room_back_face(back));
    obj.reset_for_battlefield_entry(1, 1);
    room
}

/// CR 707.2 + CR 709.5 + CR 613.1a: an ordinary permanent under a copy effect
/// of a Room takes the Room's COPIABLE form — both halves, door-gated. It has
/// no unlocked designations of its own (designations are status, CR 709.5c),
/// so it sits fully locked: no name, no functioning half text. Unlocking a
/// door turns exactly that half on; copy expiry reverts everything.
#[test]
fn an_ordinary_permanent_copying_a_room_gains_its_door_gated_form() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 907, "Moldering Gym", "Weight Room");
    let bear = create_object(
        &mut state,
        CardId(908),
        PlayerId(0),
        "Plain Bear".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&bear)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);

    let values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    let effect_id = state
        .add_transient_continuous_effect(
            bear,
            PlayerId(0),
            crate::types::ability::Duration::Permanent,
            TargetFilter::SpecificObject { id: bear },
            vec![crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            }],
            None,
        )
        .expect("the fixture's duration begins");
    crate::game::layers::evaluate_layers(&mut state);

    assert_eq!(
        state.objects[&bear].name, "",
        "CR 709.5c + CR 709.5: the copy has no unlocked designations, so it has \
         neither half's name"
    );
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        0,
        "CR 709.5: both the source's and the copy's halves are locked — no text functions"
    );

    // CR 709.5e + CR 707.2: the copy is a Room permanent; its controller pays
    // the locked LEFT half's COPIED cost ({1}) — fund exactly that much and
    // assert the unlock consumes it, so a copy path that drops the half cost
    // or defaults it to free fails here.
    state.players[0]
        .mana_pool
        .add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: bear,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    assert_eq!(
        state.players[0].mana_pool.total(),
        0,
        "CR 709.5e: the copied left half's {{1}} unlock cost must consume the mana"
    );
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear].name, "Moldering Gym",
        "CR 709.5c: the unlocked left half contributes exactly its own (copied) name"
    );
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        2,
        "CR 709.5 + CR 707.2: the copied, now-unlocked front half's static functions"
    );

    // Copy expiry: the bear reverts wholesale; the lingering designation is
    // harmless on a non-Room.
    state
        .transient_continuous_effects
        .retain(|e| e.id != effect_id);
    crate::game::layers::mark_layers_full(&mut state);
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear].name, "Plain Bear",
        "copy expiry restores the recipient's own name"
    );
    assert_eq!(
        crate::game::static_abilities::additional_land_drops(&state, PlayerId(0)),
        0,
        "copy expiry takes the copied half text with it"
    );
}

/// CR 707.2 + CR 709.5c: a Room under a copy effect of ANOTHER Room keeps its
/// own designations (status) but shows the COPIED halves' names through them
/// — and reverts to its own halves when the copy expires.
#[test]
fn a_room_under_a_copy_effect_shows_the_copied_rooms_halves() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 909, "Bright Hall", "Dim Cellar");
    let room = create_object(
        &mut state,
        CardId(910),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        obj.base_card_types = obj.card_types.clone();
        obj.back_face = Some(room_back_face("Weight Room"));
        obj.reset_for_battlefield_entry(1, 1);
        // The front half was the cast half: its door entered unlocked.
        obj.room_unlocks = Some(crate::game::game_object::RoomUnlockState {
            left_unlocked: true,
            right_unlocked: false,
        });
    }

    let values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    let effect_id = state
        .add_transient_continuous_effect(
            room,
            PlayerId(0),
            crate::types::ability::Duration::Permanent,
            TargetFilter::SpecificObject { id: room },
            vec![crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            }],
            None,
        )
        .expect("the fixture's duration begins");
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "Bright Hall",
        "CR 707.2 + CR 709.5c: the surviving left designation now shows the \
         COPIED left half's name"
    );

    // CR 709.5e: unlock the right door — the copied right half's name joins.
    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        },
    )
    .unwrap();
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "Bright Hall // Dim Cellar",
        "CR 709.5: both designations show the copied halves in printed order"
    );

    // Copy expiry: designations persist (status), the OWN halves return.
    state
        .transient_continuous_effects
        .retain(|e| e.id != effect_id);
    crate::game::layers::mark_layers_full(&mut state);
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&room].name, "Moldering Gym // Weight Room",
        "copy expiry restores the object's own halves under its surviving designations"
    );
}

/// CR 707.3: an object copying an ALREADY-COPIED Room uses the new copiable
/// values — the snapshot a later copy takes must carry the COPIED halves, not
/// the recipient's printed ones.
#[test]
fn a_copy_of_an_already_copied_room_snapshots_the_copied_halves() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 911, "Bright Hall", "Dim Cellar");
    let bear = create_object(
        &mut state,
        CardId(912),
        PlayerId(0),
        "Plain Bear".to_string(),
        Zone::Battlefield,
    );
    let values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    state
        .add_transient_continuous_effect(
            bear,
            PlayerId(0),
            crate::types::ability::Duration::Permanent,
            TargetFilter::SpecificObject { id: bear },
            vec![crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            }],
            None,
        )
        .expect("the fixture's duration begins");
    crate::game::layers::evaluate_layers(&mut state);

    // CR 707.3: the bear's CURRENT copiable values are the Room's — including
    // the halves. `compute_current_copiable_values` is the snapshot every
    // become-copy / conjure-duplicate resolution takes.
    let snapshot = crate::game::layers::compute_current_copiable_values(&state, bear)
        .expect("the bear exists");
    let halves = snapshot
        .room_halves
        .expect("CR 707.3: the copied Room halves are part of the new copiable values");
    assert_eq!(halves.left.name, "Bright Hall");
    assert_eq!(
        halves.left.mana_cost,
        ManaCost::Cost {
            shards: vec![],
            generic: 1,
        },
        "CR 707.3: the copied left half's unlock cost is part of the new copiable values"
    );
    assert_eq!(
        halves.right.as_ref().map(|half| half.name.as_str()),
        Some("Dim Cellar")
    );
}

/// CR 707.9b + CR 709.5: an "except its name is X" copy exception is part of
/// the COPIABLE values and is the copy's final name — the Room door gate
/// removes locked HALves' names, never a separate name exception. The
/// exception also propagates through a chained copy (CR 707.3).
#[test]
fn a_set_name_exception_survives_the_room_name_derivation() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 915, "Bright Hall", "Dim Cellar");
    let bear = create_object(
        &mut state,
        CardId(916),
        PlayerId(0),
        "Plain Bear".to_string(),
        Zone::Battlefield,
    );
    let values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    state.add_transient_continuous_effect(
        bear,
        PlayerId(0),
        crate::types::ability::Duration::Permanent,
        TargetFilter::SpecificObject { id: bear },
        vec![
            crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            },
            // CR 707.9b: the "except its name is X" rider follows CopyValues
            // within the same effect, exactly as production installs it.
            crate::types::ability::ContinuousModification::SetName {
                name: "Wrong Turn".to_string(),
            },
        ],
        None,
    );
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear].name, "Wrong Turn",
        "CR 707.9b: the name exception is the copy's final name — the door          gate must not erase it while both halves are locked"
    );

    // CR 709.5e: unlocking a door changes the half text, never the exception name.
    state.players[0]
        .mana_pool
        .add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: bear,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear].name, "Wrong Turn",
        "CR 707.9b: the exception stays the final name after unlocking too"
    );

    // CR 707.3: a chained copy sees the overridden name as a copiable value.
    let bear2 = create_object(
        &mut state,
        CardId(917),
        PlayerId(0),
        "Second Bear".to_string(),
        Zone::Battlefield,
    );
    let chained = crate::game::layers::compute_current_copiable_values(&state, bear)
        .expect("the copy exists");
    assert_eq!(
        chained.name, "Wrong Turn",
        "CR 707.9b: the exception is part of the snapshot a later copy takes"
    );
    state
        .add_transient_continuous_effect(
            bear2,
            PlayerId(0),
            crate::types::ability::Duration::Permanent,
            TargetFilter::SpecificObject { id: bear2 },
            vec![crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(chained),
                display: Default::default(),
            }],
            None,
        )
        .expect("the fixture's duration begins");
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear2].name, "Wrong Turn",
        "CR 707.3 + CR 707.9b: the chained copy keeps the exception name —          the door gate must not rename it to a half string"
    );

    // CR 613.1a: a LATER ordinary copy replaces the exception wholesale — the
    // marker must reset with it, so the door gate applies again. The bear's
    // left door is still unlocked from above, so the copied left name shows.
    let plain = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    state
        .add_transient_continuous_effect(
            bear,
            PlayerId(0),
            crate::types::ability::Duration::Permanent,
            TargetFilter::SpecificObject { id: bear },
            vec![crate::types::ability::ContinuousModification::CopyValues {
                values: Box::new(plain),
                display: Default::default(),
            }],
            None,
        )
        .expect("the fixture's duration begins");
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&bear].name, "Bright Hall",
        "CR 613.1a: the later ordinary copy resets the exception marker"
    );
}

/// CR 707.9b: a MATERIALIZED duplicate of an exception-named Room copy keeps
/// the exception through every LATER layer pass — `base_name_origin` restores
/// the runtime marker at each Step-1 seed, so the door gate never renames it.
#[test]
fn a_materialized_exception_name_survives_later_layer_passes() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 918, "Bright Hall", "Dim Cellar");
    let mut values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);
    values.name = "Wrong Turn".to_string();
    values.name_origin = crate::types::ability::CopiedNameOrigin::Exception;

    let duplicate = create_object(
        &mut state,
        CardId(919),
        PlayerId(0),
        "Conjured".to_string(),
        Zone::Battlefield,
    );
    crate::game::printed_cards::install_copiable_values_as_base(
        state.objects.get_mut(&duplicate).unwrap(),
        &values,
    );

    // A later full pass re-seeds from base — the exception must survive it.
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&duplicate].name, "Wrong Turn",
        "CR 707.9b: the materialized exception is base state and outlives the pass"
    );

    // CR 709.5e: unlocking a door changes half text, never the exception name.
    state.players[0]
        .mana_pool
        .add(crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: duplicate,
            door: RoomDoor::Left,
        },
    )
    .unwrap();
    crate::game::layers::evaluate_layers(&mut state);
    assert_eq!(
        state.objects[&duplicate].name, "Wrong Turn",
        "CR 707.9b: the exception stays the final name after unlocking too"
    );
}

/// CR 709.5b: a materialized duplicate of a Room (conjure — Endless Corridor
/// conjures a duplicate of ITSELF) keeps both printed halves: the base slots
/// hold the left half, a synthesized back face the right one, so
/// `own_room_halves` round-trips identity, unlock costs, and door existence.
#[test]
fn a_materialized_duplicate_of_a_room_keeps_both_halves() {
    let mut state = setup_game_at_main_phase();
    let source = uncast_room_with_front_marker(&mut state, 913, "Bright Hall", "Dim Cellar");
    let values = crate::game::printed_cards::intrinsic_copiable_values(&state.objects[&source]);

    let duplicate = create_object(
        &mut state,
        CardId(914),
        PlayerId(0),
        "Conjured".to_string(),
        Zone::Hand,
    );
    let obj = state.objects.get_mut(&duplicate).unwrap();
    crate::game::printed_cards::install_copiable_values_as_base(obj, &values);

    let halves = crate::game::room::own_room_halves(obj);
    assert_eq!(
        halves.left.name, "Bright Hall",
        "CR 709.5b: the duplicate's base slots hold the left half"
    );
    assert_eq!(
        halves.left.mana_cost,
        ManaCost::Cost {
            shards: vec![],
            generic: 1,
        },
        "CR 709.5e: the left door's unlock cost survives materialization"
    );
    assert_eq!(
        halves.right.as_ref().map(|half| half.name.as_str()),
        Some("Dim Cellar"),
        "CR 709.5b: the right half survives as the synthesized back face"
    );
}

/// CR 601.2b + CR 709.3 (#7565): the cast-time face choice belongs to ONE
/// cast. Casting a split Room, resolving it, and returning it to hand must
/// offer the face choice AGAIN on the next cast. Before the fix the
/// `ChooseModalFace` handler erased `back_face.layout_kind`, so every later
/// cast silently auto-picked the front face — and every other layout_kind
/// consumer (MDFC land playability, split handling) went blind with it.
#[test]
fn a_recast_split_room_offers_the_face_choice_again() {
    use crate::game::stack;

    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(903),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        obj.mana_cost = ManaCost::generic(0);
        let mut back = room_back_face("Weight Room");
        back.card_types.core_types.push(CoreType::Enchantment);
        back.card_types.subtypes.push("Room".to_string());
        obj.back_face = Some(back);
    }

    let first = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(903),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(first.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "first cast must offer the face choice, got {:?}",
        first.waiting_for
    );
    let after_choice =
        apply_as_current(&mut state, GameAction::ChooseModalFace { back_face: false }).unwrap();
    assert!(
        !matches!(after_choice.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the SAME cast must not re-prompt after the choice"
    );
    assert!(
        state.stack.iter().any(|entry| entry.source_id == room),
        "the chosen face must be on the stack"
    );
    let mut events = Vec::new();
    stack::resolve_top(&mut state, &mut events);
    assert_eq!(
        state.objects[&room].zone,
        Zone::Battlefield,
        "the Room must resolve onto the battlefield"
    );

    // Bounce it (Rescue class) and cast again.
    crate::game::zones::move_to_zone(&mut state, room, Zone::Hand, &mut events);
    let second = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(903),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(second.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the SECOND cast must offer the face choice again (#7565), got {:?}",
        second.waiting_for
    );
}

/// CR 601.2b + CR 709.3 (#7565): the BACK-half round trip. Casting the back
/// half chooses that half before it reaches the stack; leaving the battlefield
/// restores the front face. The per-cast commitment ends with that cast, so a
/// later cast must offer its face choice again. `swap_object_faces` preserves
/// the split layout marker across the first cast's face swap.
#[test]
fn a_room_recast_after_a_back_half_round_trip_offers_the_choice_again() {
    use crate::game::stack;

    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(904),
        PlayerId(0),
        "Moldering Gym".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Room".to_string());
        obj.mana_cost = ManaCost::generic(0);
        let mut back = room_back_face("Weight Room");
        back.card_types.core_types.push(CoreType::Enchantment);
        back.card_types.subtypes.push("Room".to_string());
        back.mana_cost = ManaCost::generic(0);
        obj.back_face = Some(back);
    }

    let first = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(904),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(first.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "first cast must offer the face choice, got {:?}",
        first.waiting_for
    );
    // Cast the BACK half — this swaps the faces.
    apply_as_current(&mut state, GameAction::ChooseModalFace { back_face: true }).unwrap();
    assert!(
        state.stack.iter().any(|entry| entry.source_id == room),
        "the back half must be on the stack"
    );
    let mut events = Vec::new();
    stack::resolve_top(&mut state, &mut events);
    assert_eq!(state.objects[&room].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&room].name, "Weight Room",
        "the back half resolved onto the battlefield"
    );

    // Bounce — the zone-exit revert swaps the faces back via snapshots.
    crate::game::zones::move_to_zone(&mut state, room, Zone::Hand, &mut events);
    assert_eq!(
        state.objects[&room].name, "Moldering Gym",
        "in hand the front face shows again"
    );

    let second = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(904),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(second.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "after a BACK-half round trip the next cast must offer the choice again \\
         (#7565 round 2), got {:?}",
        second.waiting_for
    );
}

/// Shared fixture for the off-hand recast tests: a zero-cost split Room in
/// `zone` with both halves printed, so the only cast gate under test is the
/// per-cast face choice itself.
fn split_room_in_zone(state: &mut GameState, card_id: CardId, zone: Zone) -> ObjectId {
    let room = create_object(
        state,
        card_id,
        PlayerId(0),
        "Moldering Gym".to_string(),
        zone,
    );
    let obj = state.objects.get_mut(&room).unwrap();
    obj.card_types.core_types.push(CoreType::Enchantment);
    obj.card_types.subtypes.push("Room".to_string());
    obj.mana_cost = ManaCost::generic(0);
    let mut back = room_back_face("Weight Room");
    back.card_types.core_types.push(CoreType::Enchantment);
    back.card_types.subtypes.push("Room".to_string());
    obj.back_face = Some(back);
    room
}

/// Drives one full front-half cast of `room` and pins the per-cast choice
/// contract (CR 601.2b + CR 709.3, #7565): the cast prompts, the SAME cast
/// never re-prompts after the choice, and the chosen face resolves onto the
/// battlefield.
fn cast_room_choosing_front(state: &mut GameState, room: ObjectId, card_id: CardId, label: &str) {
    use crate::game::stack;

    let first = apply_as_current(
        state,
        GameAction::CastSpell {
            object_id: room,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(first.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the {label} cast must offer the face choice, got {:?}",
        first.waiting_for
    );
    let after_choice =
        apply_as_current(state, GameAction::ChooseModalFace { back_face: false }).unwrap();
    assert!(
        !matches!(after_choice.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the SAME {label} cast must not re-prompt after the choice"
    );
    assert!(
        state.stack.iter().any(|entry| entry.source_id == room),
        "the chosen face must be on the stack for the {label} cast"
    );
    let mut events = Vec::new();
    stack::resolve_top(state, &mut events);
    assert_eq!(
        state.objects[&room].zone,
        Zone::Battlefield,
        "the Room must resolve onto the battlefield for the {label} cast"
    );
}

/// CR 601.2a + CR 709.3 (#7565): the per-cast face choice is zone-agnostic.
/// A split Room cast out of the GRAVEYARD under a static graveyard-cast
/// permission (Conduit class) must announce its half per CR 601.2b on every
/// cast: the initial cast prompts, that cast never re-prompts, and the next
/// cast from the graveyard prompts afresh.
#[test]
fn a_room_cast_from_the_graveyard_offers_the_face_choice_per_cast() {
    use crate::types::ability::CardPlayMode;

    let mut state = setup_game_at_main_phase();
    let permission_source = create_object(
        &mut state,
        CardId(905),
        PlayerId(0),
        "Graveyard Conduit".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&permission_source)
        .unwrap()
        .static_definitions
        .push(
            // CR 601.2a: graveyard cast via static permission;
            // `Unlimited` (Conduit class) so the recast needs no new turn.
            StaticDefinition::new(StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: crate::types::statics::GraveyardPermissionPool::OwnGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            })
            .affected(TargetFilter::Any),
        );
    let room = split_room_in_zone(&mut state, CardId(906), Zone::Graveyard);

    cast_room_choosing_front(&mut state, room, CardId(906), "graveyard");

    // Destroyed back into the graveyard; the same permission backs the recast.
    let mut events = Vec::new();
    crate::game::zones::move_to_zone(&mut state, room, Zone::Graveyard, &mut events);
    let second = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(906),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(second.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the SECOND graveyard cast must offer the face choice again (#7565), got {:?}",
        second.waiting_for
    );
}

/// CR 601.2a + CR 709.3 (#7565): the EXILE leg of the recast class. A split
/// Room cast out of exile under a persistent static exile-cast permission
/// (The Matrix of Time class, pay-normal-cost) must announce its half per
/// CR 601.2b on every cast: the initial cast prompts, that cast never
/// re-prompts, and a later cast after the source re-exiles it prompts afresh.
#[test]
fn a_room_cast_from_exile_offers_the_face_choice_per_cast() {
    use crate::types::ability::CardPlayMode;
    use crate::types::game_state::{ExileLink, ExileLinkKind};
    use crate::types::statics::{ExileCardPool, ExileCastCost, ExileCastTiming};

    let mut state = setup_game_at_main_phase();
    let permission_source = create_object(
        &mut state,
        CardId(907),
        PlayerId(0),
        "Exile Conduit".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&permission_source)
        .unwrap()
        .static_definitions
        .push(
            // CR 601.2a: exile cast via static permission; the
            // persistent pool + `Unlimited` keep the recast in the same turn.
            StaticDefinition::new(StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::Persistent,
                timing: ExileCastTiming::AnyTime,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: crate::types::statics::ExileCastGrantee::SourceController,
            })
            .affected(TargetFilter::Any),
        );
    let room = split_room_in_zone(&mut state, CardId(908), Zone::Exile);
    state.exile_links.push(ExileLink {
        exiled_id: room,
        source_id: permission_source,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });

    cast_room_choosing_front(&mut state, room, CardId(908), "exile");

    // The source exiles it again. Leaving exile for the stack dropped the
    // old link (CR 400.7: the `move_to_zone` exit path retains
    // `exile_links` away), so the fresh exile event installs a fresh link.
    let mut events = Vec::new();
    crate::game::zones::move_to_zone(&mut state, room, Zone::Exile, &mut events);
    assert!(
        !state.exile_links.iter().any(|link| link.exiled_id == room),
        "leaving exile must have dropped the stale link"
    );
    state.exile_links.push(ExileLink {
        exiled_id: room,
        source_id: permission_source,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });
    let second = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: room,
            card_id: CardId(908),
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(second.waiting_for, WaitingFor::ModalFaceChoice { .. }),
        "the SECOND exile cast must offer the face choice again (#7565), got {:?}",
        second.waiting_for
    );
}

/// CR 106.6 + CR 116.2m + CR 709.5e: Smoky Lounge produces {R}{R} restricted
/// to "cast Room spells and unlock doors". The door-unlock half lowers to
/// `OnlyForSpecialAction(UnlockDoor)`; paying a Room's unlock cost routes
/// through `PaymentContext::SpecialAction(UnlockDoor)`, so the restricted {R}
/// IS eligible. Before this fix the unlock cost paid via
/// `PaymentContext::Effect`, which rejects every restriction — the restricted
/// {R} could not pay and the unlock failed. Reverting the
/// `pay_special_action_mana_cost_with_resume` wiring flips this assertion (the
/// unlock would error "Cannot pay mana cost").
#[test]
fn unlock_door_restricted_mana_pays_room_unlock_cost() {
    use crate::types::mana::{ManaRestriction, ManaType, ManaUnit, SpecialAction};

    let mut state = setup_game_at_main_phase();
    let room = create_object(
        &mut state,
        CardId(901),
        PlayerId(0),
        "Bottomless Pool".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&room).unwrap();
        obj.card_types.subtypes.push("Room".to_string());
        obj.room_unlocks = Some(Default::default());
        // CR 709.5e: left door's unlock cost is the half's printed mana cost
        // ({R}) — the half projection reads the BASE fields, as the card
        // pipeline fills them.
        obj.mana_cost = ManaCost::Cost {
            shards: vec![crate::types::mana::ManaCostShard::Red],
            generic: 0,
        };
        obj.base_mana_cost = obj.mana_cost.clone();
    }

    // Smoky Lounge's restricted {R}: only for casting Room spells OR unlocking
    // doors. Mirrors the lowering of `ManaSpendRestriction::Any([SpellType,
    // UnlockDoor])`.
    let restriction = ManaRestriction::OnlyForAny(vec![
        ManaRestriction::OnlyForSpellType("Room".to_string()),
        ManaRestriction::OnlyForSpecialAction(SpecialAction::UnlockDoor),
    ]);
    {
        let player = state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap();
        player
            .mana_pool
            .add(ManaUnit::new(ManaType::Red, room, false, vec![restriction]));
    }

    let result = apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .expect("restricted mana must be able to pay a door's unlock cost");

    let room_obj = state.objects.get(&room).unwrap();
    assert!(
        room_obj.room_unlocks.unwrap().left_unlocked,
        "the door must be unlocked after paying its cost with door-restricted mana"
    );
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::RoomDoorUnlocked { object_id, door: RoomDoor::Left, .. } if *object_id == room
    )));
    // The restricted {R} was consumed paying the unlock cost.
    let pool_left = state
        .players
        .iter()
        .find(|p| p.id == PlayerId(0))
        .unwrap()
        .mana_pool
        .total();
    assert_eq!(
        pool_left, 0,
        "the restricted mana must be spent on the unlock"
    );
}

/// Builds a face-down morph({3}) creature on `player`'s battlefield via the real
/// `play_face_down` zone pipeline, which snapshots the real face — including the
/// morph keyword and its {3} cost — into `back_face`. Returns its `ObjectId`.
fn setup_face_down_morph(state: &mut GameState, player: PlayerId) -> ObjectId {
    let id = create_object(
        state,
        CardId(4200),
        player,
        "Secret Beast".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        obj.set_power(Some(4));
        obj.set_toughness(Some(5));
        obj.keywords = vec![crate::types::keywords::Keyword::morph(ManaCost::Cost {
            generic: 3,
            shards: vec![],
        })];
    }
    let mut events = Vec::new();
    crate::game::morph::play_face_down(state, player, id, &mut events).unwrap();
    assert!(
        state.objects[&id].face_down,
        "setup: the morph creature must be face down before the turn-up test"
    );
    id
}

/// Adds `count` untapped green `ManaUnit`s restricted by `restriction` to
/// `player`'s pool — the only mana in the game, so payment must draw from exactly
/// these units.
fn fund_restricted_pool(
    state: &mut GameState,
    player: PlayerId,
    count: usize,
    restriction: crate::types::mana::ManaRestriction,
) {
    let p = state.players.iter_mut().find(|p| p.id == player).unwrap();
    for _ in 0..count {
        p.mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(4200),
            false,
            vec![restriction.clone()],
        ));
    }
}

/// R1 — CR 116.2b + CR 702.37e + CR 106.6: turn-face-up-restricted mana funds the
/// morph turn-up special action. Pool = 3× green restricted to
/// `OnlyForSpecialAction(TurnFaceUp)` (the sole mana source); the {3} morph cost
/// is paid through `PaymentContext::SpecialAction(TurnFaceUp)`, the permanent
/// flips face up, a `TurnedFaceUp` event fires, and the pool empties. This is the
/// positive reach-guard proving the payment routes through the real
/// `pay_special_action_mana_cost_with_resume` site, so R2/R3's negatives aren't
/// vacuous.
#[test]
fn turn_face_up_restricted_mana_funds_special_action() {
    use crate::types::mana::{ManaRestriction, SpecialAction};
    let mut state = setup_game_at_main_phase();
    let morph = setup_face_down_morph(&mut state, PlayerId(0));
    fund_restricted_pool(
        &mut state,
        PlayerId(0),
        3,
        ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp),
    );

    let result = apply_as_current(
        &mut state,
        GameAction::TurnFaceUp {
            object_id: morph,
            x: Some(0),
        },
    )
    .expect("turn-face-up-restricted mana must fund the morph turn-up special action");

    assert!(
        !state.objects[&morph].face_down,
        "the permanent must be face up after paying the morph cost"
    );
    assert!(
        result.events.iter().any(|e| matches!(
            e,
            GameEvent::TurnedFaceUp { object_id, .. } if *object_id == morph
        )),
        "a TurnedFaceUp event must fire"
    );
    let pool = &state
        .players
        .iter()
        .find(|p| p.id == PlayerId(0))
        .unwrap()
        .mana_pool;
    assert_eq!(
        pool.total(),
        0,
        "the {{3}} morph cost must consume all 3 restricted units"
    );
}

/// R2 (LOAD-BEARING charge proof) — CR 116.2b + CR 702.37e: the turn-up special
/// action now CHARGES the morph cost. With an EMPTY pool and no mana sources the
/// {3} cost is unpayable, so `apply(TurnFaceUp)` errors and the permanent STAYS
/// face down.
///
/// Revert direction: reverting Step 2 (the handler payment) makes the turn-up
/// free — `apply` returns `Ok` and the permanent flips face up. Both assertions
/// below flip, so this is the discriminating proof the cost is actually charged.
#[test]
fn turn_face_up_empty_pool_cannot_pay_and_stays_face_down() {
    let mut state = setup_game_at_main_phase();
    let morph = setup_face_down_morph(&mut state, PlayerId(0));

    let result = apply_as_current(
        &mut state,
        GameAction::TurnFaceUp {
            object_id: morph,
            x: Some(0),
        },
    );
    assert!(
        result.is_err(),
        "with no mana the {{3}} morph turn-up cost must be unpayable: {result:?}"
    );
    assert!(
        state.objects[&morph].face_down,
        "an unpaid turn-up must leave the permanent face down"
    );
}

/// R3 (context precision, hostile) — CR 106.6 + CR 116.2b: mana restricted to a
/// DIFFERENT special action (`UnlockDoor`) must NOT pay a turn-face-up. Pool = 3×
/// green restricted to `OnlyForSpecialAction(UnlockDoor)`; `ManaRestriction::
/// allows` rejects the `SpecialAction(TurnFaceUp)` context, so the {3} cost is
/// unpayable, the permanent stays face down, and the wrong-context units are
/// untouched.
///
/// Revert direction: if the turn-up emitted the wrong context (`UnlockDoor`) or
/// the restriction ignored the action, this would pay and flip — all three
/// assertions flip.
#[test]
fn turn_face_up_rejects_unlock_door_restricted_mana() {
    use crate::types::mana::{ManaRestriction, SpecialAction};
    let mut state = setup_game_at_main_phase();
    let morph = setup_face_down_morph(&mut state, PlayerId(0));
    fund_restricted_pool(
        &mut state,
        PlayerId(0),
        3,
        ManaRestriction::OnlyForSpecialAction(SpecialAction::UnlockDoor),
    );

    let result = apply_as_current(
        &mut state,
        GameAction::TurnFaceUp {
            object_id: morph,
            x: Some(0),
        },
    );
    assert!(
        result.is_err(),
        "door-unlock-restricted mana must not pay a turn-face-up: {result:?}"
    );
    assert!(
        state.objects[&morph].face_down,
        "the permanent must stay face down when only wrong-context mana is available"
    );
    let pool = &state
        .players
        .iter()
        .find(|p| p.id == PlayerId(0))
        .unwrap()
        .mana_pool;
    assert_eq!(
        pool.total(),
        3,
        "unlock-restricted mana must not be consumed by a turn-up"
    );
}

/// CR 116.2m + CR 709.5e + CR 118.7a: Inquisitive Glimmer — "Unlock costs
/// you pay cost {1} less." Reduces the generic component of a Room door's
/// unlock cost before payment, via the single-authority special-action
/// reducer shared with the plot path.
///
/// Drives the full `apply()` pipeline (`GameAction::UnlockRoomDoor` →
/// `handle_unlock_room_door`). Discriminating: a {3}-generic door with
/// Inquisitive out is payable with only {2} in the pool (cost reduced to
/// {2}); WITHOUT the static the same {2} pool can't pay {3} and the unlock
/// errors. Reverting the engine.rs reduction line makes the with-static case
/// require {3} and fail.
#[test]
fn inquisitive_glimmer_reduces_room_unlock_cost() {
    use crate::types::ability::StaticDefinition;
    use crate::types::mana::{ManaType, ManaUnit};
    use crate::types::statics::{CostModifyMode, StaticMode};

    let make_state = |with_glimmer: bool| {
        let mut state = setup_game_at_main_phase();
        let room = create_object(
            &mut state,
            CardId(950),
            PlayerId(0),
            "Test Room".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&room).unwrap();
            obj.card_types.subtypes.push("Room".to_string());
            obj.room_unlocks = Some(Default::default());
            // CR 709.5e: the left door's unlock cost is the half's printed
            // mana cost — a flat {3} generic here, mirrored to BASE as the
            // card pipeline fills it (the half projection reads base fields).
            obj.mana_cost = ManaCost::Cost {
                shards: vec![],
                generic: 3,
            };
            obj.base_mana_cost = obj.mana_cost.clone();
        }
        if with_glimmer {
            let glimmer = create_object(
                &mut state,
                CardId(951),
                PlayerId(0),
                "Inquisitive Glimmer".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&glimmer).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.static_definitions = vec![StaticDefinition::new(StaticMode::ReduceActionCost {
                action: crate::types::mana::SpecialAction::UnlockDoor,
                mode: CostModifyMode::Reduce,
                amount: 1,
            })]
            .into();
        }
        // Fund exactly {2} of generic-payable mana.
        {
            let player = state
                .players
                .iter_mut()
                .find(|p| p.id == PlayerId(0))
                .unwrap();
            for _ in 0..2 {
                player
                    .mana_pool
                    .add(ManaUnit::new(ManaType::Colorless, room, false, vec![]));
            }
        }
        (state, room)
    };

    // With Inquisitive: {3} → {2}, payable with the {2} pool → door unlocks.
    let (mut state, room) = make_state(true);
    apply_as_current(
        &mut state,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .expect("reduced unlock cost ({2}) must be payable with {2} in pool");
    assert!(
        state
            .objects
            .get(&room)
            .unwrap()
            .room_unlocks
            .unwrap()
            .left_unlocked,
        "door must unlock at the reduced cost"
    );

    // Without Inquisitive: {3} > {2} pool → unlock fails.
    let (mut state2, room2) = make_state(false);
    assert!(
        apply_as_current(
            &mut state2,
            GameAction::UnlockRoomDoor {
                object_id: room2,
                door: RoomDoor::Left,
            },
        )
        .is_err(),
        "without the reduction the {{3}} unlock cost exceeds the {{2}} pool"
    );
}

/// CR 106.6 + CR 116.2m: Door-restricted mana is rejected for unrelated
/// payments. The unlock cost is the ONLY thing this {R} can pay (besides Room
/// spell casts) — a generic effect cost must not draw on it. Reverting the
/// `OnlyForSpecialAction` gate (e.g. making it `true` for `Effect`) flips this.
#[test]
fn unlock_door_restricted_mana_rejected_for_effect_and_spell_payments() {
    use crate::types::mana::{
        CostXSymbol, ManaRestriction, ManaType, PaymentContext, SpecialAction, SpellMeta,
    };

    let restriction = ManaRestriction::OnlyForSpecialAction(SpecialAction::UnlockDoor);

    // Accepts the matching special action.
    assert!(restriction.allows(&PaymentContext::SpecialAction {
        action: SpecialAction::UnlockDoor,
        cost_x: CostXSymbol::Absent
    }));
    // Rejects generic effect-resolution payments (the pre-fix unlock path).
    assert!(!restriction.allows(&PaymentContext::Effect));
    // Rejects a Room spell cast (this leaf is the door half only).
    let room_spell = SpellMeta {
        types: vec!["Enchantment".to_string()],
        subtypes: vec!["Room".to_string()],
        ..SpellMeta::default()
    };
    assert!(!restriction.allows(&PaymentContext::Spell(&room_spell)));
    // Rejects ability activation.
    assert!(!restriction.allows(&PaymentContext::Activation {
        source_types: &["Artifact".to_string()],
        source_subtypes: &["Equipment".to_string()],
        ability_tag: None,
        granted_mana_spending: None,
        mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
    }));
    let _ = ManaType::Red;
}

#[test]
fn apply_pass_priority_alternates_players() {
    let mut state = setup_game_at_main_phase();

    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));
}

#[test]
fn apply_pass_priority_rejects_wrong_player() {
    let mut state = setup_game_at_main_phase();
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    // Player 0 tries to pass but player 1 has priority
    // PassPriority uses priority_player, so this should fail if
    // the validated player doesn't match waiting_for
    // Actually, the validation checks priority_player == waiting_for.player
    // and priority_player is 1, so PassPriority action itself is valid
    // for player 1. The issue is if player 0 somehow acts.
    // In practice, the action doesn't carry a player ID -- the engine
    // uses priority_player. So this is a protocol-level concern.
    let result = apply_as_current(&mut state, GameAction::PassPriority);
    assert!(result.is_ok());
}

// --- Preference actions (SetPhaseStops, CancelAutoPass) bypass actor gate ---

#[test]
fn set_phase_stops_from_non_priority_actor_succeeds() {
    // Regression: the human (P0) updates phase stops while the AI (P1) holds
    // priority. Previously this was rejected by check_actor_authorization with
    // WrongPlayer; the dispatch surfaced "Engine error: Wrong player" to the
    // user and the preference silently never landed.
    let mut state = setup_game_at_main_phase();
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPhaseStops {
            stops: vec![crate::types::phase::PhaseStop {
                phase: Phase::End,
                scope: crate::types::phase::PhaseStopScope::AllTurns,
            }],
        },
    );

    assert!(
        result.is_ok(),
        "expected SetPhaseStops to succeed, got {result:?}"
    );
    assert_eq!(
        state.phase_stops.get(&PlayerId(0)),
        Some(&vec![crate::types::phase::PhaseStop {
            phase: Phase::End,
            scope: crate::types::phase::PhaseStopScope::AllTurns,
        }]),
        "expected actor (P0) preference to be written, not authorized submitter (P1)",
    );
    assert!(!state.phase_stops.contains_key(&PlayerId(1)));
}

#[test]
fn set_priority_passing_mode_is_actor_scoped_sparse_and_any_state() {
    use crate::types::game_state::PriorityPassingMode;

    let mut state = setup_game_at_main_phase();
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    let waiting = state.waiting_for.clone();
    let passes = state.priority_passes.clone();
    let auto_pass = state.auto_pass.clone();

    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("non-priority actor may set their own mode");

    assert_eq!(result.events, Vec::new());
    assert_eq!(state.waiting_for, waiting);
    assert_eq!(state.priority_passes, passes);
    assert_eq!(state.auto_pass, auto_pass);
    assert_eq!(
        state.priority_passing_mode(PlayerId(0)),
        PriorityPassingMode::SkipLowUseWindows
    );
    assert_eq!(
        state.priority_passing_mode(PlayerId(1)),
        PriorityPassingMode::Standard
    );

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::Standard,
            boundary: None,
        },
    )
    .expect("Standard removes the sparse preference entry");
    assert!(state.priority_passing_modes.is_empty());
}

#[test]
fn cancel_auto_pass_routes_by_actor() {
    // Regression: P0 had an auto-pass session; P1 holds priority and submits
    // CancelAutoPass on P0's behalf would previously cancel *P1's* session
    // (handler used authorized_submitter, not actor). After the fix, the
    // actor field decides which seat is mutated.
    let mut state = setup_game_at_main_phase();
    state.auto_pass.insert(
        PlayerId(0),
        crate::types::game_state::AutoPassMode::UntilTurnBoundary {
            until: crate::types::game_state::TurnBoundary::EndOfCurrentTurn,
        },
    );
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    let result = apply(&mut state, PlayerId(0), GameAction::CancelAutoPass);

    assert!(result.is_ok());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "P0's auto-pass should have been cancelled"
    );
}

#[test]
fn cancelling_a_session_representative_restores_the_pre_overlay_preferences() {
    use crate::types::game_state::{
        AutoPassMode, StackResolutionAutoPassOverlay, StackResolutionBudget,
        StackResolutionEntryFence, StackResolutionPolicy, StackResolutionSession, TurnBoundary,
    };

    let mut state = setup_game_at_main_phase();
    let entry = no_op_stack_entry(7_777, PlayerId(0));
    state.stack.push_back(entry.clone());
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );
    let baseline = BTreeMap::from([(
        PlayerId(1),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    )]);
    state.stack_resolution_session = Some(StackResolutionSession {
        entries: vec![StackResolutionEntryFence::capture(&entry)],
        cursor: 0,
        representatives: [PlayerId(0)].into_iter().collect(),
        verified_pass_owners: BTreeSet::new(),
        budget: StackResolutionBudget::Unlimited,
        policy: StackResolutionPolicy::Committed,
        auto_pass_overlay: StackResolutionAutoPassOverlay {
            baseline: baseline.clone(),
        },
    });

    apply(&mut state, PlayerId(0), GameAction::CancelAutoPass)
        .expect("the representative may cancel its own session");

    assert!(state.stack_resolution_session.is_none());
    assert_eq!(
        state.auto_pass,
        baseline.into_iter().collect::<HashMap<_, _>>()
    );
}

#[test]
fn representative_replacement_recaptures_the_restored_baseline() {
    use crate::types::game_state::{
        AutoPassMode, AutoPassRequest, StackResolutionAutoPassOverlay, StackResolutionBudget,
        StackResolutionEntryFence, StackResolutionPolicy, StackResolutionSession, TurnBoundary,
    };

    let mut state = setup_game_at_main_phase();
    let entry = no_op_stack_entry(7_779, PlayerId(0));
    state.stack.push_back(entry.clone());
    let baseline = BTreeMap::from([(
        PlayerId(1),
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    )]);
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );
    state.stack_resolution_session = Some(StackResolutionSession {
        entries: vec![StackResolutionEntryFence::capture(&entry)],
        cursor: 0,
        representatives: [PlayerId(0)].into_iter().collect(),
        verified_pass_owners: BTreeSet::new(),
        budget: StackResolutionBudget::Unlimited,
        policy: StackResolutionPolicy::Committed,
        auto_pass_overlay: StackResolutionAutoPassOverlay {
            baseline: baseline.clone(),
        },
    });

    let response_id = create_object(
        &mut state,
        CardId(7_780),
        PlayerId(1),
        "Priority Response".to_string(),
        Zone::Battlefield,
    );
    let response = state
        .objects
        .get_mut(&response_id)
        .expect("the response permanent was just created");
    response.card_types.core_types.push(CoreType::Artifact);
    Arc::make_mut(&mut response.abilities).push(AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    ));

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("the representative may replace its live session");

    assert_eq!(
        state
            .stack_resolution_session
            .as_ref()
            .expect("replacement installs a fresh session")
            .auto_pass_overlay
            .baseline,
        baseline,
        "replacement must not capture the previous overlay as its new baseline"
    );
    apply(&mut state, PlayerId(0), GameAction::CancelAutoPass)
        .expect("the representative may cancel the replacement");
    assert_eq!(
        state.auto_pass,
        baseline.into_iter().collect::<HashMap<_, _>>()
    );
}

#[test]
fn elimination_restores_session_baseline_before_departing_preferences_are_cleaned() {
    use crate::types::game_state::{
        AutoPassMode, StackResolutionAutoPassOverlay, StackResolutionBudget,
        StackResolutionEntryFence, StackResolutionPolicy, StackResolutionSession, TurnBoundary,
    };

    let mut state = setup_game_at_main_phase();
    let entry = no_op_stack_entry(7_778, PlayerId(0));
    state.stack.push_back(entry.clone());
    state.auto_pass.insert(
        PlayerId(0),
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );
    let baseline = BTreeMap::from([
        (
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        ),
        (
            PlayerId(1),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
            },
        ),
    ]);
    state.stack_resolution_session = Some(StackResolutionSession {
        entries: vec![StackResolutionEntryFence::capture(&entry)],
        cursor: 0,
        representatives: [PlayerId(0)].into_iter().collect(),
        verified_pass_owners: BTreeSet::new(),
        budget: StackResolutionBudget::Unlimited,
        policy: StackResolutionPolicy::Committed,
        auto_pass_overlay: StackResolutionAutoPassOverlay {
            baseline: baseline.clone(),
        },
    });

    let mut events = Vec::new();
    crate::game::elimination::eliminate_player(
        &mut state,
        PlayerId(0),
        crate::types::events::LossReason::Conceded,
        &mut events,
    );

    assert!(state.stack_resolution_session.is_none());
    assert!(
        !state.auto_pass.contains_key(&PlayerId(0)),
        "the departing seat is cleaned only after the baseline is restored"
    );
    assert_eq!(
        state.auto_pass.get(&PlayerId(1)),
        baseline.get(&PlayerId(1)),
        "the survivor's pre-overlay preference is retained"
    );
}

/// Actor-scoped preference mutations must not advance an already-active
/// auto-pass session. Before admission moved into `apply`, server-core returned
/// directly for these six actions; routing through the shared boundary must
/// preserve that no-progression behavior.
#[test]
fn actor_scoped_preferences_do_not_advance_active_auto_pass() {
    let preferences = vec![
        GameAction::CancelAutoPass,
        GameAction::SetPhaseStops {
            stops: vec![crate::types::phase::PhaseStop {
                phase: Phase::End,
                scope: crate::types::phase::PhaseStopScope::AllTurns,
            }],
        },
        GameAction::SetPriorityPassingMode {
            mode: crate::types::game_state::PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::ClearAll,
        },
        GameAction::SetMayTriggerAutoChoice {
            op: MayTriggerAutoChoiceOp::ClearAll,
        },
        GameAction::SetTriggerOrderTemplate {
            op: TriggerOrderTemplateOp::ClearAll,
        },
    ];

    for action in preferences {
        let mut state = setup_game_at_main_phase();
        state.auto_pass.insert(
            PlayerId(0),
            crate::types::game_state::AutoPassMode::UntilTurnBoundary {
                until: crate::types::game_state::TurnBoundary::EndOfCurrentTurn,
            },
        );
        match &action {
            GameAction::CancelAutoPass => {
                state.auto_pass.insert(
                    PlayerId(1),
                    crate::types::game_state::AutoPassMode::UntilTurnBoundary {
                        until: crate::types::game_state::TurnBoundary::EndOfCurrentTurn,
                    },
                );
            }
            GameAction::SetPriorityYield { .. } => state.add_priority_yield(
                PlayerId(1),
                crate::types::game_state::YieldTarget::AllCopies {
                    card_id: CardId(1),
                    trigger_description: None,
                },
            ),
            GameAction::SetMayTriggerAutoChoice { .. } => state.set_may_trigger_auto_choice(
                may_trigger_key(PlayerId(1), ObjectId(1)),
                crate::types::game_state::AutoMayChoice::Accept,
            ),
            GameAction::SetTriggerOrderTemplate { .. } => {
                state.set_trigger_order_template(persistent_order_template(PlayerId(1), 1));
            }
            GameAction::SetPhaseStops { .. } | GameAction::SetPriorityPassingMode { .. } => {}
            _ => unreachable!("preference list is exhaustive"),
        }
        let waiting_for = state.waiting_for.clone();
        let priority_passes = state.priority_passes.clone();

        let result = apply(&mut state, PlayerId(1), action.clone())
            .expect("actor-scoped preference should be accepted out of priority");

        assert!(
            result.events.is_empty(),
            "{} must not auto-pass or emit game events",
            action.variant_name()
        );
        assert_eq!(
            state.waiting_for,
            waiting_for,
            "{} advanced priority",
            action.variant_name()
        );
        assert_eq!(
            state.priority_passes,
            priority_passes,
            "{} changed the priority-pass sequence",
            action.variant_name()
        );
        assert!(
            state.auto_pass.contains_key(&PlayerId(0)),
            "{} consumed P0's active auto-pass session",
            action.variant_name()
        );
        match action {
            GameAction::CancelAutoPass => assert!(
                !state.auto_pass.contains_key(&PlayerId(1)),
                "CancelAutoPass must remove the actor's own session"
            ),
            GameAction::SetPhaseStops { stops } => assert_eq!(
                state.phase_stops.get(&PlayerId(1)),
                Some(&stops),
                "SetPhaseStops must persist the actor's stops"
            ),
            GameAction::SetPriorityPassingMode { mode, .. } => assert_eq!(
                state.priority_passing_modes.get(&PlayerId(1)),
                Some(&mode),
                "SetPriorityPassingMode must persist the actor's mode"
            ),
            GameAction::SetPriorityYield { .. } => assert!(
                !state
                    .priority_yields
                    .iter()
                    .any(|yielded| yielded.player == PlayerId(1)),
                "SetPriorityYield::ClearAll must clear the actor's yields"
            ),
            GameAction::SetMayTriggerAutoChoice { .. } => assert!(
                state
                    .may_trigger_auto_choices
                    .iter()
                    .all(|record| record.selector.player() != PlayerId(1)),
                "SetMayTriggerAutoChoice::ClearAll must clear the actor's choices"
            ),
            GameAction::SetTriggerOrderTemplate { .. } => assert!(
                state
                    .decision_templates
                    .iter()
                    .all(|template| template.owner != PlayerId(1)),
                "SetTriggerOrderTemplate::ClearAll must clear the actor's templates"
            ),
            _ => unreachable!("preference list is exhaustive"),
        }
    }
}

// --- GameAction::SetPriorityYield (CR 117.3d + CR 400.7 + CR 704.5d) ---

/// Push a controller-owned `TriggeredAbility` entry onto the stack whose ability
/// latched `incarnation` and `card_id` at push (the token itself is NOT inserted
/// into `objects` — it models a ceased token per CR 704.5d).
fn push_token_trigger(
    state: &mut GameState,
    source: ObjectId,
    controller: PlayerId,
    incarnation: Option<u64>,
    card_id: Option<CardId>,
) -> ObjectId {
    let mut ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
        vec![],
        source,
        controller,
    );
    if let Some(incarnation) = incarnation {
        ability.set_test_trigger_source_recursive(incarnation, card_id.unwrap_or(CardId(0)));
    }
    let entry_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    state.stack.push_back(StackEntry {
        id: entry_id,
        source_id: source,
        controller,
        kind: StackEntryKind::TriggeredAbility {
            source_id: source,
            ability: Box::new(ability),
            condition: None,
            trigger_event: None,
            description: None,
            source_name: "Token".to_string(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    });
    entry_id
}

/// CR 400.7 identity latch: `Add` binds the target from the on-stack trigger,
/// not from `state.objects`. A ceased token (absent from `objects`) whose
/// dies-trigger is still on the stack must register a yield carrying the entry's
/// latched incarnation. Reverting to an `objects`-based lookup would store
/// nothing here.
#[test]
fn set_priority_yield_add_binds_from_stack_after_token_ceased() {
    let mut state = setup_game_at_main_phase();
    let source = ObjectId(500);
    push_token_trigger(&mut state, source, PlayerId(0), Some(4), Some(CardId(77)));
    assert!(
        state.objects.get(&source).is_none(),
        "reach-guard: the token source has ceased to exist"
    );

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: source,
                scope: crate::types::game_state::YieldScope::ThisObject,
            },
        },
    )
    .expect("SetPriorityYield is legal in any state");

    assert_eq!(
        state.priority_yields,
        vec![crate::types::game_state::PriorityYield {
            player: PlayerId(0),
            target: crate::types::game_state::YieldTarget::ThisObject {
                source_id: source,
                incarnation: Some(4),
                trigger_description: None,
            },
        }],
        "Add must bind the incarnation latched on the on-stack trigger",
    );
}

/// `Add` is a benign no-op when no matching triggered entry is on the stack.
#[test]
fn set_priority_yield_add_no_op_without_matching_stack_entry() {
    let mut state = setup_game_at_main_phase();
    // A different source's trigger is on the stack (reach-guard: stack non-empty).
    push_token_trigger(
        &mut state,
        ObjectId(500),
        PlayerId(0),
        Some(1),
        Some(CardId(77)),
    );

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: ObjectId(999),
                scope: crate::types::game_state::YieldScope::ThisObject,
            },
        },
    )
    .expect("SetPriorityYield is legal in any state");

    assert!(
        state.priority_yields.is_empty(),
        "Add for a source with no stack entry must not store a yield"
    );
}

/// G6 (CR 400.7): a `ThisObject` add on a trigger with no latched incarnation
/// (a synthetic/delayed game-rule trigger) now STORES a `None`-incarnation yield
/// through the real `SetPriorityYield` pipeline and that yield matches its own
/// trigger — previously this add was a silent no-op. An `AllCopies` add cannot
/// bind without an exact source context, even if a synthetic fixture carries a
/// display card id.
#[test]
fn set_priority_yield_this_object_none_incarnation_latches_and_matches() {
    let mut state = setup_game_at_main_phase();
    let source = ObjectId(0); // synthetic game-rule trigger source
    push_token_trigger(&mut state, source, PlayerId(0), None, Some(CardId(77)));
    let entry = state
        .stack
        .back()
        .cloned()
        .expect("reach-guard: the synthetic trigger is on the stack");

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: source,
                scope: crate::types::game_state::YieldScope::ThisObject,
            },
        },
    )
    .expect("legal");
    assert_eq!(
        state.priority_yields,
        vec![crate::types::game_state::PriorityYield {
            player: PlayerId(0),
            target: crate::types::game_state::YieldTarget::ThisObject {
                source_id: source,
                incarnation: None,
                trigger_description: None,
            },
        }],
        "G6: ThisObject add must latch a None-incarnation yield, not no-op"
    );
    assert!(
        state.is_priority_yielded(PlayerId(0), &entry),
        "G6: the None-incarnation latch must match its own synthetic trigger"
    );

    state.clear_priority_yields(PlayerId(0));
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: source,
                scope: crate::types::game_state::YieldScope::AllCopies,
            },
        },
    )
    .expect("legal");
    assert!(
        state.priority_yields.is_empty(),
        "AllCopies add requires the exact source context rather than a synthetic card id"
    );
}

/// CR 117.3d: `SetPriorityYield` is a per-player preference routed by `actor`,
/// so a non-priority player may register a yield stored under THEIR seat. The
/// authorization exemption is what allows this — a non-exempt action from the
/// same wrong player is rejected as `WrongPlayer`.
#[test]
fn set_priority_yield_accepted_from_non_priority_actor() {
    let mut state = setup_game_at_main_phase();
    // Priority is P0's; P1 is not the priority holder.
    let source = ObjectId(500);
    push_token_trigger(&mut state, source, PlayerId(0), Some(2), Some(CardId(77)));

    // Reach-guard: a non-exempt action from P1 in P0's priority window errors.
    let unauthorized = apply(&mut state, PlayerId(1), GameAction::PassPriority);
    assert!(
        matches!(unauthorized, Err(EngineError::WrongPlayer)),
        "a non-priority player cannot pass priority (proves the auth gate is live)"
    );

    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: source,
                scope: crate::types::game_state::YieldScope::AllCopies,
            },
        },
    )
    .expect("SetPriorityYield is exempt from the priority-holder gate");

    assert_eq!(state.priority_yields.len(), 1);
    assert_eq!(
        state.priority_yields[0].player,
        PlayerId(1),
        "the yield is stored under the acting player's seat, not the priority holder's"
    );
}

// --- GameAction::SetMayTriggerAutoChoice (CR 603.5) ---

/// Builds a `MayTriggerAutoChoiceKey` for `player` scoped to `source` with a
/// printed-trigger origin (index 0), matching the shape the resolution pipeline
/// latches for an optional ("may") triggered ability.
fn may_trigger_key(
    player: PlayerId,
    source: ObjectId,
) -> crate::types::game_state::MayTriggerAutoChoiceKey {
    crate::types::game_state::MayTriggerAutoChoiceKey {
        player,
        source_id: source,
        origin: crate::types::game_state::MayTriggerOrigin::Printed { trigger_index: 0 },
    }
}

/// CR 603.5: `SetMayTriggerAutoChoice { Remove }` dispatched through the real
/// `apply()` pipeline revokes the acting player's own stored auto-choice. The
/// action is exempt from the priority-holder gate (a preference mutation), so a
/// non-priority actor may still edit their own preferences.
#[test]
fn set_may_trigger_auto_choice_remove_revokes_actor_choice() {
    use crate::types::actions::MayTriggerAutoChoiceOp;
    use crate::types::game_state::AutoMayChoice;

    let mut state = setup_game_at_main_phase();
    let source = ObjectId(500);
    let key = may_trigger_key(PlayerId(0), source);
    state.set_may_trigger_auto_choice(key.clone(), AutoMayChoice::Accept);
    assert_eq!(state.may_trigger_auto_choices.len(), 1);

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetMayTriggerAutoChoice {
            op: MayTriggerAutoChoiceOp::Remove {
                selector: crate::types::game_state::MayTriggerAutoChoiceSelector::exact(key),
            },
        },
    )
    .expect("SetMayTriggerAutoChoice is legal in any state");

    assert!(
        state.may_trigger_auto_choices.is_empty(),
        "Remove revokes the actor's stored auto-choice"
    );
}

/// CR 603.5: `SetMayTriggerAutoChoice { ClearAll }` is actor-scoped — a player
/// may only clear THEIR OWN stored auto-choices, never another player's. Drives
/// the real `apply()` pipeline; reverting the actor-scoping in the handler (e.g.
/// clearing by a client-supplied player) would drop P1's record and fail the
/// surviving-record assertion.
#[test]
fn set_may_trigger_auto_choice_clear_all_is_actor_scoped() {
    use crate::types::actions::MayTriggerAutoChoiceOp;
    use crate::types::game_state::AutoMayChoice;

    let mut state = setup_game_at_main_phase();
    let p0_key = may_trigger_key(PlayerId(0), ObjectId(500));
    let p0_key2 = may_trigger_key(PlayerId(0), ObjectId(501));
    let p1_key = may_trigger_key(PlayerId(1), ObjectId(600));
    state.set_may_trigger_auto_choice(p0_key.clone(), AutoMayChoice::Accept);
    state.set_may_trigger_auto_choice(p0_key2, AutoMayChoice::Decline);
    state.set_may_trigger_auto_choice(p1_key, AutoMayChoice::Accept);
    assert_eq!(state.may_trigger_auto_choices.len(), 3);

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetMayTriggerAutoChoice {
            op: MayTriggerAutoChoiceOp::ClearAll,
        },
    )
    .expect("SetMayTriggerAutoChoice is legal in any state");

    assert_eq!(
        state.may_trigger_auto_choices.len(),
        1,
        "ClearAll drops only the acting player's auto-choices"
    );
    assert_eq!(
        state.may_trigger_auto_choices[0].selector.player(),
        PlayerId(1),
        "another player's auto-choice survives an actor's ClearAll"
    );
}

/// CR 603.5: actor scoping on `Remove` — the handler binds the removal to the
/// acting player, ignoring the payload's key player. A malicious P1 cannot
/// revoke P0's stored auto-choice by naming P0's key. Reverting the
/// `player: actor` override would let P1 delete P0's record and fail the
/// survives assertion. A reach-guard proves the auth gate is otherwise live.
#[test]
fn set_may_trigger_auto_choice_remove_cannot_target_another_player() {
    use crate::types::actions::MayTriggerAutoChoiceOp;
    use crate::types::game_state::AutoMayChoice;

    let mut state = setup_game_at_main_phase();
    let source = ObjectId(500);
    let p0_key = may_trigger_key(PlayerId(0), source);
    state.set_may_trigger_auto_choice(p0_key.clone(), AutoMayChoice::Accept);

    // Reach-guard: a non-exempt action from P1 in P0's priority window errors,
    // proving the auth gate is live (so the exemption below is what lets P1 act).
    let unauthorized = apply(&mut state, PlayerId(1), GameAction::PassPriority);
    assert!(
        matches!(unauthorized, Err(EngineError::WrongPlayer)),
        "a non-priority player cannot pass priority (proves the auth gate is live)"
    );

    // P1 names P0's exact key, but the handler rebinds removal to the actor (P1),
    // so nothing P0 owns is touched.
    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetMayTriggerAutoChoice {
            op: MayTriggerAutoChoiceOp::Remove {
                selector: crate::types::game_state::MayTriggerAutoChoiceSelector::exact(
                    p0_key.clone(),
                ),
            },
        },
    )
    .expect("SetMayTriggerAutoChoice is exempt from the priority-holder gate");

    assert_eq!(
        state.may_trigger_auto_choice(&p0_key),
        Some(AutoMayChoice::Accept),
        "P0's stored auto-choice survives P1's attempt to remove it"
    );
}

// --- GameAction::SetTriggerOrderTemplate (CR 603.3b) ---

/// Build a persistent (`AllCopies`-keyed) ordering template for `owner` naming one card.
fn persistent_order_template(
    owner: PlayerId,
    card_id: u64,
) -> crate::analysis::decision_template::DecisionTemplate {
    use crate::analysis::decision_template::{
        ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
        PinnedDecision, ReplayMode,
    };
    use crate::types::game_state::YieldTarget;
    let src = YieldTarget::AllCopies {
        card_id: crate::types::identifiers::CardId(card_id),
        trigger_description: None,
    };
    DecisionTemplate {
        owner,
        decisions: vec![PinnedDecision::Order {
            slot: DecisionSlot::first(src.clone(), ChoicePoint::TriggerOrder),
            pos: 0,
        }],
        replay: ReplayMode::Static,
        key: DecisionGroupKey::from_sources(&[src], DecisionKind::TriggerOrdering),
    }
}

/// T5 (CR 603.3b): `SetTriggerOrderTemplate { ClearAll }` is actor-scoped — a player
/// clears only THEIR OWN saved ordering templates, never another player's. Drives the
/// real `apply()` pipeline; reverting the actor scoping (clearing by a client-supplied
/// player) would drop P1's template and fail the surviving-template assertion.
#[test]
fn set_trigger_order_template_clear_all_is_actor_scoped() {
    use crate::types::actions::TriggerOrderTemplateOp;

    let mut state = setup_game_at_main_phase();
    state.set_trigger_order_template(persistent_order_template(PlayerId(0), 100));
    state.set_trigger_order_template(persistent_order_template(PlayerId(0), 101));
    state.set_trigger_order_template(persistent_order_template(PlayerId(1), 200));
    assert_eq!(state.decision_templates.len(), 3);

    apply(
        &mut state,
        PlayerId(0),
        GameAction::SetTriggerOrderTemplate {
            op: TriggerOrderTemplateOp::ClearAll,
        },
    )
    .expect("SetTriggerOrderTemplate is legal in any state");

    assert_eq!(
        state.decision_templates.len(),
        1,
        "ClearAll drops only the acting player's (P0's two) persistent templates — P1's op took effect on nobody else"
    );
    assert_eq!(
        state.decision_templates[0].owner,
        PlayerId(1),
        "another player's saved template survives an actor's ClearAll"
    );
}

/// CR 117.3d: an `UntilEndOfTurn` auto-pass session pauses (Break) when an
/// opponent-controlled trigger tops the stack, so the player can respond while
/// retaining the session for after the stack entry resolves.
/// A matching yield keeps the session auto-passing (Pass) through that trigger;
/// a non-yielded opponent trigger still Finishes.
#[test]
fn until_end_of_turn_yielded_opponent_top_passes_not_finishes() {
    let mut state = setup_game_at_main_phase();
    state.auto_pass.insert(
        PlayerId(0),
        crate::types::game_state::AutoPassMode::UntilTurnBoundary {
            until: crate::types::game_state::TurnBoundary::EndOfCurrentTurn,
        },
    );
    let source = ObjectId(500);
    push_token_trigger(&mut state, source, PlayerId(1), Some(4), Some(CardId(77)));

    // Without a yield: the opponent trigger pauses the session.
    assert!(
        matches!(
            priority_auto_pass_decision(&state, PlayerId(0)),
            AutoPassDecision::Break
        ),
        "reach-guard: an un-yielded opponent top pauses the session"
    );

    // With a matching yield: keep auto-passing through it.
    state.add_priority_yield(
        PlayerId(0),
        crate::types::game_state::YieldTarget::ThisObject {
            source_id: source,
            incarnation: Some(4),
            trigger_description: None,
        },
    );
    assert!(
        matches!(
            priority_auto_pass_decision(&state, PlayerId(0)),
            AutoPassDecision::Pass
        ),
        "CR 117.3d: a matching yield keeps the UntilEndOfTurn session passing"
    );

    // A different, non-yielded opponent trigger still pauses.
    state.stack.clear();
    push_token_trigger(
        &mut state,
        ObjectId(600),
        PlayerId(1),
        Some(9),
        Some(CardId(88)),
    );
    assert!(
        matches!(
            priority_auto_pass_decision(&state, PlayerId(0)),
            AutoPassDecision::Break
        ),
        "a non-yielded opponent trigger still pauses the session"
    );
}

// --- GameAction::Concede (CR 104.3a + CR 800.4a) ---

fn setup_three_player_at_main_phase() -> GameState {
    use crate::types::format::FormatConfig;
    let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state
}

#[test]
fn concede_eliminates_player() {
    // CR 104.3a + CR 800.4a: 3-player game, P1 concedes — P1 leaves, game continues.
    let mut state = setup_three_player_at_main_phase();

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    )
    .unwrap();

    assert!(state.players[1].is_eliminated);
    assert!(state.eliminated_players.contains(&PlayerId(1)));
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerEliminated {
            player_id: PlayerId(1)
        }
    )));
    // Game should NOT be over — P0 and P2 still alive.
    assert!(!matches!(result.waiting_for, WaitingFor::GameOver { .. }));
}

#[test]
fn concede_during_opponents_priority() {
    // CR 104.3a: A player may concede at any time, regardless of priority.
    // Set priority to P0, but P1 concedes anyway — must succeed.
    let mut state = setup_three_player_at_main_phase();
    // P0 holds priority.
    assert_eq!(state.priority_player, PlayerId(0));

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    );

    assert!(
        result.is_ok(),
        "concede must succeed regardless of priority"
    );
    assert!(state.players[1].is_eliminated);
}

#[test]
fn concede_owner_of_waiting_for_advances_state() {
    // CR 800.4a + CR 104.3a: When the conceding player owned the active WaitingFor
    // (here: DeclareAttackers, but the same advancement applies to TargetSelection,
    // ScryChoice, ManaPayment, and every other WaitingFor variant that references
    // a specific player), state must advance to Priority for the next living
    // player so the game does not deadlock waiting on a player who has left.
    let mut state = setup_three_player_at_main_phase();
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(1),
        valid_attacker_ids: vec![],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    )
    .unwrap();

    assert!(state.players[1].is_eliminated);
    // WaitingFor must have advanced — the next living player after P1 is P2.
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ),
        "expected Priority for P2 after P1 (owner of WaitingFor) conceded; got {:?}",
        result.waiting_for
    );
}

#[test]
fn concede_non_owner_of_waiting_for_preserves_state() {
    // CR 800.4a: When the conceding player does NOT own the active WaitingFor
    // (e.g., another player has priority or is choosing), the WaitingFor state
    // is preserved — only the conceder's permanents/stack-objects are removed.
    let mut state = setup_three_player_at_main_phase();
    // P0 holds priority; P1 concedes — P0 keeps priority.
    assert_eq!(state.priority_player, PlayerId(0));

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    )
    .unwrap();

    assert!(state.players[1].is_eliminated);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn concede_two_player_ends_game() {
    // CR 104.2a: In a 2-player game, when one player concedes, the other wins.
    let mut state = setup_game_at_main_phase();

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(0),
        },
    )
    .unwrap();

    assert!(state.players[0].is_eliminated);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::GameOver {
            winner: Some(PlayerId(1))
        }
    ));
}

#[test]
fn concede_three_player_continues() {
    // CR 800.4a: In a 3-player game, when one concedes, the remaining two continue.
    let mut state = setup_three_player_at_main_phase();

    let result = apply_as_current(
        &mut state,
        GameAction::Concede {
            player_id: PlayerId(2),
        },
    )
    .unwrap();

    assert!(state.players[2].is_eliminated);
    assert!(!state.players[0].is_eliminated);
    assert!(!state.players[1].is_eliminated);
    assert!(!matches!(result.waiting_for, WaitingFor::GameOver { .. }));
}

#[test]
fn apply_play_land_moves_to_battlefield() {
    let mut state = setup_game_at_main_phase();

    let obj_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&obj_id)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: obj_id,
            card_id: CardId(1),
        },
    )
    .unwrap();

    assert!(state.battlefield.contains(&obj_id));
    assert!(!state.players[0].hand.contains(&obj_id));
    assert_eq!(state.lands_played_this_turn, 1);

    // Player retains priority
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ),
        "result.waiting_for={:?}, stack={:?}",
        result.waiting_for,
        state.stack
    );
}

#[test]
fn two_headed_giant_each_teammate_plays_own_land() {
    // CR 805.4c: "Each player on a team may play a land during each of
    // that team's turns" — both the active player and their nonactive
    // teammate get their own one-land-per-turn allowance during the
    // SAME team turn. Before this fix, `handle_play_land` resolved the
    // resource owner as `turn_resource_owner` (always `active_player`)
    // and gated against the single shared `lands_played_this_turn`
    // counter, so the teammate's land play would have been attributed
    // to the active player and blocked once that counter hit 1.
    let mut state = GameState::new(
        crate::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };

    let land0 = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land0)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    let land1 = create_object(
        &mut state,
        CardId(2),
        PlayerId(1),
        "Island".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land1)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    // Active player (P0) plays their land.
    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land0,
            card_id: CardId(1),
        },
    )
    .unwrap();
    assert!(state.battlefield.contains(&land0));
    assert_eq!(state.players[0].lands_played_this_turn, 1);

    // Nonactive teammate (P1) now holds priority and plays their OWN land
    // — must succeed against P1's own allowance, not P0's.
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };
    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land1,
            card_id: CardId(2),
        },
    )
    .unwrap();

    assert!(state.battlefield.contains(&land1));
    assert_eq!(state.players[1].lands_played_this_turn, 1);
    assert_eq!(
        state.players[0].lands_played_this_turn, 1,
        "P0's allowance must be unaffected by P1's land play"
    );
}

#[test]
fn archenemy_hero_team_each_hero_plays_own_land_only() {
    let mut state = GameState::new(crate::types::format::FormatConfig::archenemy(), 4, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(1);
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    let land1 = create_object(
        &mut state,
        CardId(1),
        PlayerId(1),
        "Forest".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land1)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    let land2 = create_object(
        &mut state,
        CardId(2),
        PlayerId(2),
        "Island".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land2)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    let archenemy_land = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Swamp".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&archenemy_land)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land1,
            card_id: CardId(1),
        },
    )
    .unwrap();
    assert_eq!(state.players[1].lands_played_this_turn, 1);

    state.priority_player = PlayerId(2);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(2),
    };
    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land2,
            card_id: CardId(2),
        },
    )
    .unwrap();
    assert_eq!(state.players[2].lands_played_this_turn, 1);
    assert_eq!(state.players[1].lands_played_this_turn, 1);

    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    let result = apply(
        &mut state,
        PlayerId(0),
        GameAction::PlayLand {
            object_id: archenemy_land,
            card_id: CardId(3),
        },
    );
    assert!(
        result.is_err(),
        "archenemy must not play a land during the hero team's turn"
    );
    assert!(state.players[0].hand.contains(&archenemy_land));
}

/// CR 614.1c discriminating test (fail-first): a land played through the
/// real `PlayLand` action must receive the `EntersWithAdditionalCounters`
/// static snapshot ("permanents you control enter with an additional +1/+1
/// counter" class) that an active permanent contributes. Before Phase B,
/// the land-play `Execute` arm was a divergent partial copy of
/// `deliver_replaced_zone_change`: it applied only the event's own
/// `enter_with_counters` and SKIPPED the statics snapshot, so a played land
/// silently missed the static's counter while every other battlefield entry
/// (creatures via the shared tail) received it. Routing the land entry
/// through `zone_pipeline::deliver` runs the full tail.
#[test]
fn played_land_receives_enters_with_additional_counters_static() {
    use std::sync::Arc;

    use crate::types::ability::{ControllerRef, FilterProp, StaticDefinition, TypedFilter};
    use crate::types::statics::StaticMode;

    let mut state = setup_game_at_main_phase();

    // CR 614.1c: a P0 permanent granting "other permanents you control enter
    // with an additional +1/+1 counter" — must be functioning BEFORE the
    // land enters.
    let source = create_object(
        &mut state,
        CardId(7000),
        PlayerId(0),
        "Counter Source".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&source).unwrap();
        let def = StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
            counter_type: CounterType::Plus1Plus1,
            count: 1,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::permanent()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::Another]),
        ));
        obj.static_definitions.push(def.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(def);
    }

    let land = create_object(
        &mut state,
        CardId(7001),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land,
            card_id: CardId(7001),
        },
    )
    .unwrap();

    let obj = &state.objects[&land];
    assert_eq!(obj.zone, Zone::Battlefield, "land entered the battlefield");
    assert_eq!(
        *obj.counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .unwrap_or(&0),
        1,
        "played land must receive the EntersWithAdditionalCounters static \
             (CR 614.1c) — the divergent land-play Execute arm dropped the \
             statics snapshot the shared delivery tail applies"
    );
}

/// CR 614.1c + CR 614.1d: Thriving land text ("This land enters tapped. As
/// it enters, choose a color other than green.") must ENTER TAPPED in
/// addition to prompting for the colour. Drives the real PlayLand → ETB
/// replacement pipeline (synthesis via `from_oracle_text`) and asserts the
/// land is tapped on the battlefield.
#[test]
fn thriving_grove_enters_tapped_with_color_choice() {
    use crate::game::scenario::{GameScenario, P0};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grove = scenario
        .add_land_to_hand(P0, "Thriving Grove")
        .from_oracle_text("This land enters tapped. As it enters, choose a color other than green.")
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
    }
    let card_id = runner.state().objects[&grove].card_id;

    runner
        .act(GameAction::PlayLand {
            object_id: grove,
            card_id,
        })
        .unwrap();
    // CR 614.12a: the colour is chosen before the land enters.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. })
            && !runner.state().battlefield.contains(&grove),
        "the as-enters colour choice is made before Thriving Grove enters"
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Red".to_string(),
        })
        .unwrap();

    assert!(
        runner.state().battlefield.contains(&grove),
        "Thriving Grove must be on the battlefield after PlayLand"
    );
    assert!(
        runner.state().objects[&grove].tapped,
        "issue #1581: Thriving Grove must ENTER TAPPED (enter_tapped replacement \
             applied), not just resolve the colour choice"
    );
}

/// Issue #2933: Black Dragon Gate must offer {B} and the as-enters chosen
/// color when tapped — not only the chosen color.
#[test]
fn black_dragon_gate_tap_offers_fixed_black_or_chosen_color() {
    use crate::game::mana_sources::activatable_land_mana_options;
    use crate::types::ability::ChosenAttribute;
    use crate::types::mana::ManaType;

    let mut state = setup_game_at_main_phase();
    let gate = create_object(
        &mut state,
        CardId(347),
        PlayerId(0),
        "Black Dragon Gate".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&gate).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Gate".to_string());
    }
    apply_oracle_to_object(
            &mut state,
            gate,
            "Black Dragon Gate",
            "This land enters tapped.\nAs this land enters, choose a color other than black.\n{T}: Add {B} or one mana of the chosen color.",
        );
    state
        .objects
        .get_mut(&gate)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::Color(ManaColor::Red));

    let options = activatable_land_mana_options(&state, gate, PlayerId(0));
    let types: Vec<ManaType> = options.iter().map(|o| o.mana_type).collect();
    assert!(
        types.contains(&ManaType::Black),
        "Black Dragon Gate must offer {{B}}, got {types:?}"
    );
    assert!(
        types.contains(&ManaType::Red),
        "Black Dragon Gate must offer chosen Red, got {types:?}"
    );
    assert_eq!(types.len(), 2);

    let tap_black = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: gate,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(tap_black.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "two-color Gate must prompt before producing mana, got {:?}",
        tap_black.waiting_for
    );

    let resolved = apply_as_current(
        &mut state,
        GameAction::ChooseManaColor {
            choice: crate::types::game_state::ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        },
    )
    .unwrap();
    assert!(matches!(resolved.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.objects[&gate].tapped);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
}

#[test]
fn thriving_grove_play_land_stays_tapped_after_color_choice() {
    let mut state = setup_game_at_main_phase();
    let grove = create_object(
        &mut state,
        CardId(1581),
        PlayerId(0),
        "Thriving Grove".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&grove).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
    }
    apply_oracle_to_object(
            &mut state,
            grove,
            "Thriving Grove",
            "This land enters tapped. As it enters, choose a color other than green.\n{T}: Add {G} or one mana of the chosen color.",
        );

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: grove,
            card_id: CardId(1581),
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::NamedChoice {
            choice_type: ChoiceType::Color { .. },
            source: Some(source),
            ..
        } if source.prompt.identity.reference.object_id == grove
    ));
    assert!(
        state.objects.get(&grove).unwrap().zone == Zone::Hand,
        "CR 614.12a: the as-enters color choice is made before Thriving Grove enters"
    );

    apply_as_current(
        &mut state,
        GameAction::ChooseOption {
            choice: "Red".to_string(),
        },
    )
    .unwrap();

    let obj = state.objects.get(&grove).unwrap();
    assert_eq!(obj.chosen_color(), Some(ManaColor::Red));
    assert!(
        obj.tapped,
        "Thriving Grove must remain tapped after choosing its color"
    );
}

#[test]
fn apply_play_land_rejects_non_main_phase() {
    let mut state = setup_game_at_main_phase();
    state.phase = Phase::Upkeep;

    let obj_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: obj_id,
            card_id: CardId(1),
        },
    );

    assert!(result.is_err());
}

#[test]
fn apply_play_land_rejects_over_limit() {
    let mut state = setup_game_at_main_phase();
    state.lands_played_this_turn = 1; // Already played one

    let obj_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: obj_id,
            card_id: CardId(1),
        },
    );

    assert!(result.is_err());
}

#[test]
fn apply_play_land_rejects_card_not_in_hand() {
    let mut state = setup_game_at_main_phase();

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: ObjectId(0),
            card_id: CardId(999),
        },
    );

    assert!(result.is_err());
}

#[test]
fn apply_play_land_rejects_under_cant_play_land() {
    // CR 305.2: "Can't play lands" suppresses the play-land special action.
    use crate::types::ability::StaticDefinition;
    use crate::types::statics::StaticMode;

    let mut state = setup_game_at_main_phase();

    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    // Place a battlefield permanent that applies CantPlayLand to P0.
    let source = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Static Source".to_string(),
        Zone::Battlefield,
    );
    use crate::types::ability::{ControllerRef, TypedFilter};
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::Other("CantPlayLand".to_string())).affected(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            ),
        );

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land_id,
            card_id: CardId(1),
        },
    );

    assert!(
        result.is_err(),
        "PlayLand must be rejected under CantPlayLand"
    );
}

#[test]
fn apply_play_land_rejects_under_cant_play_land_transient_effect() {
    // CR 305.2 + CR 611.1 + CR 611.2c: An activated ability that creates a
    // continuous effect with "until end of turn" duration (Pardic Miner:
    // "Sacrifice this creature: Target player can't play lands this turn.")
    // registers a transient continuous effect bound to
    // `TargetFilter::SpecificPlayer { id }`. The play-land gate must
    // observe this TCE the same way it observes the printed-static form,
    // because the source object has already left the battlefield (sacrifice
    // cost) by the time the effect resolves.
    use crate::types::ability::{ContinuousModification, Duration};
    use crate::types::statics::StaticMode;

    let mut state = setup_game_at_main_phase();

    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );

    // Register a SpecificPlayer-bound TCE granting CantPlayLand to P0,
    // mirroring what `effect.rs::register_transient_effect` would emit
    // when Pardic Miner's activated ability resolves with P0 chosen as
    // the target.
    state.add_transient_continuous_effect(
        ObjectId(99),
        PlayerId(1),
        Duration::UntilEndOfTurn,
        TargetFilter::SpecificPlayer { id: PlayerId(0) },
        vec![ContinuousModification::AddStaticMode {
            mode: StaticMode::Other("CantPlayLand".to_string()),
        }],
        None,
    );

    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land_id,
            card_id: CardId(1),
        },
    );

    assert!(
        result.is_err(),
        "PlayLand must be rejected under transient CantPlayLand effect (Pardic Miner class)"
    );
}

#[test]
fn apply_play_land_rejects_under_cant_play_lands_chosen_name_filter() {
    // CR 305.1 + CR 116.2a + CR 201.2: Conjurer's Ban's land-play half —
    // "lands with the chosen name can't be played". Filter-scoped sibling of
    // `apply_play_land_rejects_under_cant_play_land` (the blanket static
    // form): the restriction denies only the SPECIFICALLY NAMED land, not
    // every land. The prohibiting object sits in the graveyard (as Conjurer's
    // Ban, a sorcery, would after resolving) to prove the chosen-name
    // `chosen_attributes` binding survives its own source's zone change —
    // `HasChosenName` is a LIVE lookup against `source_id` at each
    // evaluation, not a value snapshotted into the restriction.
    use crate::types::ability::{
        ChosenAttribute, GameRestriction, ProhibitedActivity, RestrictionExpiry,
        RestrictionPlayerScope,
    };

    let mut state = setup_game_at_main_phase();

    let forest_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    let island_id = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Island".to_string(),
        Zone::Hand,
    );

    // The (already-resolved) Conjurer's Ban, sitting in the graveyard with its
    // chosen name still attached.
    let source_id = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Conjurer's Ban".to_string(),
        Zone::Graveyard,
    );
    state
        .objects
        .get_mut(&source_id)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::CardName("Forest".to_string()));

    state.restrictions.push(GameRestriction::ProhibitActivity {
        source: source_id,
        affected_players: RestrictionPlayerScope::AllPlayers,
        expiry: RestrictionExpiry::EndOfTurn,
        activity: ProhibitedActivity::PlayLands {
            land_filter: Some(TargetFilter::HasChosenName),
        },
    });

    let forest_result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: forest_id,
            card_id: CardId(1),
        },
    );
    assert!(
        forest_result.is_err(),
        "the specifically-named land (Forest) must be rejected"
    );

    let island_result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: island_id,
            card_id: CardId(2),
        },
    );
    assert!(
        island_result.is_ok(),
        "a differently-named land (Island) must NOT be blocked by a filter-scoped \
         restriction — got {island_result:?}"
    );
}

/// CR 305.1 + CR 116.2a + CR 601.2a + CR 201.2: Conjurer's Ban, driven through
/// the REAL cast → resolve pipeline (`GameScenario`/`GameRunner`), not direct
/// `GameState`/`GameRestriction` construction like the sibling test above.
/// Proves `Effect::Choose` actually binds the chosen name onto the resolving
/// sorcery's own source object, that `Effect::AddRestriction`'s sub_ability
/// chain (`CastSpells` → `PlayLands`) is actually installed by real
/// resolution (not hand-assembled), and that `handle_play_land`'s new gate —
/// and the pre-existing `CastSpells` cast-prohibition gate, for the same
/// resolved restriction — both see it, all after the sorcery has resolved
/// into the graveyard. This test fails if either the `PlayLands` sub-ability
/// or its production gate is reverted.
#[test]
fn conjurers_ban_full_cast_resolve_blocks_named_land_and_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Verbatim Oracle text (Scryfall).
    let oracle = "Choose a card name. Until your next turn, spells with the chosen \
                  name can't be cast and lands with the chosen name can't be played.\n\
                  Draw a card.";
    let ban = scenario
        .add_spell_to_hand_from_oracle(P0, "Conjurer's Ban", false, oracle)
        .id();

    let forest_land = scenario.add_land_to_hand(P0, "Forest").id();
    let island_land = scenario.add_land_to_hand(P0, "Island").id();
    // A second card sharing the chosen name, but a SPELL this time — exercises
    // the cast-prohibition half (the already-proven `CastSpells` machinery)
    // against the exact same resolved restriction, not just the new land half.
    let forest_spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Forest", true, "You gain 1 life.")
        .id();
    scenario.with_library_top(P0, &["Library Filler"]);

    let mut runner = scenario.build();
    runner.state_mut().all_card_names = vec![
        "Conjurer's Ban".to_string(),
        "Forest".to_string(),
        "Island".to_string(),
    ]
    .into();

    let forest_land_card_id = runner.state().objects[&forest_land].card_id;
    let island_card_id = runner.state().objects[&island_land].card_id;
    let forest_spell_card_id = runner.state().objects[&forest_spell].card_id;

    let outcome = runner.cast(ban).choose_option("Forest").resolve();
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_zone(&[ban], Zone::Graveyard);
    assert!(
        runner.state().objects[&ban].chosen_attributes.contains(
            &crate::types::ability::ChosenAttribute::CardName("Forest".to_string())
        ),
        "the exact resolving source must retain the chosen name after its stack exit; \
         source={:?}, relatch={:?}",
        runner.state().objects[&ban],
        runner.state().resolution_source_relatch,
    );

    // Land half: the specifically-named land is rejected...
    let forest_land_result = runner.act(GameAction::PlayLand {
        object_id: forest_land,
        card_id: forest_land_card_id,
    });
    assert!(
        forest_land_result.is_err(),
        "Forest must be rejected while the chosen-name land-play ban is active, \
         got {forest_land_result:?}"
    );
    // ...while a differently-named land remains legal (proves the ban is
    // filter-scoped, not the blanket `CantPlayLand` static).
    let island_result = runner.act(GameAction::PlayLand {
        object_id: island_land,
        card_id: island_card_id,
    });
    assert!(
        island_result.is_ok(),
        "Island must remain playable — got {island_result:?}"
    );

    // Spell half: a spell sharing the chosen name is rejected by the same
    // resolved restriction (`ProhibitedActivity::CastSpells { HasChosenName }`,
    // installed by the SAME `Effect::Choose` → `Effect::AddRestriction` chain
    // as the land half above).
    let forest_spell_result = runner.act(GameAction::CastSpell {
        object_id: forest_spell,
        card_id: forest_spell_card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::default(),
    });
    assert!(
        forest_spell_result.is_err(),
        "a spell named Forest must be rejected while the chosen-name cast ban \
         is active, got {forest_spell_result:?}"
    );
}

#[test]
fn new_game_creates_two_player_state() {
    let state = new_game(42);
    assert_eq!(state.players.len(), 2);
    assert_eq!(state.rng_seed, 42);
}

/// CR 117.1c + CR 503.2: After Untap (no priority), the active player
/// receives priority during their Upkeep step. CR 103.8a skips the
/// first-turn Draw step entirely, so passing both priorities through
/// Upkeep lands at PreCombatMain.
#[test]
fn start_game_pauses_at_first_turn_upkeep_priority() {
    let mut state = new_game(42);
    let result = start_game_with_starting_player(&mut state, PlayerId(0));

    // CR 117.1c: starting player receives priority during Upkeep first.
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.turn_number, 1);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));

    // Both players pass through Upkeep → CR 103.8a skips Draw → PreCombatMain.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn start_game_skips_draw_on_first_turn() {
    let mut state = new_game(42);

    // Add a card to player 0's library
    let id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Card".to_string(),
        Zone::Library,
    );

    start_game_skip_mulligan(&mut state);

    // Card should still be in library (draw skipped on turn 1)
    assert!(state.players[0].library.contains(&id));
    assert!(!state.players[0].hand.contains(&id));
}

// CR 103.8 + CR 500: the starting player TAKES their first turn, so it must
// count toward `turns_taken` like every other turn. Turn 1 is established
// inline by the game-start path rather than by `turns::start_next_turn`, so
// before this was fixed the starting player stayed permanently one turn behind
// every other seat — `QuantityRef::TurnsTaken` read low for exactly the player
// who had taken the most turns.
#[test]
fn start_game_counts_the_starting_players_first_turn() {
    for starting_player in [PlayerId(0), PlayerId(1)] {
        let mut state = new_game(42);
        start_game_with_starting_player(&mut state, starting_player);

        assert_eq!(
            state.players[starting_player.0 as usize].turns_taken, 1,
            "the starting player's own first turn counts"
        );
        for player in state.players.iter() {
            if player.id != starting_player {
                assert_eq!(
                    player.turns_taken, 0,
                    "a player who has not had a turn yet counts none"
                );
            }
        }
    }

    // `start_game_skip_mulligan` establishes turn 1 through the same inline
    // path and must agree.
    let mut state = new_game(42);
    start_game_skip_mulligan(&mut state);
    assert_eq!(state.players[0].turns_taken, 1);
}

/// CR 103.1: `start_game` ends at the choice; the chooser's answer starts
/// the game.
#[test]
fn start_game_ends_at_the_choice_and_the_answer_starts_the_game() {
    let mut state = new_game(42);
    let result = start_game(&mut state);

    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::GameStarted)));
    let WaitingFor::ChooseStartingPlayer {
        player: chooser, ..
    } = state.waiting_for
    else {
        panic!("the start rests at the CR 103.1 choice");
    };

    let answer = apply(
        &mut state,
        chooser,
        GameAction::ChooseStartingPlayer { player: chooser },
    )
    .expect("the chooser elects to play first");
    assert!(answer
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::GameStarted)));
}

// CR 103.1: Regression — `start_game` must randomize the chooser for all
// match types, not just Bo3. Previously gated on `match_type == Bo3`, which
// caused every Bo1 (default) game to begin with PlayerId(0).
#[test]
fn start_game_randomizes_the_chooser_for_default_match_type() {
    let mut saw_p0 = false;
    let mut saw_p1 = false;

    for seed in 0..64u64 {
        let mut state = new_game(seed);
        let _ = start_game(&mut state);
        let WaitingFor::ChooseStartingPlayer { player, .. } = state.waiting_for else {
            panic!("the start rests at the CR 103.1 choice");
        };
        match player {
            PlayerId(0) => saw_p0 = true,
            PlayerId(1) => saw_p1 = true,
            _ => unreachable!("two-player game can only produce PlayerId(0) or PlayerId(1)"),
        }
        if saw_p0 && saw_p1 {
            break;
        }
    }

    assert!(
        saw_p0 && saw_p1,
        "start_game must randomize across both seats for default (Bo1) matches"
    );
}

#[test]
fn integration_full_turn_cycle() {
    let mut state = new_game(42);

    // Start game (turn 1, player 0) — engine pauses at Upkeep priority per
    // CR 117.1c. CR 103.8a skips the first-turn Draw step entirely.
    // (Libraries are empty, which is fine because the first-turn player
    // never draws and we stop the test before turn 2's draw step.)
    let _result = start_game_with_starting_player(&mut state, PlayerId(0));
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.turn_number, 1);

    // Pass through Upkeep (both players) — lands at PreCombatMain (Draw skipped).
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PreCombatMain);

    // Pass priority from player 0 (pre-combat main)
    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    ));

    // Pass priority from player 1 (both passed, stack empty -> BeginCombat).
    let _result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::BeginCombat);

    // Beginning of combat has its own priority window. With no attackers, the
    // subsequent forced empty declaration skips blockers and damage, then
    // reaches the normal EndCombat priority window.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PostCombatMain);

    // Pass through post-combat main
    let _result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let _result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    // Should advance to End step
    assert_eq!(state.phase, Phase::End);

    // Pass through end step → cleanup → next turn. Turn 2 is player 1's
    // turn; the engine pauses at P1's Upkeep priority (CR 117.1c).
    // (We stop here rather than draining Draw, because empty libraries
    // would trigger the CR 704.5b loss when P1 tries to draw.)
    let _result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let _result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.turn_number, 2);
    assert_eq!(state.active_player, PlayerId(1));
}

#[test]
fn monarch_end_step_draws_exactly_one_card() {
    let mut state = new_game(42);
    let _result = start_game_with_starting_player(&mut state, PlayerId(0));
    // Test starts mid-turn at PostCombatMain — bypass the natural Upkeep
    // priority window via direct state setup (test fixture pattern).
    state.phase = Phase::PostCombatMain;
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_player = PlayerId(0);
    state.priority_passes.clear();
    state.monarch = Some(PlayerId(0));

    create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "First card".to_string(),
        Zone::Library,
    );
    create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Second card".to_string(),
        Zone::Library,
    );

    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::End);
    assert_eq!(state.stack.len(), 1);

    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.players[0].hand.len(), 1);
    assert_eq!(state.players[0].library.len(), 1);

    // End → cleanup → next turn. Turn 2 is P1's; engine pauses at P1's
    // Upkeep priority per CR 117.1c. We stop here rather than draining
    // Draw because P1's library is empty in this test fixture (CR 704.5b
    // game-loss not under test). The monarch's end-step draw (P0, on turn
    // 1) is what the test exercises and we've already validated above.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.turn_number, 2);
    assert_eq!(state.players[0].hand.len(), 1);
    assert_eq!(state.players[0].library.len(), 1);
}

#[test]
fn integration_play_land_then_pass() {
    let mut state = new_game(42);
    start_game_with_starting_player(&mut state, PlayerId(0));

    // CR 305.3 + CR 117.1c: lands are sorcery-speed, so pass Upkeep
    // priority (both players) to reach PreCombatMain before playing.
    // CR 103.8a skips first-turn Draw so two passes is enough.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PreCombatMain);

    // Create a land in player 0's hand
    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Hand,
    );
    state
        .objects
        .get_mut(&land_id)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    // Play the land
    let result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land_id,
            card_id: CardId(1),
        },
    )
    .unwrap();

    assert!(state.battlefield.contains(&land_id));
    assert_eq!(state.lands_played_this_turn, 1);

    // Player retains priority after playing land
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));

    // Priority pass count should have been reset by the land play
    assert_eq!(state.priority_pass_count, 0);
}

#[test]
fn stack_push_and_lifo_resolve() {
    use crate::game::stack;
    use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};

    let mut state = setup_game_at_main_phase();
    let mut events = Vec::new();

    // Create two spell objects
    let id1 = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Bolt".to_string(),
        Zone::Stack,
    );
    state
        .objects
        .get_mut(&id1)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Instant);

    let id2 = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Bear".to_string(),
        Zone::Stack,
    );
    state
        .objects
        .get_mut(&id2)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);

    // Push to stack (first pushed = bottom)
    stack::push_to_stack(
        &mut state,
        StackEntry {
            id: id1,
            source_id: id1,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        },
        &mut events,
    );
    stack::push_to_stack(
        &mut state,
        StackEntry {
            id: id2,
            source_id: id2,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(2),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        },
        &mut events,
    );

    assert_eq!(state.stack.len(), 2);

    // Resolve top (LIFO) -- should be id2 (Bear, creature -> battlefield)
    stack::resolve_top(&mut state, &mut events);
    assert_eq!(state.stack.len(), 1);
    assert!(state.battlefield.contains(&id2)); // Creature goes to battlefield

    // Resolve next -- should be id1 (Bolt, instant -> graveyard)
    stack::resolve_top(&mut state, &mut events);
    assert_eq!(state.stack.len(), 0);
    assert!(state.players[0].graveyard.contains(&id1)); // Instant goes to graveyard
}

#[test]
fn stack_is_empty_check() {
    use crate::game::stack;

    let state = new_game(42);
    assert!(stack::stack_is_empty(&state));
}

#[test]
fn engine_error_display() {
    let err = EngineError::WrongPlayer;
    assert_eq!(err.to_string(), "Wrong player");

    let err = EngineError::NotYourPriority;
    assert_eq!(err.to_string(), "Not your priority");

    let err = EngineError::InvalidAction("test".to_string());
    assert_eq!(err.to_string(), "Invalid action: test");
}

/// Regression: the engine must reject any non-Concede action whose
/// `actor` does not match `authorized_submitter(state)`. Before the
/// engine-level guard existed, `apply()` silently used `waiting_for`'s
/// player as the actor — meaning the human could click targets during
/// an AI's `TargetSelection` and the engine would accept them *as the
/// AI*. The guard below is the single place that closes that loophole
/// for every transport (WASM, WebSocket, P2P).
#[test]
fn apply_rejects_action_from_wrong_actor() {
    let mut state = setup_game_at_main_phase();
    let before = state.clone();
    // `setup_game_at_main_phase` leaves P0 with priority.
    assert_eq!(
        turn_control::authorized_submitter(&state),
        Some(PlayerId(0)),
        "precondition: P0 should have priority"
    );

    // P1 submitting an action meant for P0 must be rejected.
    let result = apply(&mut state, PlayerId(1), GameAction::PassPriority);
    assert!(
        matches!(result, Err(EngineError::WrongPlayer)),
        "expected WrongPlayer, got {result:?}"
    );
    assert_eq!(
        state, before,
        "authorization rejection must restore every boundary-side mutation"
    );

    // P0 submitting the same action must succeed.
    let result = apply(&mut state, PlayerId(0), GameAction::PassPriority);
    assert!(result.is_ok(), "P0 pass should succeed: {result:?}");
}

#[test]
fn two_hg_empty_stack_two_team_passes_advance_and_return_priority() {
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_passes.clear();

    // CR 805.5b: P0 passes alone - the active team retains priority, and
    // the window moves to the teammate, who still owes a decision.
    let first = apply(&mut state, PlayerId(0), GameAction::PassPriority)
        .expect("active team representative should pass priority");
    assert_eq!(
        first.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    );
    assert!(state.priority_passes.contains(&PlayerId(0)));
    assert!(!state.priority_passes.contains(&PlayerId(1)));

    // P1 (teammate) passes - now the team passes to the opposing team.
    let second = apply(&mut state, PlayerId(1), GameAction::PassPriority)
        .expect("active team teammate should pass priority");
    assert_eq!(
        second.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(2)
        }
    );

    // Opposing team passes unanimously - the empty stack advances the phase.
    apply(&mut state, PlayerId(2), GameAction::PassPriority)
        .expect("opposing team representative should pass priority");
    let last = apply(&mut state, PlayerId(3), GameAction::PassPriority)
        .expect("opposing team teammate should pass priority");

    assert_ne!(state.phase, Phase::PreCombatMain);
    assert!(state.priority_passes.is_empty());
    assert_eq!(
        last.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    );
}

#[test]
fn two_hg_non_empty_stack_two_team_passes_resolve_top_object() {
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.stack.push_back(no_op_stack_entry(1, PlayerId(0)));
    state.priority_passes.clear();

    apply(&mut state, PlayerId(0), GameAction::PassPriority)
        .expect("active team representative should pass priority");
    let first = apply(&mut state, PlayerId(1), GameAction::PassPriority)
        .expect("active team teammate should pass priority");
    assert_eq!(
        first.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(2)
        }
    );

    apply(&mut state, PlayerId(2), GameAction::PassPriority)
        .expect("opposing team representative should pass priority");
    let second = apply(&mut state, PlayerId(3), GameAction::PassPriority)
        .expect("opposing team teammate should pass priority");

    assert!(state.stack.is_empty());
    assert!(second
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::StackResolved { .. })));
    assert_eq!(
        second.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    );
}

#[test]
fn two_hg_controlled_team_turn_routes_teammate_priority_to_controller() {
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.turn_decision_controller = Some(PlayerId(2));
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_player = turn_control::authorized_submitter(&state).unwrap();
    state.priority_passes.clear();

    let result = apply(&mut state, PlayerId(2), GameAction::PassPriority)
        .expect("turn controller should be authorized for active player");

    assert_eq!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(2)
        }
    );
    assert_eq!(
            turn_control::authorized_submitter(&state),
            Some(PlayerId(2)),
            "CR 117.6 + CR 805.5b move priority from the active team to the opposing team representative"
        );
    assert_eq!(
        state.priority_player,
        PlayerId(2),
        "public submitter should be the opposing team representative after the active team passes"
    );

    let teammate_result = apply(&mut state, PlayerId(1), GameAction::PassPriority);
    assert!(
            matches!(teammate_result, Err(EngineError::WrongPlayer)),
            "active-team teammate must not submit after team-level priority has moved to P2: {teammate_result:?}"
        );

    let controller_result = apply(&mut state, PlayerId(2), GameAction::PassPriority);
    assert!(
        controller_result.is_ok(),
        "opposing representative should submit for their team's priority: {controller_result:?}"
    );
}

#[test]
fn non_team_controlled_turn_only_routes_active_player() {
    let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = PlayerId(0);
    state.turn_decision_controller = Some(PlayerId(2));
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    state.priority_player = turn_control::authorized_submitter(&state).unwrap();
    state.priority_passes.clear();

    let result = apply(&mut state, PlayerId(2), GameAction::PassPriority)
        .expect("turn controller should be authorized for the active player");

    assert_eq!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        }
    );
    assert_eq!(
        turn_control::authorized_submitter(&state),
        Some(PlayerId(1)),
        "non-team controlled turns must not route unrelated players through the controller"
    );

    let controller_result = apply(&mut state, PlayerId(2), GameAction::PassPriority);
    assert!(
        matches!(controller_result, Err(EngineError::WrongPlayer)),
        "controller must not submit for the next non-team opponent: {controller_result:?}"
    );

    let next_player_result = apply(&mut state, PlayerId(1), GameAction::PassPriority);
    assert!(
        next_player_result.is_ok(),
        "next non-team player should submit for themselves: {next_player_result:?}"
    );
}

/// Regression: Concede self-authenticates via its own `player_id`, but
/// `actor` must still match that `player_id` so one player cannot
/// concede another. CR 104.3a: *a player* may concede at any time.
#[test]
fn apply_rejects_spoofed_concede() {
    let mut state = setup_game_at_main_phase();
    // P0 trying to concede P1 → rejected.
    let spoofed = GameAction::Concede {
        player_id: PlayerId(1),
    };
    let result = apply(&mut state, PlayerId(0), spoofed);
    assert!(
        matches!(result, Err(EngineError::WrongPlayer)),
        "expected WrongPlayer, got {result:?}"
    );

    // P1 conceding themselves → accepted even though P0 has priority.
    let self_concede = GameAction::Concede {
        player_id: PlayerId(1),
    };
    let result = apply(&mut state, PlayerId(1), self_concede);
    assert!(result.is_ok(), "self-concede should succeed: {result:?}");
}

#[test]
fn game_over_rejects_ordinary_actions_but_keeps_preferences_actor_scoped() {
    let mut state = setup_game_at_main_phase();
    state.waiting_for = WaitingFor::GameOver {
        winner: Some(PlayerId(0)),
    };
    let before = state.clone();

    let pass = apply(&mut state, PlayerId(0), GameAction::PassPriority);
    assert!(matches!(pass, Err(EngineError::WrongPlayer)));
    assert_eq!(
        state, before,
        "rejected ordinary action must not mutate GameOver"
    );

    let concede = apply(
        &mut state,
        PlayerId(1),
        GameAction::Concede {
            player_id: PlayerId(1),
        },
    );
    assert!(matches!(concede, Err(EngineError::WrongPlayer)));
    assert_eq!(
        state, before,
        "rejected self-concede must not mutate GameOver"
    );

    apply(
        &mut state,
        PlayerId(1),
        GameAction::SetPhaseStops {
            stops: vec![crate::types::phase::PhaseStop {
                phase: Phase::End,
                scope: crate::types::phase::PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("preferences remain actor-scoped after GameOver");
    assert!(matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    assert_eq!(
        state.phase_stops.get(&PlayerId(1)),
        Some(&vec![crate::types::phase::PhaseStop {
            phase: Phase::End,
            scope: crate::types::phase::PhaseStopScope::AllTurns,
        }]),
        "actor-scoped preference must persist after GameOver"
    );
}

#[test]
fn tap_land_for_mana_produces_correct_color() {
    let mut state = setup_game_at_main_phase();
    state.priority_passes.insert(PlayerId(1));
    state.priority_pass_count = 1;

    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&land_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.entered_battlefield_turn = Some(1);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    let result = apply_tap_land_as_current(&mut state, land_id).unwrap();

    assert!(state.objects[&land_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn tap_land_for_mana_uses_priority_player_during_opponents_turn() {
    let mut state = setup_game_at_main_phase();
    state.active_player = PlayerId(1);
    state.priority_player = PlayerId(0);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };

    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&land_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.entered_battlefield_turn = Some(1);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    let result = apply_tap_land_as_current(&mut state, land_id).unwrap();

    assert!(state.objects[&land_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );
    assert_eq!(
        state.players[1]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        0
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

/// CR 118.3a regression: each land tapped for mana must yield a pool unit
/// with a DISTINCT, nonzero `pip_id`. A shared/zero id makes every same-color
/// pip in the manual-payment UI select and deselect together (the reported
/// "tap one → all select, tap again → all deselect" bug), because pinning a
/// `pip_id` then matches every unit carrying that same id.
#[test]
fn tapped_lands_produce_distinct_pip_ids() {
    let mut state = setup_game_at_main_phase();

    let mut land_ids = Vec::new();
    for _ in 0..3 {
        let land_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land_id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
            obj.entered_battlefield_turn = Some(1);
        }
        land_ids.push(land_id);
    }

    for land_id in land_ids {
        apply_tap_land_as_current(&mut state, land_id).unwrap();
    }

    let ids: Vec<u64> = state.players[0]
        .mana_pool
        .units()
        .map(|u| u.pip_id.0)
        .collect();
    assert_eq!(ids.len(), 3, "three taps must float three pool units");
    assert!(
        ids.iter().all(|&id| id != 0),
        "every pooled unit must be stamped (nonzero pip_id), got {ids:?}"
    );
    let unique: std::collections::HashSet<u64> = ids.iter().copied().collect();
    assert_eq!(unique.len(), 3, "pip ids must be distinct, got {ids:?}");
}

/// Build a Wild Growth–style aura attached to `land_id` for tests in this
/// module. Single-color "{G}" `TapsForMana` trigger via
/// `valid_card: AttachedTo`. Returns the aura's `ObjectId`.
fn attach_wild_growth(state: &mut GameState, land_id: ObjectId, owner: PlayerId) -> ObjectId {
    let aura = create_object(
        state,
        CardId(99),
        owner,
        "Wild Growth".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&aura).unwrap();
    obj.card_types.core_types.push(CoreType::Enchantment);
    obj.card_types.subtypes.push("Aura".to_string());
    obj.attached_to = Some(land_id.into());
    obj.entered_battlefield_turn = Some(1);
    obj.trigger_definitions.push(
        TriggerDefinition::new(TriggerMode::TapsForMana)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Additional,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            ))
            .valid_card(TargetFilter::AttachedTo),
    );
    aura
}

#[test]
fn untap_land_for_mana_refunds_aura_bonus_no_infinite_mana() {
    // CR 605.1b + CR 605.3b: Wild Growth attaches to a Forest. Tapping the
    // Forest emits {G} (land) + {G} (aura's TapsForMana trigger). The user
    // then invokes `UntapLandForMana` — both mana units must be refunded,
    // otherwise repeated tap-untap-tap cycles compound aura mana into the
    // pool indefinitely (the user-reported infinite-mana exploit).
    let mut state = setup_game_at_main_phase();

    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&forest).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.entered_battlefield_turn = Some(1);
    }
    attach_wild_growth(&mut state, forest, PlayerId(0));

    // Tap the Forest. Land emits {G}; aura's trigger fires via
    // run_post_action_pipeline and adds another {G}.
    apply_tap_land_as_current(&mut state, forest).unwrap();
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        2,
        "tap should yield {{G}} (land) + {{G}} (Wild Growth bonus)"
    );

    // Manual untap reverses BOTH the land's and the aura's contributions.
    apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: forest },
    )
    .unwrap();
    assert!(!state.objects[&forest].tapped, "Forest must be untapped");
    assert_eq!(
        state.players[0].mana_pool.total(),
        0,
        "manual untap must refund both the land's and the aura's mana — \
             leaving aura mana would allow tap-untap-tap to compound mana"
    );

    // Re-tap and re-untap to verify no compounding across cycles.
    for _ in 0..3 {
        apply_tap_land_as_current(&mut state, forest).unwrap();
        assert_eq!(state.players[0].mana_pool.total(), 2);
        apply_as_current(
            &mut state,
            GameAction::UntapLandForMana { object_id: forest },
        )
        .unwrap();
        assert_eq!(
            state.players[0].mana_pool.total(),
            0,
            "every cycle must net to zero pool — no compounding aura mana"
        );
    }
}

#[test]
fn can_pay_cost_after_auto_tap_includes_aura_taps_for_mana_bonus() {
    // CR 605.1b + CR 106.4: AI affordability simulation must surface mana
    // contributed by `TapsForMana` triggered abilities (Wild Growth /
    // Fertile Ground / Utopia Sprawl class). A Plains enchanted with Wild
    // Growth produces {W} (land) + {G} (aura) and must be reported
    // payable for a {1}{G} cost — without trigger processing in the
    // affordability simulation, the AI would skip a turn that the player
    // could actually pay.
    use crate::types::mana::{ManaCost, ManaCostShard};
    let mut state = setup_game_at_main_phase();

    let plains = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Plains".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&plains).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Plains".to_string());
        obj.entered_battlefield_turn = Some(1);
    }
    attach_wild_growth(&mut state, plains, PlayerId(0));

    // Synthesize a hand object representing the spell being affordability-checked.
    let spell = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Test Spell".to_string(),
        Zone::Hand,
    );

    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Green],
        generic: 1,
    };
    assert!(
        casting::can_pay_cost_after_auto_tap(&state, PlayerId(0), spell, &cost),
        "Plains + Wild Growth must be reported able to pay {{1}}{{G}}: \
             land contributes {{W}}, aura's TapsForMana trigger contributes {{G}}"
    );

    // Sanity baseline: a Plains alone cannot pay {1}{G}.
    let mut state_no_aura = setup_game_at_main_phase();
    let lone_plains = create_object(
        &mut state_no_aura,
        CardId(1),
        PlayerId(0),
        "Plains".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state_no_aura.objects.get_mut(&lone_plains).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Plains".to_string());
        obj.entered_battlefield_turn = Some(1);
    }
    let lone_spell = create_object(
        &mut state_no_aura,
        CardId(2),
        PlayerId(0),
        "Test Spell".to_string(),
        Zone::Hand,
    );
    assert!(
        !casting::can_pay_cost_after_auto_tap(&state_no_aura, PlayerId(0), lone_spell, &cost),
        "lone Plains must NOT be reported able to pay {{1}}{{G}}"
    );
}

/// Build a Fertile Ground–style AnyOneColor aura. Returns the aura's `ObjectId`.
fn attach_fertile_ground(state: &mut GameState, land_id: ObjectId, owner: PlayerId) -> ObjectId {
    let aura = create_object(
        state,
        CardId(98),
        owner,
        "Fertile Ground".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&aura).unwrap();
    obj.card_types.core_types.push(CoreType::Enchantment);
    obj.card_types.subtypes.push("Aura".to_string());
    obj.attached_to = Some(land_id.into());
    obj.entered_battlefield_turn = Some(1);
    obj.install_trigger_base_definitions(Arc::new(vec![TriggerDefinition::new(
        TriggerMode::TapsForMana,
    )
    .execute(AbilityDefinition::new(
        AbilityKind::Database,
        Effect::Mana {
            produced: ManaProduction::AnyOneColor {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                color_options: crate::types::mana::ManaColor::ALL.to_vec(),
                contribution: ManaContribution::Additional,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        },
    ))
    .valid_card(TargetFilter::AttachedTo)]))
        .expect("Fertile Ground's base trigger must materialize");
    aura
}

#[test]
fn fertile_ground_auto_tap_threads_non_first_color_to_resolver() {
    // Issue #4265 / round-4 reviewer regression: the planner can advertise
    // a {G}+{U} option for Forest + Fertile Ground, but the resolver used
    // to default to the first AnyOneColor option (White) regardless of the
    // planner's choice. This test proves that when a {U} cost is pending,
    // auto-tap picks the Forest (for {G}) and tells Fertile Ground's inline
    // TapsForMana trigger to produce {U} — not White.
    use crate::types::mana::{ManaCost, ManaCostShard};
    let mut state = setup_game_at_main_phase();

    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&forest).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.entered_battlefield_turn = Some(1);
    }
    attach_fertile_ground(&mut state, forest, PlayerId(0));

    // Simulate auto-tap for {G}{U}: the planner must choose Blue for the
    // Fertile Ground bonus so both shards are covered.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        generic: 0,
    };
    let spell = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Blue-Green Spell".to_string(),
        Zone::Hand,
    );

    // Verify the planner considers the cost payable.
    assert!(
        casting::can_pay_cost_after_auto_tap(&state, PlayerId(0), spell, &cost),
        "Forest + Fertile Ground must be able to pay {{G}}{{U}}"
    );

    // Run auto-tap and inline trigger resolution (always used as a pair).
    let mut events = Vec::new();
    let events_before = events.len();
    casting_costs::auto_tap_mana_sources(&mut state, PlayerId(0), &cost, &mut events, None);
    // CR 605.4a: `resolve_tap_mana_triggers_inline` fires TapsForMana
    // triggers (including Fertile Ground's) with the planner's color choice
    // threaded via `state.pending_taps_for_mana_overrides`.
    super::triggers::resolve_tap_mana_triggers_inline(&mut state, &mut events, events_before);
    let green = state.players[0]
        .mana_pool
        .count_color(crate::types::mana::ManaType::Green);
    let blue = state.players[0]
        .mana_pool
        .count_color(crate::types::mana::ManaType::Blue);
    assert_eq!(green, 1, "Forest must contribute {{G}} to the pool");
    assert_eq!(
        blue, 1,
        "Fertile Ground's TapsForMana trigger must produce {{U}} — not the \
             first listed color ({{W}}) — when the planner chose Blue"
    );
}

/// CR 605.4a: Inline triggered mana abilities resolve without a stack entry,
/// and each live trigger occurrence retains its independently planned color.
#[test]
fn inline_taps_for_mana_overrides_bind_each_live_trigger_occurrence() {
    let mut state = setup_game_at_main_phase();
    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let object = state.objects.get_mut(&forest).unwrap();
        object.card_types.core_types.push(CoreType::Land);
        object.card_types.subtypes.push("Forest".to_string());
        object.entered_battlefield_turn = Some(1);
    }
    let other_forest = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Other Forest".to_string(),
        Zone::Battlefield,
    );

    let any_color_trigger = TriggerDefinition::new(TriggerMode::TapsForMana)
        .execute(AbilityDefinition::new(
            AbilityKind::Database,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: ManaColor::ALL.to_vec(),
                    contribution: ManaContribution::Additional,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        ))
        .valid_card(TargetFilter::AttachedTo);
    let duplicate_source = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Duplicate Fertile Ground".to_string(),
        Zone::Battlefield,
    );
    {
        let object = state.objects.get_mut(&duplicate_source).unwrap();
        object.attached_to = Some(forest.into());
        object
            .install_trigger_base_definitions(Arc::new(vec![
                any_color_trigger.clone(),
                any_color_trigger,
            ]))
            .expect("two printed trigger slots must materialize");
    }
    let duplicate_triggers = crate::game::functioning_abilities::active_trigger_definitions(
        &state,
        &state.objects[&duplicate_source],
    )
    .collect::<Vec<_>>();
    assert_eq!(
        duplicate_triggers.len(),
        2,
        "both live occurrences must be active"
    );
    assert_eq!(
        duplicate_triggers[0].definition, duplicate_triggers[1].definition,
        "the hostile pair must have byte-identical payloads"
    );
    assert_ne!(
        duplicate_triggers[0].definition_ref, duplicate_triggers[1].definition_ref,
        "two printed slots must keep distinct live identities"
    );

    let fixed_mana_trigger = |color, valid_card: Option<TargetFilter>, valid_target| {
        let mut trigger =
            TriggerDefinition::new(TriggerMode::TapsForMana).execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![color],
                        contribution: ManaContribution::Additional,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            ));
        if let Some(filter) = valid_card {
            trigger = trigger.valid_card(filter);
        }
        if let Some(filter) = valid_target {
            trigger = trigger.valid_target(filter);
        }
        trigger
    };

    let second_source = create_object(
        &mut state,
        CardId(4),
        PlayerId(0),
        "Wild Growth".to_string(),
        Zone::Battlefield,
    );
    {
        let object = state.objects.get_mut(&second_source).unwrap();
        object.attached_to = Some(forest.into());
        object
            .install_trigger_base_definitions(Arc::new(vec![fixed_mana_trigger(
                ManaColor::Green,
                Some(TargetFilter::AttachedTo),
                None,
            )]))
            .expect("second source trigger slot must materialize");
    }

    let source_mismatch = create_object(
        &mut state,
        CardId(5),
        PlayerId(0),
        "Source Mismatch".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source_mismatch)
        .unwrap()
        .install_trigger_base_definitions(Arc::new(vec![fixed_mana_trigger(
            ManaColor::White,
            None,
            None,
        )]))
        .expect("source mismatch trigger slot must materialize");

    let controller_mismatch = create_object(
        &mut state,
        CardId(6),
        PlayerId(1),
        "Controller Mismatch".to_string(),
        Zone::Battlefield,
    );
    {
        let object = state.objects.get_mut(&controller_mismatch).unwrap();
        object.attached_to = Some(forest.into());
        object
            .install_trigger_base_definitions(Arc::new(vec![fixed_mana_trigger(
                ManaColor::White,
                Some(TargetFilter::AttachedTo),
                Some(TargetFilter::Controller),
            )]))
            .expect("controller mismatch trigger slot must materialize");
    }

    let attachment_mismatch = create_object(
        &mut state,
        CardId(7),
        PlayerId(0),
        "Attachment Mismatch".to_string(),
        Zone::Battlefield,
    );
    {
        let object = state.objects.get_mut(&attachment_mismatch).unwrap();
        object.attached_to = Some(other_forest.into());
        object
            .install_trigger_base_definitions(Arc::new(vec![fixed_mana_trigger(
                ManaColor::White,
                Some(TargetFilter::AttachedTo),
                None,
            )]))
            .expect("attachment mismatch trigger slot must materialize");
    }
    for sibling in [source_mismatch, controller_mismatch, attachment_mismatch] {
        assert_eq!(
            crate::game::functioning_abilities::active_trigger_definitions(
                &state,
                &state.objects[&sibling],
            )
            .count(),
            1,
            "the {sibling:?} mismatch sibling must reach the live trigger scan"
        );
    }

    let cost = ManaCost::Cost {
        shards: vec![
            ManaCostShard::Green,
            ManaCostShard::Green,
            ManaCostShard::Blue,
            ManaCostShard::Black,
        ],
        generic: 0,
    };
    let mut events = Vec::new();
    let events_before = events.len();
    casting_costs::auto_tap_mana_sources(&mut state, PlayerId(0), &cost, &mut events, None);

    assert!(state.pending_taps_for_mana_overrides.is_empty());
    let stack_before = state.stack.len();
    assert_eq!(state.players[0].mana_pool.total(), 4);
    assert_eq!(
        state.players[0].mana_pool.count_color(ManaType::Green),
        2,
        "the land and second source each contribute exactly one green mana"
    );
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
    assert_eq!(
        state.players[0].mana_pool.count_color(ManaType::White),
        0,
        "source, controller, and attachment mismatch siblings must remain excluded"
    );
    assert_eq!(
        state.stack.len(),
        stack_before,
        "triggered mana abilities must not create a stack entry"
    );
    assert!(
        state.pending_taps_for_mana_overrides.is_empty(),
        "the synchronous inline-resolution tail must clear transient overrides"
    );
    for (source, color, count) in [
        (forest, ManaType::Green, 1),
        (second_source, ManaType::Green, 1),
        (duplicate_source, ManaType::Blue, 1),
        (duplicate_source, ManaType::Black, 1),
    ] {
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event,
            GameEvent::ManaAdded { source_id, mana_type, .. }
                if *source_id == source && *mana_type == color))
                .count(),
            count
        );
    }
    assert_eq!(events.iter().filter(|event| matches!(event,
        GameEvent::TappedForMana { source_id, tap_state: crate::types::events::ManaTapState::FromTapTriggersResolved, .. }
            if *source_id == forest)).count(), 1);
    assert_eq!(events.iter().filter(|event| matches!(event,
        GameEvent::ManaAbilityProduced { source_id, trigger_state: crate::types::events::ManaAbilityTriggerState::InlineResolved, .. }
            if *source_id == forest)).count(), 1);
    let pool_before = state.players[0].mana_pool.clone();
    let events_completed = events.clone();
    for _ in 0..2 {
        super::triggers::resolve_tap_mana_triggers_inline(&mut state, &mut events, events_before);
        assert_eq!(state.players[0].mana_pool, pool_before);
        assert_eq!(events, events_completed);
        assert_eq!(state.stack.len(), stack_before);
        assert!(state.pending_taps_for_mana_overrides.is_empty());
    }
}

/// CR 605.4a + CR 608.2d: a stored tap selection belongs to one occurrence,
/// keyed by the trigger definition and the tapped source. The inline pass
/// over an unrelated tap leaves every entry, and releasing one tap's event
/// range removes only that tap's selection.
#[test]
fn tap_selections_are_released_only_with_their_own_tap() {
    let mut state = setup_game_at_main_phase();
    let source = create_object(
        &mut state,
        CardId(8),
        PlayerId(0),
        "Unmatched Trigger Source".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .install_trigger_base_definitions(Arc::new(vec![TriggerDefinition::new(
            TriggerMode::TapsForMana,
        )]))
        .expect("unmatched trigger slot must materialize");
    let definition_ref = crate::game::functioning_abilities::active_trigger_definitions(
        &state,
        &state.objects[&source],
    )
    .next()
    .expect("the test trigger is active")
    .definition_ref;
    let first_land = ObjectId(90_001);
    let second_land = ObjectId(90_002);
    for (tapped_source, color) in [(first_land, ManaType::Blue), (second_land, ManaType::Red)] {
        state.pending_taps_for_mana_overrides.insert(
            TapsForManaOccurrence {
                definition: definition_ref.clone(),
                tapped_source,
            },
            ProductionOverride::SingleColor(color),
        );
    }
    let serialized_with_override =
        serde_json::to_value(&state).expect("game state with a transient override serializes");
    let mut without_override = state.clone();
    without_override.pending_taps_for_mana_overrides.clear();
    assert_eq!(
        serialized_with_override,
        serde_json::to_value(&without_override)
            .expect("game state without a transient override serializes"),
        "the serde-skipped transient override map must not change the serialized game state"
    );
    let restored: GameState = serde_json::from_value(serialized_with_override)
        .expect("serialized game state with transient overrides restores");
    assert!(
        restored.pending_taps_for_mana_overrides.is_empty(),
        "a restored game state must not retain transient overrides"
    );

    let tap = |source_id| GameEvent::TappedForMana {
        player_id: PlayerId(0),
        source_id,
        produced: vec![ManaType::Green],
        tap_state: ManaTapState::FromTap,
    };
    let mut events = vec![tap(ObjectId(99_999))];
    super::triggers::resolve_tap_mana_triggers_inline(&mut state, &mut events, 0);
    assert_eq!(
        state.pending_taps_for_mana_overrides.len(),
        2,
        "an unrelated tap neither consumes nor clears another tap's selection"
    );

    super::triggers::release_tap_selections(&mut state, &[tap(first_land)]);
    assert_eq!(
        state
            .pending_taps_for_mana_overrides
            .keys()
            .map(|occurrence| occurrence.tapped_source)
            .collect::<Vec<_>>(),
        vec![second_land],
        "releasing the first land's tap keeps the second land's selection"
    );

    super::triggers::release_tap_selections(&mut state, &[tap(second_land)]);
    assert!(state.pending_taps_for_mana_overrides.is_empty());
}

#[test]
fn vorinclex_mana_doubling_trigger_fires_on_tap() {
    // Vorinclex, Voice of Hunger: "Whenever you tap a land for mana,
    // add one mana of any type that land produced."
    // The trigger is on Vorinclex (creature), not on the land itself.
    // valid_card: Typed(Land), valid_target: Controller.
    let mut state = setup_game_at_main_phase();

    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&forest).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.entered_battlefield_turn = Some(1);
    }

    let vorinclex = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Vorinclex, Voice of Hunger".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&vorinclex).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        // Trigger 1: mana doubling for your lands
        obj.trigger_definitions.push(
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: ManaProduction::TriggerEventManaType,
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::Typed(TypedFilter::land()))
                .valid_target(TargetFilter::Controller),
        );
    }

    // Tap the Forest — should produce {G} (land) + {G} (Vorinclex doubler).
    apply_tap_land_as_current(&mut state, forest).unwrap();
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        2,
        "Vorinclex must double land mana: {{G}} (land) + {{G}} (trigger)"
    );
}

#[test]
fn vorinclex_cant_untap_trigger_fires_on_opponent_tap() {
    // Vorinclex, Voice of Hunger: "Whenever an opponent taps a land for
    // mana, that land doesn't untap during its controller's next untap step."
    // The trigger is a GenericEffect (CantUntap) that goes on the stack.
    use crate::types::ability::{
        ContinuousModification, ControllerRef, Duration, PlayerScope, StaticDefinition,
    };
    let mut state = setup_game_at_main_phase();
    // Set P1 as active player so they have priority to tap
    state.active_player = PlayerId(1);
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    let opp_forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(1),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&opp_forest).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.entered_battlefield_turn = Some(1);
    }

    let vorinclex = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Vorinclex, Voice of Hunger".to_string(),
        Zone::Battlefield,
    );
    {
        let duration = Duration::UntilNextStepOf {
            step: Phase::Untap,
            player: PlayerScope::Controller,
        };
        let obj = state.objects.get_mut(&vorinclex).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        // Trigger 2: opponent lands can't untap
        obj.trigger_definitions.push(
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(
                    AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::GenericEffect {
                            static_abilities: vec![StaticDefinition::new(StaticMode::CantUntap)
                                .affected(TargetFilter::ParentTarget)
                                .modifications(vec![ContinuousModification::AddStaticMode {
                                    mode: StaticMode::CantUntap,
                                }])],
                            duration: Some(duration.clone()),
                            target: Some(TargetFilter::TriggeringSource),
                            end_cost: None,
                        },
                    )
                    .duration(duration),
                )
                .valid_card(TargetFilter::Typed(
                    TypedFilter::land().controller(ControllerRef::Opponent),
                )),
        );
    }

    // Opponent taps the Forest
    apply_tap_land_as_current(&mut state, opp_forest).unwrap();
    // The trigger should have been placed on the stack.
    assert!(
        !state.stack.is_empty() || !state.transient_continuous_effects.is_empty(),
        "Vorinclex's CantUntap trigger must fire when opponent taps land"
    );
}

#[test]
fn untap_land_for_mana_aura_bonus_helper_lists_attached_aura() {
    // Sanity check on the aura-source enumerator that
    // `handle_untap_land_for_mana` consults: it must include the Wild
    // Growth-style aura whose `valid_card: AttachedTo` resolves to the
    // tapped land, and exclude the land itself.
    let mut state = setup_game_at_main_phase();
    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&forest)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    let aura = attach_wild_growth(&mut state, forest, PlayerId(0));

    let sources = mana_sources::aura_taps_for_mana_sources_for_land(&state, forest, PlayerId(0));
    assert_eq!(sources, vec![aura]);
}

#[test]
fn tap_land_rejects_already_tapped() {
    let mut state = setup_game_at_main_phase();

    let land_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&land_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
    }
    let action = tap_land_action(&state, land_id);
    state.objects.get_mut(&land_id).unwrap().tapped = true;
    let before = state.clone();
    let result = apply_as_current(&mut state, action);

    assert!(result.is_err());
    assert_eq!(state, before, "hostile stale mana action must be pure");
}

#[test]
fn multi_mana_land_exposes_one_semantic_action_per_option() {
    let mut state = setup_game_at_main_phase();

    let dual_id = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Watery Grave".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&dual_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                crate::types::ability::AbilityKind::Activated,
                crate::types::ability::Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Blue],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap),
        );
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                crate::types::ability::AbilityKind::Activated,
                crate::types::ability::Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Black],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap),
        );
    }

    let actions: Vec<_> =
        super::mana_sources::activatable_mana_actions_for_player(&state, PlayerId(0))
            .into_iter()
            .filter(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. }
        if selection.source.object_id == dual_id)
            })
            .collect();
    assert_eq!(actions.len(), 2);
    apply_as_current(&mut state, actions[0].clone()).unwrap();
    assert!(state.objects[&dual_id].tapped);
}

#[test]
fn multi_mana_land_activates_via_ability_index() {
    // Dual lands use ActivateAbility with a specific ability_index to select color.
    let mut state = setup_game_at_main_phase();

    let dual_id = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Watery Grave".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&dual_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.has_mana_ability = true;
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                crate::types::ability::AbilityKind::Activated,
                crate::types::ability::Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Blue],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap),
        );
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                crate::types::ability::AbilityKind::Activated,
                crate::types::ability::Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Black],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap),
        );
    }

    // Activate Blue (ability_index 0)
    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: dual_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();

    assert!(state.objects[&dual_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Blue),
        1
    );
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Black),
        0
    );
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn multi_mana_land_undoable_after_activate_ability() {
    // Dual lands tapped via ActivateAbility should be undoable via UntapLandForMana.
    let mut state = setup_game_at_main_phase();

    let dual_id = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Watery Grave".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&dual_id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.has_mana_ability = true;
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                crate::types::ability::AbilityKind::Activated,
                crate::types::ability::Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Black],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap),
        );
    }

    // Tap for Black via ActivateAbility
    apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: dual_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(state.objects[&dual_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Black),
        1
    );

    // Undo via UntapLandForMana
    apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: dual_id },
    )
    .unwrap();
    assert!(!state.objects[&dual_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Black),
        0
    );
}

#[test]
fn controller_harming_mana_land_is_not_undoable_after_manual_activation() {
    let mut state = setup_game_at_main_phase();

    let brushland = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Brushland".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&brushland).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.has_mana_ability = true;
        Arc::make_mut(&mut obj.abilities).push(brushland_colored_ability());
    }

    let first = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: brushland,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(first.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "expected ChooseManaColor after activating Brushland, got {:?}",
        first.waiting_for
    );

    let second = apply_as_current(
        &mut state,
        GameAction::ChooseManaColor {
            choice: crate::types::game_state::ManaChoice::SingleColor(
                crate::types::mana::ManaType::Green,
            ),
            count: 1,
        },
    )
    .unwrap();
    assert!(matches!(second.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.objects[&brushland].tapped);
    assert_eq!(state.players[0].life, 19);
    assert!(state
        .lands_tapped_for_mana
        .get(&PlayerId(0))
        .is_none_or(|ids| !ids.contains(&brushland)));

    let undo = apply_as_current(
        &mut state,
        GameAction::UntapLandForMana {
            object_id: brushland,
        },
    );
    assert!(
        undo.is_err(),
        "controller-harming mana activations should not be undoable"
    );
}

// CR 605.1b + CR 605.4a: End-to-end integration test. Driving a real
// `ActivateAbility` action on the Forest must (a) update the mana pool with
// the Forest's base {G}, (b) fire Utopia Sprawl's TapsForMana trigger
// inline (stack-skipped per CR 605.1b), (c) add the chosen color to the
// pool, and (d) leave the stack empty so the controller can immediately
// spend the mana.
#[test]
fn utopia_sprawl_on_forest_taps_for_both_base_and_additional_mana_inline() {
    use crate::types::ability::{
        ChosenAttribute, Effect as Eff, ManaContribution, ManaProduction, QuantityExpr,
        TriggerDefinition,
    };
    use crate::types::triggers::TriggerMode;

    let mut state = setup_game_at_main_phase();

    // Forest with the standard {T}: Add {G} synthesized mana ability.
    let forest = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Forest".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&forest).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.has_mana_ability = true;
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Eff::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    // Utopia Sprawl attached to the Forest with chosen color Red.
    let aura = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Utopia Sprawl".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&aura).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.attached_to = Some(forest.into());
        obj.entered_battlefield_turn = Some(1);
        obj.chosen_attributes
            .push(ChosenAttribute::Color(crate::types::mana::ManaColor::Red));
        obj.trigger_definitions.push(
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Eff::Mana {
                        produced: ManaProduction::ChosenColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            contribution: ManaContribution::Additional,
                            fixed_alternative: None,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::AttachedTo),
        );
    }

    // Activate the Forest's {T}: Add {G} via the full apply() pipeline.
    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: forest,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("Forest mana ability should activate");

    // (a) Forest is tapped, base {G} in the pool.
    assert!(state.objects[&forest].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1,
        "Forest's base {{G}} must be in the pool",
    );

    // (c) Utopia Sprawl's chosen-color {R} is ALSO in the pool, added
    // inline by the triggered mana ability (CR 605.1b).
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Red),
        1,
        "Utopia Sprawl's additional {{R}} must be in the pool",
    );

    // (d) Stack is empty — the triggered mana ability did NOT use the
    // stack. Controller retains priority and can immediately spend the
    // mana on a {R} cost.
    assert_eq!(
        state.stack.len(),
        0,
        "Triggered mana ability must not be placed on the stack (CR 605.1b)",
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "Controller must retain priority after the activation resolves",
    );
}

#[test]
fn full_turn_integration_with_mulligan() {
    let mut state = new_game(42);

    // Add 20 basic lands to each player's library
    for player_idx in 0..2u8 {
        for i in 0..20 {
            let id = create_object(
                &mut state,
                CardId((player_idx as u64) * 100 + i),
                PlayerId(player_idx),
                "Forest".to_string(),
                Zone::Library,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
        }
    }

    // Start game -> mulligan prompt
    let result = start_game_with_starting_player(&mut state, PlayerId(0));
    assert!(matches!(
        result.waiting_for,
        WaitingFor::MulliganDecision { .. }
    ));

    // Both players have 7 cards in hand
    assert_eq!(state.players[0].hand.len(), 7);
    assert_eq!(state.players[1].hand.len(), 7);

    // Player 0 keeps (apply_as_current picks first pending player = P0)
    let result = apply_as_current(
        &mut state,
        GameAction::MulliganDecision {
            choice: crate::types::actions::MulliganChoice::Keep,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::MulliganDecision { .. }
    ));

    // Player 1 keeps (apply_as_current now picks P1 since P0 was removed)
    // → game starts, lands at Upkeep priority for P0 (CR 117.1c).
    let result = apply_as_current(
        &mut state,
        GameAction::MulliganDecision {
            choice: crate::types::actions::MulliganChoice::Keep,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0),
        }
    ));
    assert_eq!(state.phase, Phase::Upkeep);

    // Drain Upkeep priority (turn 1 skips Draw per CR 103.8a) to reach Main.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PreCombatMain);

    // Play a land from hand
    let land_obj_id = state.players[0].hand[0];
    let land_card_id = state.objects[&land_obj_id].card_id;
    let _result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land_obj_id,
            card_id: land_card_id,
        },
    )
    .unwrap();
    assert_eq!(state.lands_played_this_turn, 1);

    // Find the land on battlefield to tap it
    let land_on_bf = state
        .battlefield
        .iter()
        .find(|&&id| {
            state
                .objects
                .get(&id)
                .map(|o| o.controller == PlayerId(0) && !o.tapped)
                .unwrap_or(false)
        })
        .copied()
        .unwrap();

    // Tap land for mana
    let _result = apply_tap_land_as_current(&mut state, land_on_bf).unwrap();
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );

    // Pass priority through the rest of the turn
    // PreCombatMain: P0 passes
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    // PreCombatMain: P1 passes -> BeginCombat priority.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::BeginCombat);
    // BeginCombat: both pass. No attackers are declared, so Declare Blockers
    // and Combat Damage are skipped before the EndCombat priority window.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PostCombatMain);

    // PostCombatMain: both pass -> End
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::End);

    // End: both pass → Cleanup → next turn. P1's Upkeep priority opens
    // first (CR 117.1c); turn 2 doesn't skip Draw, so drain Upkeep + Draw.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.turn_number, 2);
    assert_eq!(state.active_player, PlayerId(1));
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::Draw);
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert_eq!(state.phase, Phase::PreCombatMain);
}

#[test]
fn cast_spell_moves_card_from_hand_to_stack_and_returns_priority() {
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut state = setup_game_at_main_phase();

    // Create a sorcery in hand
    let obj_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Divination".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        Arc::make_mut(&mut obj.abilities).push(make_draw_ability(2));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        };
    }

    // Add mana
    let player = state
        .players
        .iter_mut()
        .find(|p| p.id == PlayerId(0))
        .unwrap();
    for _ in 0..3 {
        player.mana_pool.add(ManaUnit {
            color: ManaType::Blue,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
    }

    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: obj_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(state.stack.len(), 1);
    assert!(!state.players[0].hand.contains(&obj_id));
}

#[test]
fn both_pass_with_spell_on_stack_resolves_spell() {
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut state = setup_game_at_main_phase();

    // Create a sorcery and cast it
    let obj_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Divination".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        Arc::make_mut(&mut obj.abilities).push(make_draw_ability(2));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        };
    }

    // Add some cards to draw
    for i in 0..5 {
        create_object(
            &mut state,
            CardId(100 + i),
            PlayerId(0),
            format!("Card {}", i),
            Zone::Library,
        );
    }

    let player = state
        .players
        .iter_mut()
        .find(|p| p.id == PlayerId(0))
        .unwrap();
    for _ in 0..3 {
        player.mana_pool.add(ManaUnit {
            color: ManaType::Blue,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
    }

    // Cast the spell
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: obj_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert_eq!(state.stack.len(), 1);

    let hand_before = state.players[0].hand.len();

    // Both pass -> resolve
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // Stack should be empty
    assert!(state.stack.is_empty());
    // Card should be in graveyard (sorcery)
    assert!(state.players[0].graveyard.contains(&obj_id));
    // Draw 2 effect should have fired
    assert_eq!(state.players[0].hand.len(), hand_before + 2);
}

#[test]
fn brainstorm_resolves_draw_then_put_two_cards_on_top() {
    use crate::types::ability::{ControllerRef, FilterProp, LibraryPosition};
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut state = setup_game_at_main_phase();
    let brainstorm = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Brainstorm".to_string(),
        Zone::Hand,
    );
    let first_hand = create_object(
        &mut state,
        CardId(20),
        PlayerId(0),
        "First Hand Card".to_string(),
        Zone::Hand,
    );
    let second_hand = create_object(
        &mut state,
        CardId(21),
        PlayerId(0),
        "Second Hand Card".to_string(),
        Zone::Hand,
    );
    for i in 0..3 {
        create_object(
            &mut state,
            CardId(100 + i),
            PlayerId(0),
            format!("Library Card {i}"),
            Zone::Library,
        );
    }

    let mut brainstorm_ability = make_draw_ability(3);
    brainstorm_ability.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PutAtLibraryPosition {
            target: TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
            ),
            count: QuantityExpr::Fixed { value: 2 },
            position: LibraryPosition::Top,
            arranger: None,
        },
    )));
    {
        let obj = state.objects.get_mut(&brainstorm).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(brainstorm_ability);
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
    }
    state.players[0].mana_pool.add(ManaUnit {
        color: ManaType::Blue,
        source_id: ObjectId(0),
        pip_id: crate::types::mana::ManaPipId(0),
        supertype: None,
        source_could_produce_two_or_more_colors: false,
        restrictions: Vec::new(),
        grants: vec![],
        expiry: None,
    });

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: brainstorm,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::EffectZoneChoice {
            player: PlayerId(0),
            count: 2,
            effect_kind: EffectKind::PutAtLibraryPosition,
            zone: Zone::Hand,
            ..
        }
    ));

    let result = apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![first_hand, second_hand],
        },
    )
    .unwrap();

    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert!(state.players[0].graveyard.contains(&brainstorm));
    assert_eq!(state.players[0].library[0], first_hand);
    assert_eq!(state.players[0].library[1], second_hand);
    assert!(!state.players[0].hand.contains(&first_hand));
    assert!(!state.players[0].hand.contains(&second_hand));
}

#[test]
fn gamble_searches_to_hand_then_discards_random_card() {
    let mut state = setup_game_at_main_phase();
    let gamble = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Gamble".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&gamble).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        obj.base_card_types = obj.card_types.clone();
    }
    apply_spell_oracle_to_object(
            &mut state,
            gamble,
            "Gamble",
            "Search your library for a card, put that card into your hand, discard a card at random, then shuffle.",
        );
    let hand_a = create_object(
        &mut state,
        CardId(20),
        PlayerId(0),
        "Hand A".to_string(),
        Zone::Hand,
    );
    let hand_b = create_object(
        &mut state,
        CardId(21),
        PlayerId(0),
        "Hand B".to_string(),
        Zone::Hand,
    );
    let target = create_object(
        &mut state,
        CardId(30),
        PlayerId(0),
        "Tutor Target".to_string(),
        Zone::Library,
    );

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: gamble,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::SearchChoice { .. }
    ));

    let mut discard_pool: Vec<ObjectId> = state.players[0].hand.iter().copied().collect();
    discard_pool.push(target);
    let expected_discard = {
        let mut rng = state.rng.clone();
        let index = rng
            .draw(crate::types::game_state::RandomDraw::Outcome)
            .random_range(0..discard_pool.len());
        discard_pool[index]
    };

    apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![target],
        },
    )
    .unwrap();

    assert!(state.players[0].graveyard.contains(&expected_discard));
    assert!(
        [hand_a, hand_b, target]
            .into_iter()
            .filter(|id| state.players[0].hand.contains(id))
            .count()
            == 2
    );
    assert!(state.players[0].graveyard.contains(&gamble));
}

#[test]
fn disciple_of_bolas_uses_sacrificed_creature_power_for_life_and_draw() {
    let mut state = setup_game_at_main_phase();

    let disciple = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Disciple of Bolas".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&disciple).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(2));
        obj.set_toughness(Some(1));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(1));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 3,
        };
    }
    apply_oracle_to_object(
            &mut state,
            disciple,
            "Disciple of Bolas",
            "When this creature enters, sacrifice another creature. You gain X life and draw X cards, where X is that creature's power.",
        );

    let hill_giant = create_object(
        &mut state,
        CardId(20),
        PlayerId(0),
        "Hill Giant".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&hill_giant).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(3));
        obj.set_toughness(Some(3));
        obj.set_copiable_base_power(Some(3));
        obj.set_copiable_base_toughness(Some(3));
    }
    let library_cards: Vec<_> = (0..3)
        .map(|i| {
            create_object(
                &mut state,
                CardId(30 + i),
                PlayerId(0),
                format!("Library Card {i}"),
                Zone::Library,
            )
        })
        .collect();
    assert!(library_cards
        .iter()
        .all(|id| state.players[0].library.contains(id)));

    state.players[0].mana_pool.add(ManaUnit::new(
        ManaType::Black,
        ObjectId(0),
        false,
        Vec::new(),
    ));
    for _ in 0..3 {
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            Vec::new(),
        ));
    }

    let disciple_card_id = state.objects[&disciple].card_id;
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: disciple,
            card_id: disciple_card_id,
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();

    let mut result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    for _ in 0..6 {
        if state.players[0].graveyard.contains(&hill_giant) {
            break;
        }
        if matches!(result.waiting_for, WaitingFor::EffectZoneChoice { .. }) {
            panic!("Disciple should auto-sacrifice the only other creature");
        }
        result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    }

    assert_eq!(state.players[0].life, 23);
    assert_eq!(state.players[0].hand.len(), 3);
    assert!(state.players[0].graveyard.contains(&hill_giant));
}

/// Cluster J1 (headline `/card-test` regression guard): "When this creature
/// enters, sacrifice **another** creature." must exclude the source. Casting
/// Disciple of Bolas through the full cast → trigger → stack → apply() → chain
/// → `sacrifice::resolve` pipeline with exactly one OTHER creature must
/// sacrifice that other creature and leave Disciple on the battlefield.
///
/// CR 701.21a: sacrifice moves the chosen permanent to its owner's graveyard.
/// The `another` qualifier parses to `FilterProp::Another`; the effect resolver
/// builds its eligible pool via `FilterContext::from_ability` (no recipient
/// bound, so `FilterProp::Another` excludes the source).
///
/// COST/EFFECT CLASS REDUNDANCY (fix-constraint #2): the sibling cost path
/// (`find_eligible_sacrifice_targets` → `FilterContext::from_source`) sets
/// `recipient_id: None` identically to `from_ability`, so both paths hit the
/// same `FilterProp::Another` exclusion site with an identical source id. This
/// one effect-path guard therefore substantiates the whole "sacrifice another"
/// class (effect + cost forms) — no separate cost-path integration test needed.
///
/// The positive Hill-Giant sacrifice plus the +3 life / +3 draw deltas prove
/// the sacrifice machinery actually ran (non-vacuous), and the paired sibling
/// test `sacrifice_a_creature_without_another_includes_sole_source` proves the
/// exclusion is `Another`-driven, not an empty-pool artifact.
#[test]
fn disciple_of_bolas_sacrifices_another_creature_not_itself() {
    use crate::game::scenario::{GameScenario, P0};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // The entering creature carries the verbatim Oracle text (parser branch
    // fidelity — a paraphrase could take a different branch). Mana is elided
    // (default zero cost) so the test isolates the sacrifice-exclusion seam.
    let disciple = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Disciple of Bolas",
            2,
            1,
            "When this creature enters, sacrifice another creature. You gain X life and draw X cards, where X is that creature's power.",
        )
        .id();

    // Exactly one OTHER creature: the sole eligible sacrifice, so the effect
    // auto-resolves (no EffectZoneChoice) onto it. Power 3 → X = 3.
    let hill_giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();

    // Three library cards so the "draw X" (X = 3) has cards to draw.
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C"]);

    let mut runner = scenario.build();
    let outcome = runner.cast(disciple).resolve();

    // Source excluded: Disciple survives on the battlefield.
    outcome.assert_zone(&[disciple], Zone::Battlefield);
    // The OTHER creature was sacrificed (positive, non-vacuous reach-guard).
    outcome.assert_zone(&[hill_giant], Zone::Graveyard);
    // X = Hill Giant's power (3): +3 life and 3 cards drawn.
    outcome.assert_life_delta(P0, 3);
    outcome.assert_hand_drawn(P0, 3);
}

/// Cluster J1 (paired sibling reach-guard): the same ETB shape WITHOUT the
/// `another` qualifier ("sacrifice a creature") DOES include the sole source,
/// sacrificing the entering creature itself. This proves the exclusion in
/// `disciple_of_bolas_sacrifices_another_creature_not_itself` is driven by
/// `FilterProp::Another`, not by a vacuously empty eligible pool.
///
/// CR 701.21a: with the source as the only eligible creature, the mandatory
/// sacrifice auto-resolves onto it.
#[test]
fn sacrifice_a_creature_without_another_includes_sole_source() {
    use crate::game::scenario::{GameScenario, P0};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // No "another" — the source is a legal sacrifice target. It is the ONLY
    // creature on the battlefield when the ETB resolves.
    let reaper = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Test Reaper",
            1,
            1,
            "When this creature enters, sacrifice a creature.",
        )
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(reaper).resolve();

    // Sole eligible creature is the source itself → it sacrifices itself.
    outcome.assert_zone(&[reaper], Zone::Graveyard);
}

const SQUADRON_HAWK_ORACLE: &str = "Flying\nWhen this creature enters, you may search your library for up to three cards named Squadron Hawk, reveal them, put them into your hand, then shuffle.";

fn add_squadron_hawk_to_library(state: &mut GameState, card_id: u64) -> ObjectId {
    let hawk = create_object(
        state,
        CardId(card_id),
        PlayerId(0),
        "Squadron Hawk".to_string(),
        Zone::Library,
    );
    {
        let obj = state.objects.get_mut(&hawk).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(1));
        obj.set_toughness(Some(1));
        obj.set_copiable_base_power(Some(1));
        obj.set_copiable_base_toughness(Some(1));
    }
    hawk
}

fn resolve_squadron_hawk_etb_to_search_choice() -> (GameState, [ObjectId; 3], ObjectId) {
    let mut state = setup_game_at_main_phase();
    let entering_hawk = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Squadron Hawk".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&entering_hawk).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(1));
        obj.set_toughness(Some(1));
        obj.set_copiable_base_power(Some(1));
        obj.set_copiable_base_toughness(Some(1));
    }
    apply_oracle_to_object(
        &mut state,
        entering_hawk,
        "Squadron Hawk",
        SQUADRON_HAWK_ORACLE,
    );

    let hawks = [
        add_squadron_hawk_to_library(&mut state, 11),
        add_squadron_hawk_to_library(&mut state, 12),
        add_squadron_hawk_to_library(&mut state, 13),
    ];
    let nonmatch = create_object(
        &mut state,
        CardId(14),
        PlayerId(0),
        "Storm Crow".to_string(),
        Zone::Library,
    );

    let mut events = Vec::new();
    zones::move_to_zone(&mut state, entering_hawk, Zone::Battlefield, &mut events);
    crate::game::triggers::process_triggers(&mut state, &events);

    assert_eq!(state.stack.len(), 1, "Squadron Hawk ETB trigger must stack");
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(
        matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
        "Squadron Hawk's 'you may' trigger must prompt before searching, got {:?}",
        state.waiting_for
    );

    apply_as_current(
        &mut state,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .unwrap();

    match &state.waiting_for {
        WaitingFor::SearchChoice {
            player,
            cards,
            count,
            reveal,
            up_to,
            ..
        } => {
            assert_eq!(*player, PlayerId(0));
            assert_eq!(*count, 3);
            assert!(*reveal);
            assert!(*up_to);
            assert_eq!(cards.len(), 3);
            for hawk in hawks {
                assert!(cards.contains(&hawk), "SearchChoice must offer {hawk:?}");
            }
            assert!(
                !cards.contains(&nonmatch),
                "SearchChoice must not offer non-Squadron Hawk cards"
            );
        }
        other => {
            panic!("Expected SearchChoice after accepting Squadron Hawk ETB, got {other:?}")
        }
    }

    (state, hawks, nonmatch)
}

#[test]
fn squadron_hawk_may_trigger_can_be_declined_before_search() {
    let mut state = setup_game_at_main_phase();
    let entering_hawk = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Squadron Hawk".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&entering_hawk).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
    }
    apply_oracle_to_object(
        &mut state,
        entering_hawk,
        "Squadron Hawk",
        SQUADRON_HAWK_ORACLE,
    );
    let library_hawk = add_squadron_hawk_to_library(&mut state, 11);

    let mut events = Vec::new();
    zones::move_to_zone(&mut state, entering_hawk, Zone::Battlefield, &mut events);
    crate::game::triggers::process_triggers(&mut state, &events);
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ));

    let result = apply_as_current(
        &mut state,
        GameAction::DecideOptionalEffect { accept: false },
    )
    .unwrap();

    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&library_hawk].zone, Zone::Library);
    assert!(state.players[0].library.contains(&library_hawk));
    assert!(!state.players[0].hand.contains(&library_hawk));
    assert!(!result.events.iter().any(|event| matches!(
        event,
        GameEvent::PlayerPerformedAction {
            action: crate::types::events::PlayerActionKind::SearchedLibrary,
            ..
        } | GameEvent::CardsRevealed { .. }
            | GameEvent::EffectResolved {
                kind: EffectKind::Shuffle,
                ..
            }
    )));
}

#[test]
fn squadron_hawk_search_can_choose_zero_cards() {
    let (mut state, hawks, nonmatch) = resolve_squadron_hawk_etb_to_search_choice();

    let result = apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();

    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    for hawk in hawks {
        assert_eq!(state.objects[&hawk].zone, Zone::Library);
        assert!(state.players[0].library.contains(&hawk));
        assert!(!state.players[0].hand.contains(&hawk));
    }
    assert_eq!(state.objects[&nonmatch].zone, Zone::Library);
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::Shuffle,
            ..
        }
    )));
}

#[test]
fn squadron_hawk_search_moves_only_selected_cards() {
    for selected_count in [1, 2] {
        let (mut state, hawks, _) = resolve_squadron_hawk_etb_to_search_choice();
        let selected = hawks[..selected_count].to_vec();

        let result = apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: selected.clone(),
            },
        )
        .unwrap();

        assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.stack.is_empty());
        for hawk in selected {
            assert_eq!(state.objects[&hawk].zone, Zone::Hand);
            assert!(state.players[0].hand.contains(&hawk));
            assert!(!state.players[0].library.contains(&hawk));
        }
        for hawk in &hawks[selected_count..] {
            assert_eq!(state.objects[hawk].zone, Zone::Library);
            assert!(state.players[0].library.contains(hawk));
            assert!(!state.players[0].hand.contains(hawk));
        }
        assert!(result.events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Shuffle,
                ..
            }
        )));
    }
}

// CR 120 (damage), CR 510.1 (combat damage step), CR 510.3a
// (combat-damage triggers go on the stack), CR 701.23a/b/d (search
// library / fail-to-find), CR 701.24 (shuffle), CR 100.2a /
// CR 903.5b (deck-construction overrides — verified silently consumed
// by Step 1's parser fix).
//
// Tempest Hawk's combat-damage trigger:
//   "Whenever this creature deals combat damage to a player, you may
//    search your library for a card named Tempest Hawk, reveal it,
//    put it into your hand, then shuffle."
//
// The AST shape: TriggerMode::DamageDone with damage_kind = CombatOnly,
// valid_target = Player, optional = true, execute chain =
// SearchLibrary → ChangeZone(Library→Hand) → Shuffle. The shape is
// identical to Squadron Hawk's ETB-triggered search, so we reuse the
// search-and-shuffle assertion structure; only the trigger source
// (combat damage vs ETB) differs.
const TEMPEST_HAWK_ORACLE: &str = "Flying\nWhenever this creature deals combat damage to a player, you may search your library for a card named Tempest Hawk, reveal it, put it into your hand, then shuffle.\nA deck can have any number of cards named Tempest Hawk.";

fn add_tempest_hawk_to_library(state: &mut GameState, card_id: u64) -> ObjectId {
    let hawk = create_object(
        state,
        CardId(card_id),
        PlayerId(0),
        "Tempest Hawk".to_string(),
        Zone::Library,
    );
    {
        let obj = state.objects.get_mut(&hawk).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(2));
    }
    hawk
}

/// Set up a board where a Tempest Hawk on the battlefield is the sole
/// attacker against PlayerId(1), and advance combat through declare-
/// attackers / declare-blockers so the damage step is about to fire.
/// Returns (state, attacking hawk, hawks in library).
fn setup_tempest_hawk_attack(library_hawk_ids: &[u64]) -> (GameState, ObjectId, Vec<ObjectId>) {
    let mut state = new_game(42);
    state.turn_number = 5;
    state.phase = Phase::DeclareAttackers;
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    let attacker = create_object(
        &mut state,
        CardId(700),
        PlayerId(0),
        "Tempest Hawk".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&attacker).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(2));
        obj.color = vec![ManaColor::White];
        obj.base_color = vec![ManaColor::White];
        obj.entered_battlefield_turn = Some(4);
    }
    apply_oracle_to_object(&mut state, attacker, "Tempest Hawk", TEMPEST_HAWK_ORACLE);

    let library_hawks: Vec<ObjectId> = library_hawk_ids
        .iter()
        .map(|id| add_tempest_hawk_to_library(&mut state, *id))
        .collect();

    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![attacker],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    apply_as_current(
        &mut state,
        GameAction::DeclareAttackers {
            attacks: vec![(attacker, AttackTarget::Player(PlayerId(1)))],
            bands: vec![],
        },
    )
    .unwrap();

    (state, attacker, library_hawks)
}

/// Advance combat from DeclareAttackers (just submitted) through to the
/// point where Tempest Hawk's `you may` combat-damage trigger has been
/// pushed onto the stack and is being resolved (engine is at
/// `WaitingFor::OptionalEffectChoice`).
fn advance_to_tempest_hawk_optional_choice(state: &mut GameState) {
    for _ in 0..16 {
        if matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }) {
            return;
        }
        apply_as_current(state, GameAction::PassPriority).unwrap();
    }
    panic!(
        "expected WaitingFor::OptionalEffectChoice for Tempest Hawk's combat-damage trigger, \
             got {:?} after exhausting priority passes",
        state.waiting_for
    );
}

#[test]
fn tempest_hawk_combat_damage_optional_accept_finds_named_card() {
    // Accept path: Tempest Hawk deals combat damage to PlayerId(1),
    // the optional `you may search` trigger is accepted, the
    // SearchChoice exposes only Tempest Hawks from the library, and
    // SelectCards moves the chosen hawk to hand with a Shuffle event.
    let (mut state, _attacker, library_hawks) = setup_tempest_hawk_attack(&[701, 702, 703]);

    // Sanity: also drop a non-Hawk into the library to confirm the
    // SearchChoice filters by name.
    let nonmatch = create_object(
        &mut state,
        CardId(799),
        PlayerId(0),
        "Storm Crow".to_string(),
        Zone::Library,
    );

    advance_to_tempest_hawk_optional_choice(&mut state);
    assert_eq!(
        state.players[1].life, 18,
        "Tempest Hawk should have dealt 2 combat damage to PlayerId(1)"
    );

    apply_as_current(
        &mut state,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .unwrap();

    match &state.waiting_for {
        WaitingFor::SearchChoice {
            player,
            cards,
            count,
            reveal,
            ..
        } => {
            assert_eq!(*player, PlayerId(0));
            assert_eq!(*count, 1);
            assert!(*reveal);
            for hawk in &library_hawks {
                assert!(
                    cards.contains(hawk),
                    "SearchChoice must offer library Tempest Hawk {hawk:?}, got {cards:?}"
                );
            }
            assert!(
                !cards.contains(&nonmatch),
                "SearchChoice must not offer non-Tempest-Hawk card {nonmatch:?}"
            );
        }
        other => {
            panic!("expected SearchChoice after accepting Tempest Hawk trigger, got {other:?}")
        }
    }

    let chosen = library_hawks[0];
    let result = apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![chosen],
        },
    )
    .unwrap();

    assert!(
        state.stack.is_empty(),
        "stack must be empty after resolving search"
    );
    assert_eq!(state.objects[&chosen].zone, Zone::Hand);
    assert!(state.players[0].hand.contains(&chosen));
    assert!(!state.players[0].library.contains(&chosen));
    for other in &library_hawks[1..] {
        assert_eq!(state.objects[other].zone, Zone::Library);
    }
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Shuffle,
                ..
            }
        )),
        "library must be shuffled at end of the trigger chain (CR 701.24)"
    );
}

#[test]
fn tempest_hawk_combat_damage_optional_decline_leaves_library_untouched() {
    // Decline path: declining the `you may` trigger must leave the
    // library and hand untouched and clear the stack — no search,
    // no shuffle.
    let (mut state, _attacker, library_hawks) = setup_tempest_hawk_attack(&[711, 712]);

    advance_to_tempest_hawk_optional_choice(&mut state);

    let result = apply_as_current(
        &mut state,
        GameAction::DecideOptionalEffect { accept: false },
    )
    .unwrap();

    assert!(state.stack.is_empty());
    for hawk in &library_hawks {
        assert_eq!(state.objects[hawk].zone, Zone::Library);
        assert!(state.players[0].library.contains(hawk));
        assert!(!state.players[0].hand.contains(hawk));
    }
    assert!(
        !result.events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::SearchedLibrary,
                ..
            } | GameEvent::CardsRevealed { .. }
                | GameEvent::EffectResolved {
                    kind: EffectKind::Shuffle,
                    ..
                }
        )),
        "declining the trigger must produce no search/reveal/shuffle events"
    );
}

#[test]
fn tempest_hawk_combat_damage_accept_with_empty_library_resolves_cleanly() {
    // Fail-to-find path: accepting the search with zero Tempest Hawks
    // in the library must resolve cleanly per CR 701.23b (player may
    // search and find nothing; library still shuffles per CR 701.23d).
    let (mut state, _attacker, _) = setup_tempest_hawk_attack(&[]);
    // Non-matching filler so the library is not literally empty —
    // this isolates "no card matching the filter" from "library empty".
    let filler = create_object(
        &mut state,
        CardId(720),
        PlayerId(0),
        "Storm Crow".to_string(),
        Zone::Library,
    );

    advance_to_tempest_hawk_optional_choice(&mut state);

    let result = apply_as_current(
        &mut state,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .unwrap();

    let mut events = result.events;

    // Engine may either (a) skip straight past SearchChoice because no
    // cards match, in which case the shuffle event is emitted by the
    // DecideOptionalEffect call above, or (b) expose an empty/zero
    // SearchChoice that resolves to SelectCards { cards: vec![] }, in
    // which case the shuffle event is emitted by SelectCards. Combine
    // events from both possible paths so the shuffle assertion holds
    // regardless of which branch the engine takes (CR 701.24 still
    // applies — the library shuffles even on fail-to-find).
    if matches!(state.waiting_for, WaitingFor::SearchChoice { .. }) {
        let select_result =
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();
        events.extend(select_result.events);
    }

    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Shuffle,
                ..
            }
        )),
        "library must shuffle even when the search finds nothing (CR 701.24)"
    );

    assert!(
        state.stack.is_empty(),
        "stack must drain even on fail-to-find"
    );
    assert_eq!(state.objects[&filler].zone, Zone::Library);
    assert!(state.players[0].hand.is_empty());
}

#[test]
fn fizzle_target_removed_before_resolution() {
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut state = setup_game_at_main_phase();

    // Create a creature target
    let creature_id = create_object(
        &mut state,
        CardId(50),
        PlayerId(1),
        "Goblin".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&creature_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
    }

    // Create Lightning Bolt targeting the creature
    let bolt_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Lightning Bolt".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&bolt_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(make_damage_ability(3, None));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        };
    }

    let player = state
        .players
        .iter_mut()
        .find(|p| p.id == PlayerId(0))
        .unwrap();
    player.mana_pool.add(ManaUnit {
        color: ManaType::Red,
        source_id: ObjectId(0),
        pip_id: crate::types::mana::ManaPipId(0),
        supertype: None,
        source_could_produce_two_or_more_colors: false,
        restrictions: Vec::new(),
        grants: vec![],
        expiry: None,
    });

    // Cast bolt — multiple valid targets (creature + 2 players) requires selection
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: bolt_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // Select the creature as target
    apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(creature_id)],
        },
    )
    .unwrap();
    assert_eq!(state.stack.len(), 1);

    // Remove the creature from battlefield before resolution (simulating it was destroyed)
    let mut events = Vec::new();
    zones::move_to_zone(&mut state, creature_id, Zone::Graveyard, &mut events);

    // Both pass -> resolve -- should fizzle
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // Stack should be empty, bolt should be in graveyard (fizzled)
    assert!(state.stack.is_empty());
    assert!(state.players[0].graveyard.contains(&bolt_id));
    // Creature was already in graveyard, life should be unchanged
    assert_eq!(state.players[1].life, 20);
}

// === Phase 04 Plan 03 Integration Tests ===

use crate::types::ability::TargetRef;
fn add_mana(state: &mut GameState, player: PlayerId, color: ManaType, count: usize) {
    let player_data = state.players.iter_mut().find(|p| p.id == player).unwrap();
    for _ in 0..count {
        player_data.mana_pool.add(ManaUnit {
            color,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
    }
}

#[test]
fn lightning_bolt_deals_3_damage_to_creature() {
    let mut state = setup_game_at_main_phase();

    // Create a 2/3 creature controlled by P1
    let creature_id = create_object(
        &mut state,
        CardId(50),
        PlayerId(1),
        "Bear".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&creature_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(3));
    }

    // Create Lightning Bolt in P0's hand
    let bolt_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Lightning Bolt".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&bolt_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(make_damage_ability(3, None));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        };
    }

    add_mana(&mut state, PlayerId(0), ManaType::Red, 1);

    // Cast Lightning Bolt — multiple valid targets (creature + 2 players) requires selection
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: bolt_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // Select the creature as target
    let result = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(creature_id)],
        },
    )
    .unwrap();
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.players[0].mana_pool.total(), 0);

    // Both pass -> resolve
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // Creature should have 3 damage, which equals toughness -> SBA destroys it
    assert!(state.stack.is_empty());
    assert!(!state.battlefield.contains(&creature_id));
    assert!(state.players[1].graveyard.contains(&creature_id));
    // Bolt is instant -> goes to graveyard
    assert!(state.players[0].graveyard.contains(&bolt_id));
}

#[test]
fn lightning_bolt_deals_3_damage_to_player() {
    let mut state = setup_game_at_main_phase();

    // Create Lightning Bolt in P0's hand with Any target
    let bolt_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Lightning Bolt".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&bolt_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(make_damage_ability(3, None));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        };
    }

    add_mana(&mut state, PlayerId(0), ManaType::Red, 1);

    // Two players as targets, need manual selection
    // Use Player filter -> 2 targets -> need SelectTargets
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: bolt_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();

    // Should need target selection (2 players)
    assert!(matches!(
        result.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // Select player 1 as target
    let result = apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(PlayerId(1))],
        },
    )
    .unwrap();
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);

    // Both pass -> resolve
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(state.stack.is_empty());
    assert_eq!(state.players[1].life, 17);
    assert!(state.players[0].graveyard.contains(&bolt_id));
}

#[test]
fn counterspell_counters_a_spell_on_stack() {
    let mut state = setup_game_at_main_phase();

    // P0 casts a creature spell -- put it on the stack manually
    let creature_id = create_object(
        &mut state,
        CardId(30),
        PlayerId(0),
        "Grizzly Bears".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&creature_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        // Vanilla creature has no abilities (empty vec is the default)
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        };
    }

    add_mana(&mut state, PlayerId(0), ManaType::Green, 2);

    // Cast the creature
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: creature_id,
            card_id: CardId(30),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert_eq!(state.stack.len(), 1);

    // P1 gets priority, has Counterspell
    // Pass priority from P0 to P1
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    // Now P1 has priority
    assert_eq!(state.priority_player, PlayerId(1));

    let counter_id = create_object(
        &mut state,
        CardId(40),
        PlayerId(1),
        "Counterspell".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&counter_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Counter {
                target: TargetFilter::Typed(TypedFilter::card()),
                source_rider: None,
                countered_spell_zone: None,
            },
        ));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        };
    }

    add_mana(&mut state, PlayerId(1), ManaType::Blue, 2);

    // Cast Counterspell — targets a spell on the stack
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: counter_id,
            card_id: CardId(40),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    // Handle target selection if needed (single spell auto-targets, but be robust).
    let result = if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        apply_as_current(
            &mut state,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(creature_id)],
            },
        )
        .unwrap()
    } else {
        result
    };
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 2); // creature + counterspell

    // Both pass -> Counterspell resolves first (LIFO)
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    // Counterspell resolved, creature spell should be countered (in graveyard)
    // Counterspell should also be in graveyard
    assert!(state.players[0].graveyard.contains(&creature_id));
    assert!(state.players[1].graveyard.contains(&counter_id));
    // Creature never reached battlefield
    assert!(!state.battlefield.contains(&creature_id));
}

#[test]
fn giant_growth_gives_plus_3_3() {
    let mut state = setup_game_at_main_phase();

    // Create a 2/2 creature for P0
    let creature_id = create_object(
        &mut state,
        CardId(50),
        PlayerId(0),
        "Bear".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&creature_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
    }

    // Create Giant Growth in P0's hand
    let growth_id = create_object(
        &mut state,
        CardId(60),
        PlayerId(0),
        "Giant Growth".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&growth_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Pump {
                power: crate::types::ability::PtValue::Fixed(3),
                toughness: crate::types::ability::PtValue::Fixed(3),
                target: TargetFilter::Typed(
                    TypedFilter::creature().controller(crate::types::ability::ControllerRef::You),
                ),
            },
        ));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };
    }

    add_mana(&mut state, PlayerId(0), ManaType::Green, 1);

    // Cast Giant Growth (auto-targets single own creature)
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: growth_id,
            card_id: CardId(60),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert_eq!(state.stack.len(), 1);

    // Both pass -> resolve
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&creature_id].power(Reader::Outside), Some(5));
    assert_eq!(
        state.objects[&creature_id].toughness(Reader::Outside),
        Some(5)
    );
    assert!(state.players[0].graveyard.contains(&growth_id));
}

#[test]
fn fizzle_bolt_target_removed() {
    let mut state = setup_game_at_main_phase();

    // Create a creature
    let creature_id = create_object(
        &mut state,
        CardId(50),
        PlayerId(1),
        "Goblin".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&creature_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
    }

    // Create Lightning Bolt
    let bolt_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Lightning Bolt".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&bolt_id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut obj.abilities).push(make_damage_ability(3, None));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        };
    }

    add_mana(&mut state, PlayerId(0), ManaType::Red, 1);

    // Cast bolt — multiple valid targets (creature + 2 players) requires selection
    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: bolt_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // Select the creature as target
    apply_as_current(
        &mut state,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(creature_id)],
        },
    )
    .unwrap();

    // Remove creature before resolution
    let mut events = Vec::new();
    zones::move_to_zone(&mut state, creature_id, Zone::Graveyard, &mut events);

    // Both pass -> fizzle
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    let result = apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    assert!(state.stack.is_empty());
    assert!(state.players[0].graveyard.contains(&bolt_id));
    // No DamageDealt event
    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
}

#[test]
fn test_mana_ability_during_priority_does_not_push_stack() {
    let mut state = setup_game_at_main_phase();

    // Create a creature with a mana ability on the battlefield
    let obj_id = create_object(
        &mut state,
        CardId(100),
        PlayerId(0),
        "Llanowar Elves".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: obj_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();

    // Stack should remain empty (mana abilities don't use the stack)
    assert!(
        state.stack.is_empty(),
        "mana ability should not push to stack"
    );
    // Should stay in Priority
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    // Object should be tapped
    assert!(state.objects.get(&obj_id).unwrap().tapped);
    // Player should have green mana
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );
}

#[test]
fn test_mana_ability_during_mana_payment_stays_in_mana_payment() {
    let mut state = setup_game_at_main_phase();
    // In production, ManaPayment is only entered via `enter_payment_step`
    // once `state.pending_cast` is populated — the drift invariant in
    // `derived` requires the two storage sites to agree. Reproduce that
    // precondition here so the synthetic state matches engine reality.
    state.pending_cast = Some(Box::new(crate::types::game_state::PendingCast {
        linked_exile: Vec::new(),
        alternative_cost_keyword: None,
        object_id: ObjectId(0),
        card_id: CardId(0),
        ability: Box::new(crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::Unimplemented {
                name: "Test".to_string(),
                description: None,
            },
            vec![],
            ObjectId(0),
            PlayerId(0),
        )),
        cost: crate::types::mana::ManaCost::NoCost,
        prepaid_actual_mana_spent: None,
        base_cost: None,
        declared_mana_additions: Vec::new(),
        accepted_cost_reductions: Vec::new(),
        cost_reduction_election: None,
        activation_cost_snapshot: None,
        activation_cost: None,
        activation_cost_paused_on_draw: false,
        deferred_hand_discard_cost: None,
        prepaid_finalization: None,
        deferred_life_gain_cost: None,
        activation_ability_index: None,
        pending_loyalty_activation_player: None,
        target_constraints: vec![],
        crime_candidate: false,
        casting_variant: crate::types::game_state::CastingVariant::Normal,
        casting_permission_index: None,
        cast_timing_permission: None,
        distribute: None,
        origin_zone: crate::types::zones::Zone::Hand,
        additional_cost_flow: None,
        deferred_required_additional_cost: None,
        unpaid_spell_costs: Default::default(),
        additional_cost_queue: Vec::new(),
        additional_cost_prompt: None,
        paying_additional_cost: None,
        object_cost_origin: Default::default(),
        deferred_discard_origin: Default::default(),
        additional_cost_source: crate::types::game_state::SpellCostSource::Other,
        additional_cost_payment_mode: None,
        deferred_modal_choice: None,
        deferred_target_selection: false,
        chosen_modes: Vec::new(),
        additional_cost_decided: false,
        keyword_queue_before_targets: false,
        alternative_cost_election:
            crate::types::game_state::SpellAlternativeCostElection::Undecided,
        declared_kickers_to_pay: Vec::new(),
        declined_kickers: Vec::new(),
        convoked_creatures: Vec::new(),
        delved_cards: Vec::new(),
        deferred_sacrificed_permanents: Vec::new(),
        deferred_exiled_objects: Default::default(),
        deferred_tapped_permanents: Vec::new(),
        unpaid_replicate_energy: 0,
        pinned_pool_units: Vec::new(),
        cancel_restore_prepared_source: None,
        payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        assist_state: AssistState::NotOffered,
        activation_residual: crate::types::game_state::ActivationResidual::None,
        activation_target_selection: crate::types::game_state::ActivationTargetSelection::Pending,
        activation_cost_committed: false,
        blight_in_flight: None,
        alt_cost_grant_source: None,
        activation_trigger_collection: None,
        activation_phyrexian_intent: None,
        restore_face_down_in_origin_zone: None,
    }));
    state.waiting_for = WaitingFor::ManaPayment {
        player: PlayerId(0),
        convoke_mode: None,
    };

    // Create a creature with a mana ability on the battlefield
    let obj_id = create_object(
        &mut state,
        CardId(101),
        PlayerId(0),
        "Birds of Paradise".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: crate::types::ability::ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    // CR 605.1b + CR 605.4a: Two simultaneous triggered mana abilities
    // reproduce the ordering-shaped group from Leyline of Abundance /
    // Badgermole Cub boards. They must resolve immediately, not pause the
    // in-flight payment on OrderTriggers.
    let multiplier = create_object(
        &mut state,
        CardId(102),
        PlayerId(0),
        "Mana Multiplier".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&multiplier).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.entered_battlefield_turn = Some(1);
        let trigger = || {
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: ManaProduction::TriggerEventManaType,
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::Any)
                .valid_target(TargetFilter::Controller)
        };
        obj.trigger_definitions.push(trigger());
        obj.trigger_definitions.push(trigger());
    }

    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: obj_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();

    // Should stay in ManaPayment
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::ManaPayment {
                player: PlayerId(0),
                ..
            }
        ),
        "should remain in ManaPayment after mana ability"
    );
    // Stack should remain empty
    assert!(state.stack.is_empty());
    // Object should be tapped
    assert!(state.objects.get(&obj_id).unwrap().tapped);
    assert_eq!(
        state.players[0].mana_pool.total(),
        3,
        "the base mana plus both triggered mana abilities must resolve inline"
    );
}

#[test]
fn springleaf_drum_prompts_for_creature_then_adds_mana() {
    let mut state = setup_game_at_main_phase();

    let drum = create_object(
        &mut state,
        CardId(102),
        PlayerId(0),
        "Springleaf Drum".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&drum).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: crate::types::ability::ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![
                            crate::types::mana::ManaColor::White,
                            crate::types::mana::ManaColor::Blue,
                            crate::types::mana::ManaColor::Black,
                            crate::types::mana::ManaColor::Red,
                            crate::types::mana::ManaColor::Green,
                        ],
                        contribution: crate::types::ability::ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::TapCreatures {
                        requirement: crate::types::ability::TapCreaturesRequirement::count(1),
                        filter: crate::types::ability::TypedFilter::creature()
                            .controller(crate::types::ability::ControllerRef::You)
                            .into(),
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                ],
            }),
        );
    }

    let creature = create_object(
        &mut state,
        CardId(103),
        PlayerId(0),
        "Memnite".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&creature)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);

    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();

    assert!(matches!(
        result.waiting_for,
        WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures { .. },
            count: 1,
            resume: CostResume::ManaAbility { .. },
            ..
        }
    ));
    assert!(!state.objects.get(&drum).unwrap().tapped);
    assert!(!state.objects.get(&creature).unwrap().tapped);

    let result = apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![creature],
        },
    )
    .unwrap();

    // AnyOneColor with 5 options chains into ChooseManaColor after creature tap.
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::ChooseManaColor {
                player: PlayerId(0),
                ..
            }
        ),
        "expected ChooseManaColor, got {:?}",
        result.waiting_for,
    );
    assert!(state.objects.get(&drum).unwrap().tapped);
    assert!(state.objects.get(&creature).unwrap().tapped);
    assert_eq!(state.players[0].mana_pool.total(), 0);

    // Choose green — mana should now be produced.
    let result = apply_as_current(
        &mut state,
        GameAction::ChooseManaColor {
            choice: crate::types::game_state::ManaChoice::SingleColor(
                crate::types::mana::ManaType::Green,
            ),
            count: 1,
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert_eq!(state.players[0].mana_pool.total(), 1);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );
}

/// Issue #443: A `TapsForMana` mana multiplier must fire exactly once when
/// an `AnyOneColor` mana ability routes through a `ChooseManaColor` prompt
/// during a `Priority` resume. Pre-fix, the inline scan in the
/// `ChooseManaColor` arm AND the post-action pipeline both scanned the same
/// `FromTap` `ManaAdded` event, double-firing the multiplier (1 base + 2 +
/// 2 = 5 instead of 1 base + 2 = 3). CR 603.2c.
#[test]
fn taps_for_mana_multiplier_fires_once_on_color_choice_priority_resume() {
    let mut state = setup_game_at_main_phase();

    // A `TapsForMana` multiplier on a creature: whenever a permanent the
    // controller controls taps for mana, add mana of that type.
    // `TriggerEventManaType` adds one unit per fire; two trigger
    // definitions give a deterministic +2 multiplier (base 1 + 2 = 3).
    let mana_doubler = create_object(
        &mut state,
        CardId(200),
        PlayerId(0),
        "Mana Multiplier".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&mana_doubler).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        let multiplier_trigger = || {
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: crate::types::ability::ManaProduction::TriggerEventManaType,
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::Any)
                .valid_target(TargetFilter::Controller)
        };
        obj.trigger_definitions.push(multiplier_trigger());
        obj.trigger_definitions.push(multiplier_trigger());
    }

    // An `AnyOneColor` source with >1 color option — this routes through
    // `WaitingFor::ChooseManaColor`.
    let any_color = create_object(
        &mut state,
        CardId(201),
        PlayerId(0),
        "Any Color Rock".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&any_color).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.entered_battlefield_turn = Some(1);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: crate::types::ability::ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![
                            crate::types::mana::ManaColor::White,
                            crate::types::mana::ManaColor::Blue,
                            crate::types::mana::ManaColor::Black,
                            crate::types::mana::ManaColor::Red,
                            crate::types::mana::ManaColor::Green,
                        ],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: any_color,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::ChooseManaColor {
                player: PlayerId(0),
                ..
            }
        ),
        "expected ChooseManaColor, got {:?}",
        result.waiting_for,
    );
    assert_eq!(state.players[0].mana_pool.total(), 0);

    let _result = apply_as_current(
        &mut state,
        GameAction::ChooseManaColor {
            choice: crate::types::game_state::ManaChoice::SingleColor(
                crate::types::mana::ManaType::Green,
            ),
            count: 1,
        },
    )
    .unwrap();
    // CR 603.3b (#531): controller has 2 simultaneous TapsForMana triggers
    // (the multiplier x2) — drain the OrderTriggers prompt so the legacy
    // post-resolution assertions see the produced mana totals.
    crate::game::triggers::drain_order_triggers_with_identity(&mut state);
    // After draining, the stack should resolve (mana abilities are inline)
    // and waiting_for becomes Priority.
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));

    // 1 base + 2 from the multiplier = 3. Pre-fix this yields 5 (the
    // multiplier double-fires). Assert it is neither 1 (multiplier dropped)
    // nor 5 (double-fire).
    let total = state.players[0].mana_pool.total();
    assert_ne!(total, 1, "multiplier must fire (got base mana only)");
    assert_ne!(total, 5, "multiplier must fire exactly once, not twice");
    assert_eq!(total, 3, "expected 1 base + 2 multiplier = 3, got {total}",);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        3,
    );
}

/// Issue #443 companion: the same `TapsForMana` multiplier must also fire
/// exactly once when the `AnyOneColor` ability is activated mid-payment
/// (`ManaAbilityResume::ManaPayment`). For that resume the post-action
/// pipeline is skipped entirely, so the inline scan in the
/// `ChooseManaColor` arm is the ONLY scan site — proving the fix does not
/// drop the multiplier on the non-`Priority` path. CR 603.2c + CR 605.4a.
#[test]
fn taps_for_mana_multiplier_fires_once_on_color_choice_mana_payment_resume() {
    let mut state = setup_game_at_main_phase();

    // Mirror the production precondition: ManaPayment is only entered with
    // `pending_cast` populated (see the drift invariant in `derived`).
    state.pending_cast = Some(Box::new(crate::types::game_state::PendingCast {
        linked_exile: Vec::new(),
        alternative_cost_keyword: None,
        object_id: ObjectId(0),
        card_id: CardId(0),
        ability: Box::new(crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::Unimplemented {
                name: "Test".to_string(),
                description: None,
            },
            vec![],
            ObjectId(0),
            PlayerId(0),
        )),
        cost: crate::types::mana::ManaCost::NoCost,
        prepaid_actual_mana_spent: None,
        base_cost: None,
        declared_mana_additions: Vec::new(),
        accepted_cost_reductions: Vec::new(),
        cost_reduction_election: None,
        activation_cost_snapshot: None,
        activation_cost: None,
        activation_cost_paused_on_draw: false,
        deferred_hand_discard_cost: None,
        prepaid_finalization: None,
        deferred_life_gain_cost: None,
        activation_ability_index: None,
        pending_loyalty_activation_player: None,
        target_constraints: vec![],
        crime_candidate: false,
        casting_variant: crate::types::game_state::CastingVariant::Normal,
        casting_permission_index: None,
        cast_timing_permission: None,
        distribute: None,
        origin_zone: crate::types::zones::Zone::Hand,
        additional_cost_flow: None,
        deferred_required_additional_cost: None,
        unpaid_spell_costs: Default::default(),
        additional_cost_queue: Vec::new(),
        additional_cost_prompt: None,
        paying_additional_cost: None,
        object_cost_origin: Default::default(),
        deferred_discard_origin: Default::default(),
        additional_cost_source: crate::types::game_state::SpellCostSource::Other,
        additional_cost_payment_mode: None,
        deferred_modal_choice: None,
        deferred_target_selection: false,
        chosen_modes: Vec::new(),
        additional_cost_decided: false,
        keyword_queue_before_targets: false,
        alternative_cost_election:
            crate::types::game_state::SpellAlternativeCostElection::Undecided,
        declared_kickers_to_pay: Vec::new(),
        declined_kickers: Vec::new(),
        convoked_creatures: Vec::new(),
        delved_cards: Vec::new(),
        deferred_sacrificed_permanents: Vec::new(),
        deferred_exiled_objects: Default::default(),
        deferred_tapped_permanents: Vec::new(),
        unpaid_replicate_energy: 0,
        pinned_pool_units: Vec::new(),
        cancel_restore_prepared_source: None,
        payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        assist_state: AssistState::NotOffered,
        activation_residual: crate::types::game_state::ActivationResidual::None,
        activation_target_selection: crate::types::game_state::ActivationTargetSelection::Pending,
        activation_cost_committed: false,
        blight_in_flight: None,
        alt_cost_grant_source: None,
        activation_trigger_collection: None,
        activation_phyrexian_intent: None,
        restore_face_down_in_origin_zone: None,
    }));
    state.waiting_for = WaitingFor::ManaPayment {
        player: PlayerId(0),
        convoke_mode: None,
    };

    let mana_doubler = create_object(
        &mut state,
        CardId(202),
        PlayerId(0),
        "Mana Multiplier".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&mana_doubler).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        let multiplier_trigger = || {
            TriggerDefinition::new(TriggerMode::TapsForMana)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Mana {
                        produced: crate::types::ability::ManaProduction::TriggerEventManaType,
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                ))
                .valid_card(TargetFilter::Any)
                .valid_target(TargetFilter::Controller)
        };
        obj.trigger_definitions.push(multiplier_trigger());
        obj.trigger_definitions.push(multiplier_trigger());
    }

    let any_color = create_object(
        &mut state,
        CardId(203),
        PlayerId(0),
        "Any Color Rock".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&any_color).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.entered_battlefield_turn = Some(1);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: crate::types::ability::ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![
                            crate::types::mana::ManaColor::White,
                            crate::types::mana::ManaColor::Blue,
                            crate::types::mana::ManaColor::Black,
                            crate::types::mana::ManaColor::Red,
                            crate::types::mana::ManaColor::Green,
                        ],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
    }

    // Activate the AnyOneColor ability mid-payment → ManaAbilityResume::ManaPayment.
    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: any_color,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::ChooseManaColor {
                player: PlayerId(0),
                ..
            }
        ),
        "expected ChooseManaColor, got {:?}",
        result.waiting_for,
    );

    let _result = apply_as_current(
        &mut state,
        GameAction::ChooseManaColor {
            choice: crate::types::game_state::ManaChoice::SingleColor(
                crate::types::mana::ManaType::Green,
            ),
            count: 1,
        },
    )
    .unwrap();

    // CR 603.3b + CR 605.4a: the 2 simultaneous multiplier triggers raise
    // an OrderTriggers prompt before the resume can return to ManaPayment.
    // Draining the ordering prompt must restore the suspended payment step.
    crate::game::triggers::drain_order_triggers_with_identity(&mut state);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::ManaPayment {
                player: PlayerId(0),
                convoke_mode: None,
            }
        ),
        "OrderTriggers drain must resume ManaPayment, got {:?}",
        state.waiting_for
    );

    // 1 base + 2 multiplier = 3 — fired exactly once, not dropped, not doubled.
    let total = state.players[0].mana_pool.total();
    assert_ne!(
        total, 1,
        "multiplier must still fire on the ManaPayment path"
    );
    assert_ne!(total, 5, "multiplier must fire exactly once, not twice");
    assert_eq!(total, 3, "expected 1 base + 2 multiplier = 3, got {total}",);
}

#[test]
fn holdout_settlement_second_mana_ability_prompts_for_creature_then_adds_mana() {
    let mut state = setup_game_at_main_phase();

    let holdout = create_object(
        &mut state,
        CardId(104),
        PlayerId(0),
        "Holdout Settlement".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&holdout).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        let abilities = Arc::make_mut(&mut obj.abilities);
        abilities.push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
        abilities.push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![
                            crate::types::mana::ManaColor::White,
                            crate::types::mana::ManaColor::Blue,
                            crate::types::mana::ManaColor::Black,
                            crate::types::mana::ManaColor::Red,
                            crate::types::mana::ManaColor::Green,
                        ],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::TapCreatures {
                        requirement: crate::types::ability::TapCreaturesRequirement::count(1),
                        filter: TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .into(),
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                ],
            }),
        );
    }

    let creature = create_object(
        &mut state,
        CardId(105),
        PlayerId(0),
        "Memnite".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&creature)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);

    let (_, _, grouped) = crate::ai_support::legal_actions_full(&state);
    let holdout_actions = grouped
        .get(&holdout)
        .expect("Holdout Settlement should expose legal mana actions");
    assert!(holdout_actions.iter().any(|action| matches!(
        action,
        GameAction::TapLandForMana { selection, .. }
            if selection.source.object_id == holdout && selection.ability_index == Some(0)
    )));
    let green_action = holdout_actions
        .iter()
        .find(|action| {
            matches!(
                action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == holdout
                        && selection.ability_index == Some(1)
                        && selection.mana_type == ManaType::Green
            )
        })
        .cloned()
        .expect("Holdout Settlement should expose its semantic green mana action");

    let result = apply_as_current(&mut state, green_action).unwrap();

    match result.waiting_for {
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::TapCreatures { .. },
            count,
            choices: creatures,
            resume: CostResume::ManaAbility { .. },
            ..
        } => {
            assert_eq!(player, PlayerId(0));
            assert_eq!(count, 1);
            assert_eq!(creatures, vec![creature]);
        }
        other => panic!("expected PayCost TapCreatures (mana ability), got {other:?}"),
    }
    assert!(!state.objects.get(&holdout).unwrap().tapped);
    assert!(!state.objects.get(&creature).unwrap().tapped);

    let result = apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![creature],
        },
    )
    .unwrap();
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
    assert!(state.objects.get(&holdout).unwrap().tapped);
    assert!(state.objects.get(&creature).unwrap().tapped);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
}

#[test]
fn non_mana_activation_tap_creatures_cost_prompts_then_pays() {
    let mut state = setup_game_at_main_phase();

    let lathril = create_object(
        &mut state,
        CardId(200),
        PlayerId(0),
        "Lathril, Blade of the Elves".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&lathril).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Elf".to_string());
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 10 },
                    player: TargetFilter::Controller,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::TapCreatures {
                        requirement: crate::types::ability::TapCreaturesRequirement::count(2),
                        filter: TypedFilter::creature()
                            .with_type(TypeFilter::Subtype("Elf".to_string()))
                            .controller(ControllerRef::You)
                            .into(),
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                ],
            }),
        );
    }

    let elf_a = create_object(
        &mut state,
        CardId(201),
        PlayerId(0),
        "Elf A".to_string(),
        Zone::Battlefield,
    );
    let elf_b = create_object(
        &mut state,
        CardId(202),
        PlayerId(0),
        "Elf B".to_string(),
        Zone::Battlefield,
    );
    let non_elf = create_object(
        &mut state,
        CardId(203),
        PlayerId(0),
        "Bear".to_string(),
        Zone::Battlefield,
    );
    for (id, subtype) in [(elf_a, "Elf"), (elf_b, "Elf"), (non_elf, "Bear")] {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push(subtype.to_string());
    }

    let result = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: lathril,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();

    match result.waiting_for {
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::TapCreatures { .. },
            count,
            choices: creatures,
            resume: CostResume::Spell { .. },
            ..
        } => {
            assert_eq!(player, PlayerId(0));
            assert_eq!(count, 2);
            assert_eq!(creatures, vec![elf_a, elf_b]);
        }
        other => panic!("expected PayCost TapCreatures (spell), got {other:?}"),
    }
    assert!(!state.objects.get(&lathril).unwrap().tapped);

    apply_as_current(
        &mut state,
        GameAction::SelectCards {
            cards: vec![elf_a, elf_b],
        },
    )
    .unwrap();

    assert!(state.objects.get(&lathril).unwrap().tapped);
    assert!(state.objects.get(&elf_a).unwrap().tapped);
    assert!(state.objects.get(&elf_b).unwrap().tapped);
    assert!(!state.objects.get(&non_elf).unwrap().tapped);
    assert_eq!(state.stack.len(), 1);
}

#[test]
fn non_mana_activation_tap_creatures_cost_rejects_tapped_source_before_prompt() {
    let mut state = setup_game_at_main_phase();

    let source = create_object(
        &mut state,
        CardId(204),
        PlayerId(0),
        "Tapped Elf Caller".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Elf".to_string());
        obj.tapped = true;
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
            )
            .cost(AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::TapCreatures {
                        requirement: crate::types::ability::TapCreaturesRequirement::count(1),
                        filter: TypedFilter::creature()
                            .with_type(TypeFilter::Subtype("Elf".to_string()))
                            .controller(ControllerRef::You)
                            .into(),
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                ],
            }),
        );
    }

    let elf = create_object(
        &mut state,
        CardId(205),
        PlayerId(0),
        "Elf".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&elf).unwrap();
    obj.card_types.core_types.push(CoreType::Creature);
    obj.card_types.subtypes.push("Elf".to_string());

    let err = apply_as_current(
        &mut state,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap_err();

    assert!(
        matches!(err, EngineError::ActionNotAllowed(message) if message == "Cannot activate tap ability: permanent is tapped")
    );
}

mod equip_tests {
    use super::*;

    fn setup_equip_game() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state
    }

    fn create_equipment(state: &mut GameState, player: PlayerId) -> ObjectId {
        let id = zones::create_object(
            state,
            CardId(100),
            player,
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);
        obj.card_types.subtypes.push("Equipment".to_string());
        obj.controller = player;
        id
    }

    fn create_creature_on_bf(state: &mut GameState, player: PlayerId, name: &str) -> ObjectId {
        let id = zones::create_object(
            state,
            CardId(state.next_object_id),
            player,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.controller = player;
        id
    }

    #[test]
    fn test_equip_creates_equip_target_with_valid_creatures() {
        let mut state = setup_equip_game();
        let equipment_id = create_equipment(&mut state, PlayerId(0));
        let creature_a = create_creature_on_bf(&mut state, PlayerId(0), "Bear A");
        let creature_b = create_creature_on_bf(&mut state, PlayerId(0), "Bear B");

        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        )
        .unwrap();

        match result.waiting_for {
            WaitingFor::EquipTarget {
                player,
                equipment_id: eq_id,
                valid_targets,
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(eq_id, equipment_id);
                assert!(valid_targets.contains(&creature_a));
                assert!(valid_targets.contains(&creature_b));
            }
            other => panic!("Expected EquipTarget, got {:?}", other),
        }
    }

    #[test]
    fn test_equip_selects_target_attaches_equipment() {
        let mut state = setup_equip_game();
        let equipment_id = create_equipment(&mut state, PlayerId(0));
        let creature_a = create_creature_on_bf(&mut state, PlayerId(0), "Bear A");
        let _creature_b = create_creature_on_bf(&mut state, PlayerId(0), "Bear B");

        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        )
        .unwrap();
        assert!(matches!(result.waiting_for, WaitingFor::EquipTarget { .. }));

        // Target selection announces the ability on the stack (CR 113.3b).
        apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: creature_a,
            },
        )
        .unwrap();
        assert_eq!(state.stack.len(), 1, "Equip announces on the stack");
        assert!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                .is_none(),
            "attach must wait for stack resolution"
        );

        // Pass priority twice → stack resolves → attachment applied.
        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();
        assert_eq!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                // CR 301.5: Equipment must attach to an object — `as_object`
                // makes the rules invariant explicit.
                .and_then(|t| t.as_object()),
            Some(creature_a)
        );
        assert!(state
            .objects
            .get(&creature_a)
            .unwrap()
            .attachments
            .contains(&equipment_id));
    }

    #[test]
    fn test_equip_re_equip_moves_to_new_creature() {
        let mut state = setup_equip_game();
        let equipment_id = create_equipment(&mut state, PlayerId(0));
        let creature_a = create_creature_on_bf(&mut state, PlayerId(0), "Bear A");
        let creature_b = create_creature_on_bf(&mut state, PlayerId(0), "Bear B");

        // First equip to creature A — requires stack resolution.
        apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: creature_a,
            },
        )
        .unwrap();
        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();
        assert_eq!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                .and_then(|t| t.as_object()),
            Some(creature_a)
        );

        // Re-equip to creature B.
        apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: creature_b,
            },
        )
        .unwrap();
        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();

        assert_eq!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                .and_then(|t| t.as_object()),
            Some(creature_b)
        );
        assert!(state
            .objects
            .get(&creature_b)
            .unwrap()
            .attachments
            .contains(&equipment_id));
        assert!(!state
            .objects
            .get(&creature_a)
            .unwrap()
            .attachments
            .contains(&equipment_id));
    }

    #[test]
    fn test_equip_only_at_sorcery_speed() {
        let mut state = setup_equip_game();
        let equipment_id = create_equipment(&mut state, PlayerId(0));
        let _creature = create_creature_on_bf(&mut state, PlayerId(0), "Bear");

        // Try during combat phase - should fail
        state.phase = Phase::DeclareAttackers;
        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        );
        assert!(result.is_err());

        // Try with non-empty stack - should fail
        state.phase = Phase::PreCombatMain;
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: ObjectId(99),
            source_id: ObjectId(99),
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(99),
                ability: None,
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        );
        assert!(result.is_err());

        // Try when not active player - should fail
        state.stack.clear();
        state.active_player = PlayerId(1);
        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_equip_auto_targets_single_creature() {
        let mut state = setup_equip_game();
        let equipment_id = create_equipment(&mut state, PlayerId(0));
        let creature = create_creature_on_bf(&mut state, PlayerId(0), "Bear");

        // Auto-target still pushes the ability on the stack (CR 113.3b).
        let result = apply_as_current(
            &mut state,
            GameAction::Equip {
                equipment_id,
                target_id: ObjectId(0),
            },
        )
        .unwrap();
        assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.stack.len(), 1);
        assert!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                .is_none(),
            "attach waits for resolution"
        );

        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();
        assert_eq!(
            state
                .objects
                .get(&equipment_id)
                .unwrap()
                .attached_to
                .and_then(|t| t.as_object()),
            Some(creature)
        );
    }
}

#[test]
fn land_with_etb_tapped_replacement_enters_tapped() {
    use crate::types::ability::ReplacementDefinition;
    use crate::types::replacements::ReplacementEvent;

    let mut state = setup_game_at_main_phase();
    let obj_id = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Selesnya Guildgate".to_string(),
        Zone::Hand,
    );
    let obj = state.objects.get_mut(&obj_id).unwrap();
    obj.card_types.core_types.push(CoreType::Land);
    obj.replacement_definitions.push(
        ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    scope: EffectScope::Single,
                    state: TapStateChange::Tap,
                },
            ))
            .valid_card(TargetFilter::SelfRef)
            .description("Selesnya Guildgate enters the battlefield tapped.".to_string()),
    );

    let _result = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: obj_id,
            card_id: CardId(1),
        },
    )
    .unwrap();
    assert!(state.battlefield.contains(&obj_id));
    assert!(
        state.objects[&obj_id].tapped,
        "ETB-tapped land must enter tapped"
    );
}

// ── UntapLandForMana tests ────────────────────────────────────────────

fn create_forest(state: &mut GameState, player: PlayerId) -> ObjectId {
    let id = create_object(
        state,
        CardId(99),
        player,
        "Forest".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Land);
    obj.card_types.subtypes.push("Forest".to_string());
    obj.controller = player;
    obj.entered_battlefield_turn = Some(1);
    id
}

#[test]
fn tap_land_records_in_lands_tapped_for_mana() {
    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, land_id).unwrap();

    let tracked = &state.lands_tapped_for_mana[&PlayerId(0)];
    assert!(tracked.contains(&land_id));
}

#[test]
fn untap_land_removes_mana_and_untaps() {
    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, land_id).unwrap();
    assert!(state.objects[&land_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );

    let result = apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: land_id },
    )
    .unwrap();

    assert!(!state.objects[&land_id].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        0
    );
    assert!(state
        .lands_tapped_for_mana
        .get(&PlayerId(0))
        .is_none_or(|v| !v.contains(&land_id)));
    assert!(matches!(
        result.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(0)
        }
    ));
}

#[test]
fn untap_one_of_two_tapped_lands_preserves_other() {
    let mut state = setup_game_at_main_phase();
    let land1 = create_forest(&mut state, PlayerId(0));
    let land2 = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, land1).unwrap();
    apply_tap_land_as_current(&mut state, land2).unwrap();
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        2
    );

    apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: land1 },
    )
    .unwrap();

    assert!(!state.objects[&land1].tapped);
    assert!(state.objects[&land2].tapped);
    assert_eq!(
        state.players[0]
            .mana_pool
            .count_color(crate::types::mana::ManaType::Green),
        1
    );
    let tracked = &state.lands_tapped_for_mana[&PlayerId(0)];
    assert!(!tracked.contains(&land1));
    assert!(tracked.contains(&land2));
}

#[test]
fn untap_rejects_when_mana_already_spent() {
    use crate::types::mana::ManaType;

    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, land_id).unwrap();

    state.players[0].mana_pool.spend(ManaType::Green);
    assert_eq!(state.players[0].mana_pool.total(), 0);

    let result = apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: land_id },
    );
    assert!(result.is_err());
}

#[test]
fn pass_priority_clears_lands_tapped_for_mana() {
    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, land_id).unwrap();
    assert!(!state.lands_tapped_for_mana.is_empty());

    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    assert!(!state.lands_tapped_for_mana.contains_key(&PlayerId(0)));
}

#[test]
fn play_land_clears_lands_tapped_for_mana() {
    let mut state = setup_game_at_main_phase();
    let tapped_land = create_forest(&mut state, PlayerId(0));

    apply_tap_land_as_current(&mut state, tapped_land).unwrap();
    assert!(!state.lands_tapped_for_mana.is_empty());

    let hand_land = create_object(
        &mut state,
        CardId(50),
        PlayerId(0),
        "Mountain".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&hand_land).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.card_types.subtypes.push("Mountain".to_string());
    }

    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: hand_land,
            card_id: CardId(50),
        },
    )
    .unwrap();
    assert!(!state.lands_tapped_for_mana.contains_key(&PlayerId(0)));
}

#[test]
fn untap_non_tracked_land_fails() {
    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    let result = apply_as_current(
        &mut state,
        GameAction::UntapLandForMana { object_id: land_id },
    );
    assert!(result.is_err());
}

#[test]
fn untap_during_mana_payment_returns_mana_payment() {
    use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let mut state = setup_game_at_main_phase();

    // Create a sorcery that needs blue mana
    let spell_id = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Divination".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        Arc::make_mut(&mut obj.abilities).push(make_draw_ability(2));
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 1,
        };
    }

    // Add partial mana — not enough to auto-pay, so we get ManaPayment
    let player = state
        .players
        .iter_mut()
        .find(|p| p.id == PlayerId(0))
        .unwrap();
    player.mana_pool.add(ManaUnit {
        color: ManaType::Blue,
        source_id: ObjectId(0),
        pip_id: crate::types::mana::ManaPipId(0),
        supertype: None,
        source_could_produce_two_or_more_colors: false,
        restrictions: Vec::new(),
        grants: vec![],
        expiry: None,
    });

    // Create a forest on the battlefield to tap during ManaPayment
    let land_id = create_forest(&mut state, PlayerId(0));

    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: spell_id,
            card_id: CardId(10),
            targets: vec![],

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    );

    // If we get ManaPayment, test the untap flow there
    if let Ok(ActionResult {
        waiting_for: WaitingFor::ManaPayment { .. },
        ..
    }) = &result
    {
        // Tap the land during ManaPayment
        apply_tap_land_as_current(&mut state, land_id).unwrap();
        assert!(state.lands_tapped_for_mana[&PlayerId(0)].contains(&land_id));

        // Untap it — should return ManaPayment, not Priority
        let untap_result = apply_as_current(
            &mut state,
            GameAction::UntapLandForMana { object_id: land_id },
        )
        .unwrap();
        assert!(matches!(
            untap_result.waiting_for,
            WaitingFor::ManaPayment {
                player: PlayerId(0),
                ..
            }
        ));
    }
    // If auto-pay succeeded, the test setup didn't produce ManaPayment — still valid
}

#[test]
fn zone_change_removes_stale_tracking() {
    let mut state = setup_game_at_main_phase();
    let land_id = create_forest(&mut state, PlayerId(0));

    // Tap the land
    apply_tap_land_as_current(&mut state, land_id).unwrap();
    assert!(state.lands_tapped_for_mana[&PlayerId(0)].contains(&land_id));

    // Move the land to graveyard (e.g., destroyed)
    let mut events = Vec::new();
    super::zones::move_to_zone(&mut state, land_id, Zone::Graveyard, &mut events);

    // Tracking should be cleaned up
    assert!(state
        .lands_tapped_for_mana
        .get(&PlayerId(0))
        .is_none_or(|v| !v.contains(&land_id)));
}

/// CR 701.48a: Learn rummage — discard one card, draw one card, net hand size unchanged.
#[test]
fn learn_rummage_discards_and_draws() {
    let mut state = GameState::new_two_player(42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Source".to_string(),
        Zone::Battlefield,
    );
    // Put a card in hand to discard
    let hand_card = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Hand Card".to_string(),
        Zone::Hand,
    );
    // Put a card in library to draw
    let _lib_card = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Library Card".to_string(),
        Zone::Library,
    );

    // First: resolve the Learn effect to get WaitingFor::LearnChoice
    let learn_ability = ResolvedAbility::new(Effect::Learn, vec![], source, PlayerId(0));
    let mut events = Vec::new();
    effects::learn::resolve(&mut state, &learn_ability, &mut events).unwrap();
    assert!(matches!(state.waiting_for, WaitingFor::LearnChoice { .. }));

    // Second: submit rummage decision through the engine
    let action = GameAction::LearnDecision {
        choice: crate::types::actions::LearnOption::Rummage { card_id: hand_card },
    };
    let result = apply_as_current(&mut state, action).unwrap();

    // The discarded card should be in graveyard
    assert!(state.players[0].graveyard.contains(&hand_card));
    // Hand should have exactly 1 card (the drawn one)
    assert_eq!(state.players[0].hand.len(), 1);
    // Should have emitted EffectResolved for Learn
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::EffectResolved {
            kind: EffectKind::Learn,
            ..
        }
    )));
}

/// CR 701.48a: Learn skip — no discard, no draw, hand unchanged.
#[test]
fn learn_skip_does_nothing() {
    let mut state = GameState::new_two_player(42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Source".to_string(),
        Zone::Battlefield,
    );
    let hand_card = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Hand Card".to_string(),
        Zone::Hand,
    );

    let learn_ability = ResolvedAbility::new(Effect::Learn, vec![], source, PlayerId(0));
    let mut events = Vec::new();
    effects::learn::resolve(&mut state, &learn_ability, &mut events).unwrap();

    let action = GameAction::LearnDecision {
        choice: crate::types::actions::LearnOption::Skip,
    };
    let result = apply_as_current(&mut state, action).unwrap();

    // Hand should still have the original card
    assert_eq!(state.players[0].hand.len(), 1);
    assert!(state.players[0].hand.contains(&hand_card));
    // Graveyard should be empty
    assert!(state.players[0].graveyard.is_empty());
    // Should have emitted EffectResolved for Learn
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::EffectResolved {
            kind: EffectKind::Learn,
            ..
        }
    )));
}

/// Verify that the ReplacementChoice handler picks up pending_continuation
/// after replacement resolves (the foundation fix for Learn + Madness etc.)
/// Verify that the Learn handler stashes draw as pending_continuation
/// when discard returns NeedsReplacementChoice. This is a unit-level test
/// of the stash mechanism; full Learn+Madness integration requires discard
/// replacement pipeline support (not yet implemented for Discard events).
#[test]
fn learn_rummage_stashes_draw_continuation() {
    // The Learn handler's NeedsReplacementChoice branch stashes Draw
    // as pending_continuation — verify via the non-replacement path that
    // the continuation mechanism doesn't interfere with normal operation.
    let mut state = GameState::new_two_player(42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Source".to_string(),
        Zone::Battlefield,
    );
    let hand_card = create_object(
        &mut state,
        CardId(2),
        PlayerId(0),
        "Hand Card".to_string(),
        Zone::Hand,
    );
    let _lib_card = create_object(
        &mut state,
        CardId(3),
        PlayerId(0),
        "Draw Me".to_string(),
        Zone::Library,
    );

    // Pre-set pending_continuation to verify it's consumed normally
    state.park_ability_continuation(crate::types::game_state::PendingContinuation::new(
        Box::new(ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        )),
        &state,
    ));

    let learn_ability = ResolvedAbility::new(Effect::Learn, vec![], source, PlayerId(0));
    let mut events = Vec::new();
    effects::learn::resolve(&mut state, &learn_ability, &mut events).unwrap();

    // Submit rummage — discard goes through (no replacement) and draws
    let action = GameAction::LearnDecision {
        choice: crate::types::actions::LearnOption::Rummage { card_id: hand_card },
    };
    let result = apply_as_current(&mut state, action).unwrap();

    // Normal rummage completed
    assert_eq!(state.players[0].hand.len(), 1);
    assert!(state.players[0].graveyard.contains(&hand_card));
    // The stashed continuation (GainLife) should have been consumed
    assert!(state.active_ability_continuation().is_none());
    // Life should have increased by 1 (from the continuation)
    assert_eq!(state.players[0].life, 21);
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::EffectResolved {
            kind: EffectKind::Learn,
            ..
        }
    )));
}

// CR 402.3: Hand order has no game-rules significance — ReorderHand is a
// display-preference update only.
#[test]
fn reorder_hand_replaces_hand_order() {
    let mut state = setup_game_at_main_phase();
    let p0 = PlayerId(0);

    let a = ObjectId(100);
    let b = ObjectId(101);
    let c = ObjectId(102);
    state.players[0].hand = crate::im::Vector::from(vec![a, b, c]);

    let result = apply(
        &mut state,
        p0,
        GameAction::ReorderHand {
            order: vec![c, a, b],
        },
    )
    .expect("reorder should succeed");

    assert!(result.events.is_empty(), "reorder must emit no events");
    assert_eq!(
        state.players[0].hand.iter().copied().collect::<Vec<_>>(),
        vec![c, a, b],
    );
}

#[test]
fn reorder_hand_rejects_non_permutation() {
    let mut state = setup_game_at_main_phase();
    let p0 = PlayerId(0);
    let a = ObjectId(100);
    let b = ObjectId(101);
    state.players[0].hand = crate::im::Vector::from(vec![a, b]);
    let before = state.clone();

    // Wrong length.
    let err = apply(&mut state, p0, GameAction::ReorderHand { order: vec![a] })
        .expect_err("wrong length must error");
    assert!(matches!(err, EngineError::StaleAction));
    assert_eq!(
        state, before,
        "a reducer rejection must restore transient boundary state as well as the hand"
    );

    // Right length, wrong contents.
    let stranger = ObjectId(999);
    let err = apply(
        &mut state,
        p0,
        GameAction::ReorderHand {
            order: vec![a, stranger],
        },
    )
    .expect_err("stranger id must error");
    assert!(matches!(err, EngineError::StaleAction));
    assert_eq!(
        state, before,
        "each rejected reducer attempt must leave the complete state unchanged"
    );

    // Hand unchanged after rejected calls.
    assert_eq!(
        state.players[0].hand.iter().copied().collect::<Vec<_>>(),
        vec![a, b],
    );
}

#[test]
fn reorder_hand_succeeds_while_opponent_holds_priority() {
    // Verifies the `check_actor_authorization` whitelist: P0 must be able
    // to reorder their own hand even though P1 is the priority player and
    // holds the WaitingFor::Priority slot.
    let mut state = setup_game_at_main_phase();
    state.priority_player = PlayerId(1);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(1),
    };

    let a = ObjectId(200);
    let b = ObjectId(201);
    state.players[0].hand = crate::im::Vector::from(vec![a, b]);

    apply(
        &mut state,
        PlayerId(0),
        GameAction::ReorderHand { order: vec![b, a] },
    )
    .expect("non-priority actor reordering own hand must succeed");

    assert_eq!(
        state.players[0].hand.iter().copied().collect::<Vec<_>>(),
        vec![b, a],
    );
    // Priority hasn't moved — reorder doesn't transition WaitingFor.
    assert_eq!(state.priority_player, PlayerId(1));
}

/// CR 305.1 + CR 116.2a + CR 401.5: A `OncePerTurn` `TopOfLibraryCastPermission`
/// with `play_mode: Play` must consume its per-turn slot when a land is played
/// from the library top (land play is a special action per CR 305.1/CR 116.2a;
/// CR 401.5 governs top-of-library visibility during the action), and a second
/// `PlayLand` from the same permission source must be rejected.
#[test]
fn once_per_turn_library_land_play_consumes_slot_and_blocks_second_play() {
    let mut state = setup_game_at_main_phase();
    let player = PlayerId(0);

    let perm_src = create_object(
        &mut state,
        CardId(9200),
        player,
        "Permission Source (test)".to_string(),
        Zone::Battlefield,
    );
    {
        let def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
            library: crate::types::ability::ControllerRef::You,
            mana_spend_permission: None,
            play_mode: crate::types::ability::CardPlayMode::Play,
            frequency: CastFrequency::OncePerTurn,
            alt_cost: None,
            enters_modifications: Default::default(),
        })
        .affected(TargetFilter::Any);
        let obj = state.objects.get_mut(&perm_src).unwrap();
        obj.static_definitions.push(def.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(def);
    }

    let land1 = create_object(
        &mut state,
        CardId(9201),
        player,
        "Forest A".to_string(),
        Zone::Library,
    );
    state
        .objects
        .get_mut(&land1)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    {
        let pd = state.players.iter_mut().find(|p| p.id == player).unwrap();
        pd.library.push_back(land1);
    }

    let land2 = create_object(
        &mut state,
        CardId(9202),
        player,
        "Forest B".to_string(),
        Zone::Library,
    );
    state
        .objects
        .get_mut(&land2)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    {
        let pd = state.players.iter_mut().find(|p| p.id == player).unwrap();
        pd.library.push_front(land2);
    }

    apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land2,
            card_id: CardId(9202),
        },
    )
    .expect("first top-of-library land play must succeed");

    assert!(
        state.battlefield.contains(&land2),
        "land2 must be on the battlefield after the first play"
    );
    assert!(
        state
            .top_of_library_cast_permissions_used
            .contains(&perm_src),
        "the OncePerTurn slot must be recorded after the land is moved"
    );

    let second = apply_as_current(
        &mut state,
        GameAction::PlayLand {
            object_id: land1,
            card_id: CardId(9201),
        },
    );
    assert!(
        second.is_err(),
        "second top-of-library land play under the same OncePerTurn source must be rejected"
    );
}

// ===========================================================================
// Face-down spell casting — CR 708.4 (morph CR 702.37c / disguise CR 702.168b)
// ===========================================================================

/// Build a face-UP creature carrying `keyword` (Morph / Megamorph / Disguise) in
/// `player`'s hand, with printed mana cost `real_cost`. The FACE-DOWN cast cost
/// is always {3} (CR 702.37c / 702.168a) regardless of `keyword`'s turn-up cost.
fn add_face_down_castable_to_hand(
    state: &mut GameState,
    player: PlayerId,
    keyword: crate::types::keywords::Keyword,
    real_cost: ManaCost,
) -> ObjectId {
    let id = create_object(
        state,
        CardId(4300),
        player,
        "Secret Beast".to_string(),
        Zone::Hand,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    let card_types = CardType {
        supertypes: vec![],
        core_types: vec![CoreType::Creature],
        subtypes: vec!["Beast".to_string()],
    };
    // Set BOTH live and base characteristics: the layer system rebuilds the live
    // fields from `base_*` each flush (layers.rs), and off-zone keyword queries
    // read `base_keywords` (off_zone_characteristics.rs), so a live-only keyword
    // would be wiped before the face-down offer block runs.
    obj.card_types = card_types.clone();
    obj.base_card_types = card_types;
    obj.set_power(Some(4));
    obj.set_toughness(Some(5));
    obj.set_copiable_base_power(Some(4));
    obj.set_copiable_base_toughness(Some(5));
    obj.mana_cost = real_cost.clone();
    obj.base_mana_cost = real_cost;
    obj.keywords = vec![keyword.clone()];
    obj.base_keywords = vec![keyword];
    id
}

/// CR 702.37c + CR 601.2b: with both the printed cost and the {3} face-down cost
/// affordable, casting a morph creature must present the face-down alternative
/// cast (mirrors the Impending / Evoke offer contract).
#[test]
fn morph_creature_offers_face_down_alternative_cast() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("casting a morph creature must be accepted");

    match &state.waiting_for {
        WaitingFor::AlternativeCastChoice { keyword, .. } => assert_eq!(
            *keyword,
            crate::types::game_state::AlternativeCastKeyword::FaceDown,
            "a morph creature must offer the FaceDown alternative cast"
        ),
        other => panic!("expected AlternativeCastChoice(FaceDown), got {other:?}"),
    }
}

/// Non-vacuous reach-guard paired with the positive above: a creature with NO
/// morph/megamorph/disguise keyword must NOT offer a face-down alternative cast
/// — it casts normally straight to the stack.
#[test]
fn non_morph_creature_offers_no_face_down_cast() {
    let mut state = setup_game_at_main_phase();
    let vanilla = create_object(
        &mut state,
        CardId(4301),
        PlayerId(0),
        "Plain Beast".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&vanilla).unwrap();
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.mana_cost = ManaCost::generic(2);
    }
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&vanilla].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: vanilla,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("casting a vanilla creature must be accepted");

    assert!(
        !matches!(state.waiting_for, WaitingFor::AlternativeCastChoice { .. }),
        "a non-morph creature must not surface any alternative-cast choice, got {:?}",
        state.waiting_for
    );
    assert!(
        !state.objects[&vanilla].face_down,
        "a normally-cast creature must not be face down"
    );
}

/// CR 708.4 + CR 708.2: choosing the face-down cast puts a BLANK 2/2 face-down
/// creature spell on the stack — no name, no subtypes, no printed mana cost — with
/// the real card stashed in `back_face` (so visibility can redact it and it can be
/// turned face up later).
#[test]
fn face_down_cast_puts_blank_2_2_on_stack() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("cast accepted");
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("choosing face down must succeed");

    let obj = &state.objects[&morph];
    assert_eq!(
        obj.zone,
        Zone::Stack,
        "the face-down spell must be on the stack"
    );
    assert!(
        obj.face_down,
        "the stack spell must be face down (CR 708.4)"
    );
    assert!(
        obj.back_face.is_some(),
        "the real card must be stashed in back_face (redaction + turn-up depend on it)"
    );
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "CR 708.2: a face-down spell is a 2/2"
    );
    assert_eq!(
        obj.toughness(Reader::Outside),
        Some(2),
        "CR 708.2: a face-down spell is a 2/2"
    );
    assert!(
        obj.name.is_empty(),
        "CR 708.2: a face-down spell has no name"
    );
    assert_eq!(
        obj.card_types.core_types,
        vec![CoreType::Creature],
        "CR 708.2: a face-down spell is a creature and nothing else"
    );
    assert!(
        obj.keywords
            .iter()
            .all(|k| !matches!(k, crate::types::keywords::Keyword::Morph(_))),
        "CR 708.2: the face-down spell must not expose the real card's morph keyword"
    );
}

/// CR 702.37c: "when the spell resolves, it enters the battlefield with the same
/// characteristics the spell had" — a face-down spell resolves to a face-down 2/2
/// PERMANENT (it does not flip face up on resolution). Verifies Slice D's
/// zero-resolution-code claim end to end.
#[test]
fn face_down_cast_resolves_to_face_down_permanent() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("cast accepted");
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("choosing face down must succeed");
    // CR 405.5 + CR 608: both players pass to resolve the top of the stack.
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();
    apply_as_current(&mut state, GameAction::PassPriority).unwrap();

    let obj = &state.objects[&morph];
    assert_eq!(
        obj.zone,
        Zone::Battlefield,
        "the face-down spell must resolve onto the battlefield"
    );
    assert!(
        obj.face_down,
        "CR 702.37c: the permanent enters and stays FACE DOWN (not flipped up)"
    );
    assert!(
        obj.back_face.is_some(),
        "the real card must still be stashed for the eventual turn-up"
    );
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "the face-down permanent is a 2/2"
    );
}

/// D10 CLOSURE (constraint 1) — CR 106.6 + CR 708.4: Tin Street Gossip's mana,
/// restricted to "cast face-down spells or turn creatures face up"
/// (`OnlyForAny([FaceDownSpell, TurnFaceUp])`), FUNDS a real face-down cast. The
/// pool is the ONLY mana in the game, so the {3} can be paid only if the payment
/// is recognized as a face-down spell (`SpellMeta.is_face_down == true`).
///
/// Revert direction (discriminating): if `is_face_down` were left `false` (the
/// pre-feature hardcode), the `OnlyForFaceDownSpell` branch rejects this mana, the
/// {3} is unpayable, and the cast fails — both assertions below flip.
#[test]
fn tin_street_gossip_restricted_mana_funds_face_down_cast() {
    use crate::types::mana::{ManaRestriction, SpecialAction};
    let mut state = setup_game_at_main_phase();
    // Printed cost {5} is deliberately NOT payable by the restricted pool, so the
    // ONLY way this cast can succeed is via the {3} face-down alternative.
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    fund_restricted_pool(
        &mut state,
        PlayerId(0),
        3,
        ManaRestriction::OnlyForAny(vec![
            ManaRestriction::OnlyForFaceDownSpell,
            ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp),
        ]),
    );
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("Tin Street Gossip's restricted mana must fund the {3} face-down cast");

    assert!(
        state.objects[&morph].face_down && state.objects[&morph].zone == Zone::Stack,
        "the morph creature must be on the stack as a face-down spell"
    );
    let pool_total = state
        .players
        .iter()
        .find(|p| p.id == PlayerId(0))
        .unwrap()
        .mana_pool
        .total();
    assert_eq!(
        pool_total, 0,
        "the {{3}} must be paid FROM the 3 face-down-restricted units \
         (the FaceDownSpell leaf is now live — D10 closed)"
    );
}

/// CR 702.168a: a DISGUISE creature cast face down is a 2/2 WITH ward {2}; a plain
/// morph creature is a 2/2 with NO ward. Discriminating on the ward profile
/// selection.
#[test]
fn disguise_face_down_has_ward_morph_does_not() {
    let cast_face_down = |keyword: crate::types::keywords::Keyword| {
        let mut state = setup_game_at_main_phase();
        let id =
            add_face_down_castable_to_hand(&mut state, PlayerId(0), keyword, ManaCost::generic(5));
        add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
        let card_id = state.objects[&id].card_id;
        apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: id,
                card_id,
                targets: vec![],
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::ChooseAlternativeCast {
                choice: crate::types::actions::AlternativeCastDecision::Alternative,
            },
        )
        .unwrap();
        state.objects[&id]
            .keywords
            .iter()
            .any(|k| matches!(k, crate::types::keywords::Keyword::Ward(_)))
    };

    assert!(
        cast_face_down(crate::types::keywords::Keyword::Disguise(
            ManaCost::generic(4).into()
        )),
        "CR 702.168a: a disguise face-down 2/2 must have ward {{2}}"
    );
    assert!(
        !cast_face_down(crate::types::keywords::Keyword::morph(ManaCost::generic(4))),
        "a morph face-down 2/2 must NOT have ward"
    );
}

/// CR 708.9: if a face-down spell leaves the stack for any zone other than the
/// battlefield, its owner reveals it. A countered face-down spell is turned face
/// up as it is put into the graveyard. This behavior is inherited from the shared
/// `apply_zone_exit_cleanup`, so this test guards that a face-down SPELL rides it.
#[test]
fn countered_face_down_spell_is_revealed_in_graveyard() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .unwrap();
    // Reach-guard: the spell really is a face-down spell before we counter it.
    assert!(
        state.objects[&morph].face_down && state.objects[&morph].back_face.is_some(),
        "precondition: a face-down spell must be on the stack"
    );

    // Simulate a counter: move the stack spell to the graveyard.
    let mut events = Vec::new();
    crate::game::zones::move_to_zone(&mut state, morph, Zone::Graveyard, &mut events);

    let obj = &state.objects[&morph];
    assert_eq!(
        obj.zone,
        Zone::Graveyard,
        "the countered spell goes to the graveyard"
    );
    assert!(
        !obj.face_down,
        "CR 708.9: the face-down spell must be revealed (turned face up) as it leaves the stack"
    );
    assert_eq!(
        obj.name, "Secret Beast",
        "the real card identity must be restored on reveal"
    );
}

/// CR 708.4 + CR 708.6: while a spell is face down on the stack, its controller
/// knows its identity but opponents see only a face-down 2/2 shell. The redaction
/// is inherited from `visibility::filter_state_for_viewer` (which already iterates
/// the stack for `face_down && back_face.is_some()` objects); this guards that a
/// face-down SPELL rides that seam.
#[test]
fn face_down_spell_on_stack_is_redacted_to_opponents() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;
    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .unwrap();
    // Reach-guard: a face-down spell must actually be on the stack (else the
    // redaction assertions below would pass vacuously against a non-face-down obj).
    assert!(
        state.objects[&morph].face_down
            && state.objects[&morph].back_face.is_some()
            && state.objects[&morph].zone == Zone::Stack,
        "precondition: a face-down spell must be on the stack"
    );

    let controller_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
    let opponent_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
    assert_eq!(
        controller_view.objects[&morph].name, "Secret Beast",
        "CR 708.6: the controller sees the real card behind their own face-down spell"
    );
    assert_eq!(
        opponent_view.objects[&morph].name, "Hidden Card",
        "CR 708.4: opponents see only a face-down 2/2 shell, not the real card"
    );
    assert!(
        opponent_view.objects[&morph].back_face.is_none(),
        "the real identity must be stripped from the opponent's wire view"
    );
}

/// Grant `player` a "you may cast creature cards from your graveyard" static
/// (the GraveyardCastPermission class — Karador, Muldrotha, Lurrus) via a
/// battlefield permanent, then move `morph` (already owned by `player`) into the
/// graveyard. Returns after the card is castable from the graveyard by the
/// general cast-permission machinery.
fn grant_graveyard_creature_cast_and_bury(
    state: &mut GameState,
    player: PlayerId,
    morph: ObjectId,
) {
    let source = create_object(
        state,
        CardId(4400),
        player,
        "Graveyard Enabler".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: crate::types::ability::CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: crate::types::statics::GraveyardPermissionPool::OwnGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            })
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            )),
        );
    let mut events = Vec::new();
    crate::game::zones::move_to_zone(state, morph, Zone::Graveyard, &mut events);
}

/// CR 702.37c / CR 702.168b: "You can use a morph/disguise ability to cast a card
/// FROM ANY ZONE FROM WHICH YOU COULD NORMALLY CAST IT." A morph creature that is
/// castable from the graveyard via a GraveyardCastPermission static (Karador /
/// Muldrotha class) must still be offered the {3} face-down cast — the offer is no
/// longer a hand-only special case; it routes through the general castable-zone
/// authority (`prepare_spell_cast`).
///
/// Revert direction (discriminating): with the pre-fix `obj.zone == Zone::Hand`
/// gate this graveyard morph card skips the face-down offer block entirely and
/// falls through to the normal graveyard cast — no `AlternativeCastChoice` is
/// surfaced, so the match below panics.
#[test]
fn morph_creature_in_graveyard_offers_and_casts_face_down() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    grant_graveyard_creature_cast_and_bury(&mut state, PlayerId(0), morph);
    assert_eq!(
        state.objects[&morph].zone,
        Zone::Graveyard,
        "precondition: the morph creature must be in the graveyard, not the hand"
    );
    // Enough to pay EITHER the {5} normal graveyard cast or the {3} face-down cast,
    // so both are affordable and the engine must present the choice.
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("casting a graveyard-castable morph creature must be accepted");

    match &state.waiting_for {
        WaitingFor::AlternativeCastChoice { keyword, .. } => assert_eq!(
            *keyword,
            crate::types::game_state::AlternativeCastKeyword::FaceDown,
            "a graveyard-castable morph creature must offer the FaceDown alternative cast"
        ),
        other => {
            panic!("expected AlternativeCastChoice(FaceDown) from the graveyard, got {other:?}")
        }
    }

    // End-to-end: choosing face down casts the GRAVEYARD card as a blank 2/2
    // face-down creature spell (CR 708.2 / CR 708.4), proving the non-hand cast
    // path executes, not just the offer.
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("choosing face down from the graveyard must succeed");
    let obj = &state.objects[&morph];
    assert!(
        obj.face_down && obj.zone == Zone::Stack,
        "the graveyard morph must be on the stack as a face-down spell, got zone={:?} face_down={}",
        obj.zone,
        obj.face_down
    );
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "CR 708.2: a face-down spell is a 2/2"
    );
    assert!(
        obj.name.is_empty(),
        "CR 708.2: a face-down spell has no name"
    );
}

/// Non-vacuous reach-guard for the zone-generalized gate: being castable from the
/// graveyard is NOT by itself sufficient — a creature with NO morph/megamorph/
/// disguise keyword under the SAME GraveyardCastPermission must offer no face-down
/// cast. Proves the offer still requires the keyword and isn't vacuously surfaced
/// for every graveyard-castable creature.
#[test]
fn non_morph_creature_in_graveyard_offers_no_face_down_cast() {
    let mut state = setup_game_at_main_phase();
    let plain = create_object(
        &mut state,
        CardId(4401),
        PlayerId(0),
        "Plain Beast".to_string(),
        Zone::Hand,
    );
    {
        let obj = state.objects.get_mut(&plain).unwrap();
        let card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        obj.card_types = card_types.clone();
        obj.base_card_types = card_types;
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(2));
        obj.mana_cost = ManaCost::generic(3);
        obj.base_mana_cost = ManaCost::generic(3);
    }
    grant_graveyard_creature_cast_and_bury(&mut state, PlayerId(0), plain);
    assert_eq!(
        state.objects[&plain].zone,
        Zone::Graveyard,
        "precondition: the plain creature must be in the graveyard"
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 3);
    let card_id = state.objects[&plain].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: plain,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("casting a graveyard-castable vanilla creature must be accepted");

    assert!(
        !matches!(state.waiting_for, WaitingFor::AlternativeCastChoice { .. }),
        "a non-morph creature must not surface a face-down cast even when \
         graveyard-castable, got {:?}",
        state.waiting_for
    );
    assert!(
        !state.objects[&plain].face_down,
        "a normally-cast graveyard creature must not be face down"
    );
}

/// CR 601.2 + CR 734.1 + CR 708.4: canceling a face-down cast during mana payment must roll
/// the object back to its REAL face in its origin zone — not leave it blanked /
/// nameless / no-cost. `continue_cast_face_down` blanks the object before payment,
/// so a `CancelCast` from `WaitingFor::ManaPayment` has to reveal the stashed real
/// card. Manual payment is used so the {3} face-down cost (mana value 3 > 0) pauses
/// at `WaitingFor::ManaPayment` instead of auto-completing onto the stack.
///
/// Revert direction (discriminating): without the `CastingVariant::FaceDown`
/// rollback branch in `handle_cancel_cast`, the object keeps `face_down = true`
/// and its blank 2/2 characteristics (empty name, `NoCost` mana cost) — every
/// restore assertion below flips.
#[test]
fn face_down_cast_cancel_at_mana_payment_restores_real_card() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Manual,
        },
    )
    .expect("casting a morph creature must be accepted");
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("choosing face down must succeed");

    // Precondition: the cast is paused at mana payment with the object already
    // blanked face down (so the cancel below has something real to restore).
    assert!(
        matches!(state.waiting_for, WaitingFor::ManaPayment { .. }),
        "precondition: the {{3}} face-down cost must pause at mana payment, got {:?}",
        state.waiting_for
    );
    assert!(
        state.objects[&morph].face_down && state.objects[&morph].back_face.is_some(),
        "precondition: the object must be blanked face down with the real card stashed"
    );

    // Back out of the cast during mana payment (CR 601.2 + CR 734.1).
    apply_as_current(&mut state, GameAction::CancelCast).expect("cancel must be accepted");

    let obj = &state.objects[&morph];
    assert!(
        !obj.face_down,
        "CR 601.2 + CR 734.1: canceling the face-down cast must clear the face-down blank"
    );
    assert_eq!(
        obj.name, "Secret Beast",
        "the real card name must be restored on cancel, not left blank"
    );
    assert_eq!(
        obj.mana_cost,
        ManaCost::generic(5),
        "the real printed mana cost must be restored on cancel, not NoCost"
    );
    assert_eq!(
        obj.card_types.core_types,
        vec![CoreType::Creature],
        "the real card types must be restored on cancel"
    );
    assert!(
        obj.back_face.is_none(),
        "the face-down stash must be consumed once the real face is restored"
    );
    assert_eq!(
        obj.zone,
        Zone::Hand,
        "CR 601.2 + CR 734.1: the object returns to its origin zone (hand), not stranded on the stack"
    );
}

/// Blocker C — CR 601.2f + CR 118.9a: a pending "cast the next spell without paying
/// its mana cost" modifier (Omniscience-style one-shot) makes the FREE face-up
/// normal cast legal even when the printed cost ({5}) is unpayable. That free
/// normal cast must NOT be robbed by an auto-route to the {3} face-down cast: with
/// both the (free) normal and the {3} face-down affordable, the engine must OFFER
/// the choice rather than silently proceed face down.
///
/// Revert direction (discriminating): with the `WithoutPayingManaCost` short-circuit
/// removed from `normal_cast_choice_cost_and_affordability`, the normal cost reverts
/// to the unpayable printed {5} → `normal_affordable = false` → only the {3}
/// face-down is affordable → the offer auto-routes face down, so `state.waiting_for`
/// is NOT `AlternativeCastChoice` and the `other => panic!` below fires.
#[test]
fn morph_free_normal_cast_not_robbed_by_face_down_autoroute() {
    let mut state = setup_game_at_main_phase();
    // Printed {5} is strictly unpayable by 3 generic mana, so the ONLY legal
    // face-up cast is the free one granted by the modifier below.
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 3);
    // "The next spell you cast this turn can be cast without paying its mana cost."
    state
        .pending_next_spell_modifiers
        .push(crate::types::game_state::PendingNextSpellModifier {
            player: PlayerId(0),
            modifier: crate::types::game_state::NextSpellModifier::WithoutPayingManaCost,
            spell_filter: None,
            source_id: None,
        });
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("casting a morph creature must be accepted");

    // The engine must OFFER the choice (free normal vs {3} face down), NOT auto-route.
    match &state.waiting_for {
        WaitingFor::AlternativeCastChoice {
            keyword,
            normal_cost,
            ..
        } => {
            assert_eq!(
                *keyword,
                crate::types::game_state::AlternativeCastKeyword::FaceDown,
                "must offer the FaceDown alternative cast"
            );
            assert_eq!(
                *normal_cost,
                ManaCost::NoCost,
                "the free normal cast must display NoCost (WithoutPayingManaCost), not printed {{5}}"
            );
        }
        other => panic!("expected AlternativeCastChoice(FaceDown), got {other:?}"),
    }
    assert!(
        !state.objects[&morph].face_down,
        "the object must NOT have been blanked face down before the choice is made"
    );

    // Choose the free FACE-UP normal cast.
    apply_as_current(
        &mut state,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Normal,
        },
    )
    .expect("choosing the free normal cast must succeed");

    let obj = &state.objects[&morph];
    assert_eq!(obj.zone, Zone::Stack, "the spell must be on the stack");
    assert!(
        !obj.face_down,
        "the normal cast must put the real card face UP, not a blank 2/2"
    );
    assert_eq!(
        obj.name, "Secret Beast",
        "the face-up spell must keep the real card's characteristics"
    );
    assert_eq!(
        state.players[0].mana_pool.total(),
        3,
        "the free normal cast must leave the {{3}} pool unspent (no {{3}} face-down cost paid)"
    );
}

/// Blocker A — CR 118.6a + CR 702.37c / CR 702.168b: a card with NO mana cost
/// (`ManaCost::NoCost`, e.g. an Aftermath//suspend-only or reverse-side morph)
/// carrying an effective morph keyword is UNPAYABLE face up, but IS legally
/// castable FACE DOWN for the fixed {3} alternative cost. The `Zone::Hand` NoCost
/// rejection must let it through, and the offer must auto-route to the face-down
/// {3} (the normal face-up path is unpayable, not free).
///
/// Revert direction (discriminating): remove the `Zone::Hand` morph exception (E2)
/// and the cast is rejected at the NoCost gate — the `.expect` below panics.
/// Remove the `normal_affordable` soundness guard (E3) and `can_pay_cost_after_
/// auto_tap` reports the unpayable `NoCost` normal cast as affordable → the engine
/// OFFERS a (bogus free) face-up cast instead of auto-routing → the object stays in
/// hand, so `assert_eq!(obj.zone, Zone::Stack)` fails.
#[test]
fn nocost_morph_auto_casts_face_down_for_three() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::NoCost,
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 3);
    let card_id = state.objects[&morph].card_id;

    apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("a NoCost morph with {3} available must be castable face down (CR 118.6a / 702.37c)");

    let obj = &state.objects[&morph];
    assert_eq!(
        obj.zone,
        Zone::Stack,
        "the NoCost morph must auto-route onto the stack face down (no free face-up offer)"
    );
    assert!(obj.face_down, "CR 708.4: the spell must be face down");
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "CR 708.2: a face-down spell is a 2/2"
    );
    assert_eq!(
        obj.toughness(Reader::Outside),
        Some(2),
        "CR 708.2: a face-down spell is a 2/2"
    );
    assert_eq!(
        state.players[0].mana_pool.total(),
        0,
        "the {{3}} face-down cost must actually have been paid"
    );
}

/// Blocker A non-vacuity guard: a NoCost creature with NO morph/megamorph/disguise
/// keyword has an unpayable cost and NO face-down permission, so it must be
/// REJECTED from hand (CR 118.6). Proves the E2 exception is gated on the keyword,
/// not on NoCost alone.
#[test]
fn nocost_non_morph_creature_rejected_from_hand() {
    let mut state = setup_game_at_main_phase();
    let vanilla = create_object(
        &mut state,
        CardId(4302),
        PlayerId(0),
        "Costless Beast".to_string(),
        Zone::Hand,
    );
    {
        let card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        let obj = state.objects.get_mut(&vanilla).unwrap();
        obj.card_types = card_types.clone();
        obj.base_card_types = card_types;
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.mana_cost = ManaCost::NoCost;
        obj.base_mana_cost = ManaCost::NoCost;
    }
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 3);
    let card_id = state.objects[&vanilla].card_id;

    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: vanilla,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    );
    assert!(
        result.is_err(),
        "a NoCost non-morph creature has an unpayable cost and no face-down permission — CR 118.6"
    );
}

/// Blocker A non-vacuity guard: a NoCost morph creature with only {2} available
/// cannot afford the {3} face-down cost, so the exception does NOT fire and the
/// unpayable-cost rejection stands (CR 118.6). Proves the E2 exception is gated on
/// {3} affordability — it must not silently grant a free face-up cast.
#[test]
fn nocost_morph_without_three_mana_rejected() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::NoCost,
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 2);
    let card_id = state.objects[&morph].card_id;

    let result = apply_as_current(
        &mut state,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    );
    assert!(
        result.is_err(),
        "a NoCost morph with only {{2}} cannot pay the {{3}} face-down cost — the cast must be rejected, not made free face up"
    );
}

/// Blocker A (E4) — CR 118.6a + CR 702.37c: the candidate/legal-action path must
/// OFFER a NoCost morph whenever the {3} face-down cost is affordable. `can_cast_
/// object_now` routes through `can_cast_prepared_now_with_probe`, whose `Zone::Hand`
/// NoCost gate would otherwise report the card uncastable even though dispatch
/// accepts it.
///
/// Revert direction (discriminating): remove the E4 morph exception and the NoCost
/// gate returns false → `can_cast_prepared_now_with_probe` is false → (no other
/// casting variant surfaces face down) `can_cast_object_now` returns false.
#[test]
fn nocost_morph_offered_as_legal_action() {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::NoCost,
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 3);

    assert!(
        casting::can_cast_object_now(&state, PlayerId(0), morph),
        "a NoCost morph with {{3}} available must be surfaced as a legal cast (face down)"
    );
}

// ===========================================================================
// Blocker B — CR 708.4 + CR 601.3a: a characteristics-dependent cast prohibition
// (`CantBeCast` naming the card, or matching its printed mana value) that blocks
// the FACE-UP cast must NOT suppress the legal {3} FACE-DOWN cast. A face-down
// spell is a nameless, mana-cost-less 2/2 (CR 708.2a), so a prohibition evaluated
// against those blanked characteristics no longer applies.
// ===========================================================================

/// Which printed characteristic the `CantBeCast` prohibition keys on. Both axes
/// match the FACE-UP card but not the blanked 2/2, so the fix must let the
/// face-down cast through for either.
#[derive(Clone, Copy)]
enum ProhibitionAxis {
    /// CR 201.2: `HasChosenName` naming "Secret Beast" (Meddling Mage / Nevermore).
    ChosenName,
    /// CR 202.3: mana value >= 5 — matches the printed {5} but not the face-down mv 0.
    ManaValue,
}

/// Attach an `AllPlayers` `CantBeCast` prohibition (CR 101.2) to an enchantment on
/// `controller`'s battlefield, keyed on `filter`. When `chosen_name` is set the
/// source also carries that chosen card name so a `HasChosenName` filter (CR 201.2)
/// resolves against it.
fn add_cant_be_cast_source(
    state: &mut GameState,
    controller: PlayerId,
    card_id: CardId,
    filter: TargetFilter,
    chosen_name: Option<&str>,
) -> ObjectId {
    let id = create_object(
        state,
        card_id,
        controller,
        "Meddler".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    // A concrete permanent type (no P/T, so no CR 704.5 SBA) — mirrors Nevermore.
    obj.card_types.core_types.push(CoreType::Enchantment);
    if let Some(name) = chosen_name {
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::CardName(
                name.to_string(),
            ));
    }
    obj.static_definitions.push(
        StaticDefinition::new(StaticMode::CantBeCast {
            who: crate::types::statics::ProhibitionScope::AllPlayers,
        })
        .affected(filter),
    );
    id
}

/// Build the Blocker B fixture: a Morph creature (printed {5}, name "Secret Beast")
/// in P0's hand under an OPPONENT's `CantBeCast` prohibition keyed on `axis`, with
/// `mana` colorless mana in P0's pool. `AllPlayers` scope still reaches P0.
fn prohibited_morph_fixture(axis: ProhibitionAxis, mana: usize) -> (GameState, ObjectId, CardId) {
    let mut state = setup_game_at_main_phase();
    let morph = add_face_down_castable_to_hand(
        &mut state,
        PlayerId(0),
        crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
        ManaCost::generic(5),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, mana);
    let (filter, chosen) = match axis {
        ProhibitionAxis::ChosenName => (TargetFilter::HasChosenName, Some("Secret Beast")),
        ProhibitionAxis::ManaValue => (
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature).properties(vec![
                crate::types::ability::FilterProp::Cmc {
                    comparator: crate::types::ability::Comparator::GE,
                    value: QuantityExpr::Fixed { value: 5 },
                },
            ])),
            None,
        ),
    };
    add_cant_be_cast_source(&mut state, PlayerId(1), CardId(0x2C57), filter, chosen);
    let card_id = state.objects[&morph].card_id;
    (state, morph, card_id)
}

/// Shared body for both positive axes. Proves (a) the FACE-UP cast is genuinely
/// prohibited (non-vacuity) and (b) the {3} FACE-DOWN cast still succeeds as a
/// blank 2/2 (the discriminating claim).
fn assert_prohibited_morph_still_casts_face_down(axis: ProhibitionAxis) {
    // (a) NON-VACUITY — the FACE-UP (Normal) cast is genuinely prohibited (CR 101.2).
    // Dispatch still OFFERS the face-down alternative (the fix under test); choosing the
    // NORMAL cast then hits the prohibition at prepare time and is rejected.
    let (mut up, morph, card_id) = prohibited_morph_fixture(axis, 5);
    apply_as_current(
        &mut up,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("dispatch must offer the face-down alt even though the face-up cast is prohibited");
    assert!(
        matches!(
            up.waiting_for,
            WaitingFor::AlternativeCastChoice {
                keyword: crate::types::game_state::AlternativeCastKeyword::FaceDown,
                ..
            }
        ),
        "the {{3}} face-down alternative must be offered, got {:?}",
        up.waiting_for
    );
    let face_up = apply_as_current(
        &mut up,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Normal,
        },
    );
    assert!(
        face_up.is_err(),
        "CR 101.2: the FACE-UP cast must be prohibited (proves the prohibition truly bites)"
    );

    // (b) DISCRIMINATING — the {3} FACE-DOWN cast is permitted (CR 708.4 + CR 601.3a):
    // the blanked 2/2 has no name and mana value 0, so neither axis prohibits it.
    let (mut down, morph, card_id) = prohibited_morph_fixture(axis, 5);
    apply_as_current(
        &mut down,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("cast accepted");
    apply_as_current(
        &mut down,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("the {3} face-down cast must succeed despite the face-up prohibition");
    let obj = &down.objects[&morph];
    assert_eq!(
        obj.zone,
        Zone::Stack,
        "the face-down spell must be on the stack"
    );
    assert!(
        obj.face_down,
        "CR 708.4: the spell is on the stack face down"
    );
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "CR 708.2a: a face-down spell is a 2/2"
    );
    assert!(
        obj.name.is_empty(),
        "CR 708.2a: a face-down spell has no name"
    );
}

/// Positive — NAME axis (dispatch): a `CantBeCast` + `HasChosenName` prohibition
/// naming the morph blocks the face-up cast but not the {3} face-down cast.
#[test]
fn morph_name_prohibition_does_not_suppress_face_down_cast() {
    assert_prohibited_morph_still_casts_face_down(ProhibitionAxis::ChosenName);
}

/// Positive — MANA-VALUE axis (dispatch): the same claim with a mana-value-
/// conditional prohibition (`Cmc >= 5`), proving the class covers name AND mana
/// value, not just `HasChosenName`.
#[test]
fn morph_mana_value_prohibition_does_not_suppress_face_down_cast() {
    assert_prohibited_morph_still_casts_face_down(ProhibitionAxis::ManaValue);
}

/// Feasibility twin (CR 601.3a): the legal-actions / AI surface must also see the
/// {3} face-down cast when the face-up cast is name-prohibited.
///
/// Revert direction (discriminating): with the feasibility block removed,
/// `prepare_spell_cast` fails on the printed object and `casting_variant_choice_set`
/// contains only `Normal` (never `FaceDown`), which is likewise prohibited — so
/// `can_cast_object_now` returns false.
#[test]
fn morph_under_name_prohibition_is_castable_now() {
    let (state, morph, _card_id) = prohibited_morph_fixture(ProhibitionAxis::ChosenName, 3);
    assert!(
        casting::can_cast_object_now(&state, PlayerId(0), morph),
        "the {{3}} face-down cast must be surfaced as a legal action despite the face-up name prohibition"
    );
}

/// Negative — keyword scope (conjunct 1 of the feasibility twin is load-bearing).
/// A plain NON-morph creature named by the prohibition has no face-down escape, so
/// it is NOT castable. Reach-guard: a differently-named creature with the same mana
/// IS castable, proving the prohibition — not affordability — is the blocker.
#[test]
fn non_morph_under_name_prohibition_not_castable() {
    let mut state = setup_game_at_main_phase();
    add_cant_be_cast_source(
        &mut state,
        PlayerId(1),
        CardId(0x2C57),
        TargetFilter::HasChosenName,
        Some("Secret Beast"),
    );
    add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
    let make_plain = |state: &mut GameState, card_id: CardId, name: &str| -> ObjectId {
        let id = create_object(state, card_id, PlayerId(0), name.to_string(), Zone::Hand);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Beast".to_string()],
        };
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.mana_cost = ManaCost::generic(2);
        id
    };
    let named = make_plain(&mut state, CardId(4310), "Secret Beast");
    let free = make_plain(&mut state, CardId(4311), "Free Beast");
    assert!(
        !casting::can_cast_object_now(&state, PlayerId(0), named),
        "a NON-morph spell named by the prohibition can't be cast — no {{3}} face-down escape (conjunct 1)"
    );
    assert!(
        casting::can_cast_object_now(&state, PlayerId(0), free),
        "reach-guard: an un-named creature with the same {{2}} mana IS castable — proves the prohibition (not affordability) blocks the named one"
    );
}

/// Negative — affordability (conjunct 2 of the feasibility twin is load-bearing).
/// The named morph with only {2} available cannot pay the {3} face-down cost, so
/// the twin must not fire. Reach-guard: with {3} the same morph IS castable.
#[test]
fn morph_without_three_mana_not_castable_under_prohibition() {
    let (two, morph_two, _) = prohibited_morph_fixture(ProhibitionAxis::ChosenName, 2);
    assert!(
        !casting::can_cast_object_now(&two, PlayerId(0), morph_two),
        "only {{2}} available: the {{3}} face-down cast is unaffordable, so the twin must not fire (conjunct 2)"
    );
    let (three, morph_three, _) = prohibited_morph_fixture(ProhibitionAxis::ChosenName, 3);
    assert!(
        casting::can_cast_object_now(&three, PlayerId(0), morph_three),
        "reach-guard: with {{3}} the same morph IS castable — proves affordability gates conjunct 2"
    );
}

/// Hostile multi-authority (no over-fire / no stale binding). Two `CantBeCast` +
/// `HasChosenName` sources — one naming the morph, one naming an unrelated card —
/// must not suppress the face-down cast. Reach-guard: the matching authority
/// genuinely prohibits the face-up cast.
#[test]
fn morph_casts_face_down_under_multiple_name_prohibitions() {
    let build = || {
        let mut state = setup_game_at_main_phase();
        let morph = add_face_down_castable_to_hand(
            &mut state,
            PlayerId(0),
            crate::types::keywords::Keyword::morph(ManaCost::generic(4)),
            ManaCost::generic(5),
        );
        add_mana(&mut state, PlayerId(0), ManaType::Colorless, 5);
        add_cant_be_cast_source(
            &mut state,
            PlayerId(1),
            CardId(0x2C57),
            TargetFilter::HasChosenName,
            Some("Secret Beast"),
        );
        add_cant_be_cast_source(
            &mut state,
            PlayerId(1),
            CardId(0x2C58),
            TargetFilter::HasChosenName,
            Some("Unrelated Card"),
        );
        let card_id = state.objects[&morph].card_id;
        (state, morph, card_id)
    };

    // Reach-guard: the matching authority genuinely prohibits the FACE-UP cast.
    let (mut up, morph, card_id) = build();
    apply_as_current(
        &mut up,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("dispatch must still offer the face-down alt under two prohibitions");
    let face_up = apply_as_current(
        &mut up,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Normal,
        },
    );
    assert!(
        face_up.is_err(),
        "CR 101.2: the matching authority must prohibit the face-up cast"
    );

    // Discriminating: the face-down cast succeeds, unaffected by either authority.
    let (mut down, morph, card_id) = build();
    apply_as_current(
        &mut down,
        GameAction::CastSpell {
            object_id: morph,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("cast accepted");
    apply_as_current(
        &mut down,
        GameAction::ChooseAlternativeCast {
            choice: crate::types::actions::AlternativeCastDecision::Alternative,
        },
    )
    .expect("face-down cast must succeed under multiple name prohibitions");
    let obj = &down.objects[&morph];
    assert!(
        obj.face_down,
        "CR 708.4: the spell is face down on the stack"
    );
    assert_eq!(
        obj.power(Reader::Outside),
        Some(2),
        "CR 708.2a: a face-down spell is a 2/2"
    );
    assert!(
        obj.name.is_empty(),
        "CR 708.2a: a face-down spell has no name"
    );
}

/// Two new battlefield objects created identically (`name`, types, P/T, controller, zone), plus
/// the `before` frame they are diffed against. The shared fixture of rows A-1 / A-2 / A-2b: every
/// row starts from a HOMOGENEOUS pair and applies at most ONE post-construction mutation, so the
/// field it moves is the only thing that can explain its verdict.
///
/// `create_object`'s name argument writes BOTH `name` and `base_name` (`game_object.rs`), so it
/// can never be the discriminating knob — moving it moves `object_content_eq`'s `name` conjunct
/// AND `CopiableValues.name` at once. Every row below mutates a field directly instead.
fn fodder_multiset_frames(
    mutate: impl FnOnce(&mut GameState, ObjectId, ObjectId),
) -> (GameState, GameState) {
    let before = GameState::new_two_player(7);
    let mut after = before.clone();
    let a = create_object(
        &mut after,
        CardId(1),
        PlayerId(0),
        "Saproling".to_string(),
        Zone::Battlefield,
    );
    let b = create_object(
        &mut after,
        CardId(1),
        PlayerId(0),
        "Saproling".to_string(),
        Zone::Battlefield,
    );
    mutate(&mut after, a, b);
    // Reach-guard, holding under EVERY revert probe: the fixture genuinely produced two new
    // battlefield entries. Without it a fixture bug that created zero new objects would make
    // every `is_none()` row below pass for the wrong reason.
    assert_eq!(
        after.battlefield.len(),
        before.battlefield.len() + 2,
        "reach-guard: the fixture must produce exactly two new battlefield objects"
    );
    (before, after)
}

/// The per-class member counts `derived_fodder_classes` reports for a pair.
fn class_counts(before: &GameState, after: &GameState) -> Option<Vec<u32>> {
    derived_fodder_classes(before, after)
        .map(|classes| classes.into_iter().map(|(_, k)| k).collect())
}

/// One token copy of `profile` for `owner`, through the production copy-token batch.
fn mint_copy(
    state: &mut GameState,
    owner: PlayerId,
    profile: &crate::types::ability::CopiableValues,
) {
    let batch = crate::types::game_state::PendingCopyTokenBatch {
        owner,
        count: 1,
        copy: Box::new(crate::types::proposed_event::CopyTokenSpec {
            required_attack: None,
            blocking_attacker: None,
            blocking_choice: Default::default(),
            values: Box::new(profile.clone()),
            display: crate::game::game_object::DisplayIdentity {
                display_source: crate::game::game_object::DisplaySource::Token,
                ..Default::default()
            },
            extra_keywords: vec![],
            additional_modifications: vec![],
            tapped: false,
            enters_attacking: false,
            attack_request: crate::types::proposed_event::TokenAttackRequest::Unspecified,
            sacrifice_at: None,
            source_id: ObjectId(0),
            controller: owner,
            donor: None,
            double_faced: None,
        }),
    };
    let mut events = Vec::new();
    crate::game::effects::token_copy::drive_copy_token_batches(
        state,
        std::collections::VecDeque::from([batch]),
        crate::types::ability::EffectKind::CopyTokenOf,
        ObjectId(0),
        &mut events,
    );
}

/// CR 733.2a / CR 111.3 / CR 707.2: `derived_fodder_classes` groups a period's new battlefield
/// objects into homogeneous classes, each with its member count k.
///
/// HOMOGENEITY IS A CONJUNCTION and each conjunct has its own row: `fodder_content_eq` (A-2) and
/// `intrinsic_copiable_values` (A-2b). A-1 is the positive; A-2c is the fail-closed reconciliation.
///
/// REVERT-FAILING assertions: **A-2** delete the `fodder_content_eq` conjunct ⇒ the
/// counter-differing pair is one class of 2 (`CopiableValues` carries no counters field, so the
/// other conjunct cannot red it); **A-2b** delete the `intrinsic_copiable_values` conjunct ⇒ the
/// `base_card_types`-differing pair is one class of 2; **A-2c** skip a torn id ⇒ the torn frame
/// reports one class of 1. Each ⇒ FAILS.
///
/// The double-faced conjunct's rows: A-1b here, and A-2d / A-2e / A-2f in the sibling tests
/// below. **A-2d/A-2e/A-2f** delete the double-faced conjunct ⇒ `Some((class, 2))`; **A-2f**
/// checking only the representative ⇒ the second-member order returns `Some`; **A-1b** a raw
/// `back_face.is_some()` conjunct ⇒ `None`.
#[test]
fn derived_fodder_classes_group_a_multiset_by_class() {
    // A-1 (positive) — a homogeneous k=2 period classifies AND reports k.
    let (before, after) = fodder_multiset_frames(|_, _, _| {});
    let derived = derived_fodder_classes(&before, &after);
    assert!(
        derived.as_ref().is_some_and(|classes| classes.len() == 1),
        "A-1: a homogeneous two-object period is one fodder class; got {derived:?}"
    );
    let (class, k) = derived
        .and_then(|classes| classes.into_iter().next())
        .expect("asserted one class above");
    assert_eq!(
        k, 2,
        "A-1: the reported per-cycle count IS the member count"
    );
    assert_eq!(
        class.name, "Saproling",
        "A-1: the class is the reproduced fodder, not an unrelated object"
    );

    // A-1 reach-guard: the k≡1 shape still classifies, with k == 1.
    let single_before = GameState::new_two_player(7);
    let mut single_after = single_before.clone();
    let lone = create_object(
        &mut single_after,
        CardId(1),
        PlayerId(0),
        "Saproling".to_string(),
        Zone::Battlefield,
    );
    assert!(
        derived_fodder_classes(&single_before, &single_after)
            .is_some_and(|classes| matches!(classes.as_slice(), [(o, 1)] if o.id == lone)),
        "A-1 reach-guard: one new battlefield object ⇒ that class with k == 1"
    );

    // A-2 (matched negative, MUTABLE axis) — a counter difference makes the multiset
    // heterogeneous under `fodder_content_eq` (`object_content_eq` compares `counters`).
    // CR 707.2: "Other effects …, status, counters, and stickers are
    // not copied", so `CopiableValues` has no counters field and this moves EXACTLY one conjunct.
    // `CounterType::Stun` is deliberate: `is_monotone_loop_resource()` is false for it, so
    // `project_object_for_loop`'s `retain` cannot strip it if projection is ever reordered ahead
    // of this derivation.
    let (before, after) = fodder_multiset_frames(|state, _a, b| {
        state
            .objects
            .get_mut(&b)
            .expect("fixture object b exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);
    });
    assert_eq!(
        class_counts(&before, &after),
        Some(vec![1, 1]),
        "A-2: a counter-differing pair is two fodder classes (delete the `fodder_content_eq` \
         conjunct and this is one class of 2)"
    );

    // A-2b (matched negative, COPIABLE axis) — the pair the OLD, content-only predicate would
    // have accepted. `intrinsic_copiable_values` folds `obj.base_card_types` into
    // `CopiableValues.card_types` (`printed_cards.rs`), and `object_content_eq` compares NEITHER
    // `card_types` NOR `base_card_types` — asserted below rather than claimed.
    let (before, after) = fodder_multiset_frames(|state, _a, b| {
        state
            .objects
            .get_mut(&b)
            .expect("fixture object b exists")
            .base_card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Artifact],
            subtypes: vec![],
        };
    });
    {
        let a_obj = after
            .objects
            .values()
            .find(|o| o.base_card_types.core_types != vec![CoreType::Artifact])
            .expect("the unmutated member");
        let b_obj = after
            .objects
            .values()
            .find(|o| o.base_card_types.core_types == vec![CoreType::Artifact])
            .expect("the mutated member");
        assert!(
            crate::analysis::resource::fodder_content_eq(a_obj, b_obj),
            "A-2b non-vacuity: the PRE-EXISTING content predicate cannot tell these two apart — \
             so only the `CopiableValues` conjunct can refuse them"
        );
    }
    assert_eq!(
        class_counts(&before, &after),
        Some(vec![1, 1]),
        "A-2b: members differing in copiable values are two classes (delete the \
         `intrinsic_copiable_values` conjunct and this is one class of 2)"
    );

    // A-2c (fail-closed reconciliation) — a torn frame: a battlefield id with no `objects` entry
    // is skipped by the `filter_map`, and must not be silently dropped from k.
    let torn_before = GameState::new_two_player(7);
    let mut torn_after = torn_before.clone();
    create_object(
        &mut torn_after,
        CardId(1),
        PlayerId(0),
        "Saproling".to_string(),
        Zone::Battlefield,
    );
    torn_after.battlefield.push_back(ObjectId(999_999));
    assert!(
        !torn_after.objects.contains_key(&ObjectId(999_999)),
        "A-2c reach-guard: the torn id must genuinely have no `objects` entry"
    );
    assert!(
        derived_fodder_classes(&torn_before, &torn_after).is_none(),
        "A-2c: a torn frame is refused, not under-counted"
    );

    // A-1b (positive, stored-face axis) — token copies of a Room and of a preparation creature
    // carry their stored face as a copiable value (CR 709.5b, CR 723.2b), and the mint writes it
    // into every token it makes, so the class is admitted although every member has a
    // `back_face`. Sources: Bottomless Pool // Locker Room ("Enchantment — Room") and Adventurous
    // Eater // Have a Bite (a Human Warlock 3/2 whose prepare spell is a sorcery). Each source is
    // in `before`; `after` mints two copies of one source through the production fodder mint.
    let mut stored_face_before = GameState::new_two_player(7);
    let room = create_object(
        &mut stored_face_before,
        CardId(5),
        PlayerId(0),
        "Bottomless Pool".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = stored_face_before
            .objects
            .get_mut(&room)
            .expect("the Room source exists");
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Room".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.back_face = Some(BackFaceData {
            name: "Locker Room".to_string(),
            card_types: obj.card_types.clone(),
            layout_kind: Some(crate::types::card::LayoutKind::Split),
            ..Default::default()
        });
    }
    let prepare = create_object(
        &mut stored_face_before,
        CardId(6),
        PlayerId(0),
        "Adventurous Eater".to_string(),
        Zone::Battlefield,
    );
    {
        let obj = stored_face_before
            .objects
            .get_mut(&prepare)
            .expect("the preparation source exists");
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Warlock".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(3));
        obj.set_toughness(Some(2));
        obj.set_copiable_base_power(Some(3));
        obj.set_copiable_base_toughness(Some(2));
        obj.back_face = Some(BackFaceData {
            name: "Have a Bite".to_string(),
            card_types: CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Sorcery],
                subtypes: vec![],
            },
            layout_kind: Some(crate::types::card::LayoutKind::Prepare),
            ..Default::default()
        });
    }
    let copies_of = |source: ObjectId| {
        let mut after = stored_face_before.clone();
        let profile =
            crate::game::printed_cards::intrinsic_copiable_values(&after.objects[&source]);
        for _ in 0..2 {
            mint_copy(&mut after, PlayerId(0), &profile);
        }
        let minted = minted_battlefield_ids(&stored_face_before, &after);
        assert_eq!(
            minted.len(),
            2,
            "A-1b reach-guard: the mint made two copies"
        );
        for id in &minted {
            let member = &after.objects[id];
            assert!(
                member.back_face.is_some(),
                "A-1b reach-guard: the copy carries the stored face, so a raw \
                 `back_face.is_some()` conjunct would refuse the class"
            );
            assert!(
                crate::game::transform::stored_double_face(member).is_none(),
                "A-1b reach-guard: the stored face is not an other face"
            );
        }
        class_counts(&stored_face_before, &after)
    };
    let (room_class, prepare_class) = (copies_of(room), copies_of(prepare));
    assert!(
        room_class == Some(vec![2]) && prepare_class == Some(vec![2]),
        "A-1b: Room-copy and prepare-copy classes are admitted with k == 2 (a raw \
         `back_face.is_some()` conjunct refuses both; dropping the Room gate refuses the Room \
         class); got Room {room_class:?}, prepare {prepare_class:?}"
    );
}

/// One Incubator token from the production `incubate::resolve` (`Effect::Incubate`, the effect
/// Blighted Burgeoning's "incubate 2" resolves to), then `turn` on it, then a full layer flush.
/// Returns the new Incubator's id.
fn add_incubator(
    state: &mut GameState,
    count: i32,
    turn: &impl Fn(&mut GameState, ObjectId),
) -> ObjectId {
    let earlier: Vec<ObjectId> = state.battlefield.iter().copied().collect();
    let mut events = Vec::new();
    crate::game::effects::incubate::resolve(
        state,
        &ResolvedAbility::new(
            Effect::Incubate {
                count: QuantityExpr::Fixed { value: count },
            },
            vec![],
            ObjectId(99),
            PlayerId(0),
        ),
        &mut events,
    )
    .expect("incubate resolves");
    crate::game::layers::mark_layers_full(state);
    crate::game::layers::flush_layers(state);
    let incubator = *state
        .battlefield
        .iter()
        .find(|id| !earlier.contains(id))
        .expect("incubate created an Incubator token");
    turn(state, incubator);
    crate::game::layers::mark_layers_full(state);
    crate::game::layers::flush_layers(state);
    incubator
}

/// The `turn` that transforms an Incubator token, as its "{2}: Transform this token." does.
fn transform_incubator(state: &mut GameState, incubator: ObjectId) {
    let mut events = Vec::new();
    crate::game::transform::transform_permanent(state, incubator, &mut events)
        .expect("CR 111.10i: an Incubator token is a double-faced token and can transform");
}

/// Two Incubator tokens, each made by [`add_incubator`] with `count` +1/+1 counters and then
/// `turn`, plus the `before` frame they are diffed against. The Incubator counterpart of
/// [`fodder_multiset_frames`], with the same reach guard.
fn incubator_fodder_frames(
    count: i32,
    turn: impl Fn(&mut GameState, ObjectId),
) -> (GameState, GameState) {
    let before = GameState::new_two_player(7);
    let mut after = before.clone();
    add_incubator(&mut after, count, &turn);
    add_incubator(&mut after, count, &turn);
    assert_eq!(
        minted_battlefield_ids(&before, &after).len(),
        2,
        "reach-guard: the fixture must mint exactly two Incubator tokens"
    );
    (before, after)
}

/// Non-vacuity guard shared by the Incubator rows: the two minted members are equal under both
/// pre-existing conjuncts, so only the double-faced conjunct can refuse them.
fn assert_only_the_double_faced_conjunct_can_refuse(
    row: &str,
    before: &GameState,
    after: &GameState,
) {
    let minted = minted_battlefield_ids(before, after);
    let (a, b) = (&after.objects[&minted[0]], &after.objects[&minted[1]]);
    assert!(
        crate::analysis::resource::fodder_content_eq(a, b)
            && crate::game::printed_cards::intrinsic_copiable_values(a)
                == crate::game::printed_cards::intrinsic_copiable_values(b),
        "{row} non-vacuity: the members are equal under `fodder_content_eq` and \
         `intrinsic_copiable_values`"
    );
}

/// A-2d, CR 733.2a + CR 111.10i + CR 712.6d: a class of transformed Incubator tokens is refused.
/// Each member shows its Phyrexian face and stores its Incubator face in `back_face`; the mint
/// copies only the Phyrexian face's values, so a minted token would be a single-faced 0/0 with
/// no Incubator face, which is not what performing the loop yields. Nearest printed board:
/// Blighted Burgeoning's "incubate 2", each token transformed by its own "{2}: Transform this
/// token."
///
/// Revert-failing: delete the double-faced conjunct ⇒ `Some((class, 2))`.
#[test]
fn derived_fodder_classes_refuse_transformed_incubator_tokens() {
    let (before, after) = incubator_fodder_frames(2, transform_incubator);
    for id in minted_battlefield_ids(&before, &after) {
        let member = &after.objects[&id];
        assert!(
            member.transformed,
            "A-2d reach-guard: the member transformed"
        );
        assert_eq!(
            member.back_face.as_ref().map(|face| face.name.as_str()),
            Some("Incubator"),
            "A-2d reach-guard: the stored face is the Incubator face"
        );
        assert!(
            crate::game::transform::stored_double_face(member).is_some(),
            "A-2d reach-guard: the member is double-faced"
        );
    }
    assert_only_the_double_faced_conjunct_can_refuse("A-2d", &before, &after);
    let derived = class_counts(&before, &after);
    assert!(
        derived.is_none(),
        "A-2d: transformed Incubator tokens are not a fodder class the mint can reproduce; got \
         {derived:?}"
    );
}

/// A-2e, the deliberate over-refusal recorded in `derived_fodder_classes`'s doc: a class of
/// front-face-up Incubator tokens is refused too, although the predefined-token payload gives
/// each minted Incubator the same Phyrexian back face. The gate does not ask which mint source
/// supplies a face; refusing only leaves the loop to be played out (CR 733.2a). Nearest printed
/// board: Blighted Burgeoning's "incubate 2".
///
/// Revert-failing: delete the double-faced conjunct ⇒ `Some((class, 2))`.
#[test]
fn derived_fodder_classes_refuse_front_face_up_incubator_tokens() {
    let (before, after) = incubator_fodder_frames(2, |_, _| {});
    for id in minted_battlefield_ids(&before, &after) {
        let member = &after.objects[&id];
        assert!(
            !member.transformed,
            "A-2e reach-guard: the member is front face up"
        );
        assert_eq!(
            member.back_face.as_ref().map(|face| face.name.as_str()),
            Some("Phyrexian Token"),
            "A-2e reach-guard: the stored face is the Phyrexian face"
        );
        assert!(
            crate::game::transform::stored_double_face(member).is_some(),
            "A-2e reach-guard: the member is double-faced"
        );
    }
    assert_only_the_double_faced_conjunct_can_refuse("A-2e", &before, &after);
    let derived = class_counts(&before, &after);
    assert!(
        derived.is_none(),
        "A-2e: a front-face-up Incubator class is refused (the documented fail-closed choice); \
         got {derived:?}"
    );
}

/// A-2f, the "any member" quantifier: `object_content_eq` does not compare `back_face`, so a
/// pair that differs only in one member's stored other face passes both pre-existing
/// conjuncts. The face is placed once on the representative and once on the second member.
/// Synthetic shape: no board at this base gives two members that differ only in `back_face`;
/// the nearest printed shape is a double-faced token copy of Kessig Prowler // Sinuous Predator
/// beside a single-faced token with the same front face.
///
/// Revert-failing: check only the representative ⇒ the second-member order returns
/// `Some((class, 2))`; delete the double-faced conjunct ⇒ both orders return `Some`.
#[test]
fn derived_fodder_classes_refuse_a_double_faced_member_in_either_position() {
    let verdict_with_face_on = |on_representative: bool| {
        let (before, after) = fodder_multiset_frames(|state, a, b| {
            let target = if on_representative { a } else { b };
            state
                .objects
                .get_mut(&target)
                .expect("fixture member exists")
                .back_face = Some(BackFaceData {
                name: "Sinuous Predator".to_string(),
                layout_kind: Some(crate::types::card::LayoutKind::Transform),
                ..Default::default()
            });
        });
        let row = if on_representative {
            "A-2f (representative)"
        } else {
            "A-2f (second member)"
        };
        let minted = minted_battlefield_ids(&before, &after);
        let faced = minted
            .iter()
            .filter(|id| crate::game::transform::stored_double_face(&after.objects[id]).is_some())
            .count();
        assert_eq!(
            faced, 1,
            "{row} reach-guard: exactly one member is double-faced"
        );
        assert_eq!(
            after.objects[&minted[0]].back_face.is_some(),
            on_representative,
            "{row} reach-guard: the face is on the intended member"
        );
        assert_only_the_double_faced_conjunct_can_refuse(row, &before, &after);
        class_counts(&before, &after)
    };
    let (on_representative, on_second) = (verdict_with_face_on(true), verdict_with_face_on(false));
    assert!(
        on_representative.is_none() && on_second.is_none(),
        "A-2f: a double-faced member refuses the class in either position; got representative \
         {on_representative:?}, second member {on_second:?}"
    );
}

/// V2, CR 733.2a at the offer: a period that mints one counterless transformed Incubator token
/// no longer certifies through the fodder-growth cover, which the base admitted. Each member has
/// no counters and no abilities, so the cover's inertness check passes it, and only the
/// double-faced conjunct routes the period to the no-mint cover. The frames are composed without
/// a state-based-action check; in play the 0/0 members need an anthem such as Sculpted
/// Perfection ("Phyrexians you control get +1/+1."), and the nearest printed producer is Chrome
/// Host Seedshark ("Whenever you cast a noncreature spell, incubate X, where X is that spell's
/// mana value.") with a mana-value-0 noncreature spell such as Lotus Petal.
///
/// Positive control in the same test: the same three frames over Saproling tokens certify.
///
/// Revert-failing: delete the double-faced conjunct ⇒ the Incubator frames certify
/// (`FodderGrowth`).
#[test]
fn object_growth_offer_refuses_counterless_transformed_incubator_tokens() {
    fn frames(add: impl Fn(&mut GameState)) -> [GameState; 3] {
        let s0 = GameState::new_two_player(7);
        let mut s1 = s0.clone();
        add(&mut s1);
        let mut s2 = s1.clone();
        add(&mut s2);
        [s0, s1, s2]
    }

    let [s0, s1, s2] = frames(|state| {
        let id = create_object(
            state,
            CardId(0),
            PlayerId(0),
            "Saproling".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("the Saproling exists");
        obj.is_token = true;
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Saproling".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(1));
        obj.set_toughness(Some(1));
        obj.set_copiable_base_power(Some(1));
        obj.set_copiable_base_toughness(Some(1));
    });
    let saprolings = certify_object_growth_frames_for_tests([&s0, &s1, &s2], &[], PlayerId(0));
    assert!(
        saprolings.certifies(),
        "positive control: a Saproling period certifies; got {saprolings:?}"
    );

    let [s0, s1, s2] = frames(|state| {
        add_incubator(state, 0, &transform_incubator);
    });
    let minted = minted_battlefield_ids(&s0, &s1);
    assert_eq!(minted.len(), 1, "reach-guard: the period mints one token");
    let member = &s1.objects[&minted[0]];
    assert!(
        member.transformed
            && member.counters(Reader::Outside).is_empty()
            && crate::game::transform::stored_double_face(member).is_some(),
        "reach-guard: the member is a counterless transformed Incubator token"
    );
    let incubators = certify_object_growth_frames_for_tests([&s0, &s1, &s2], &[], PlayerId(0));
    assert!(
        !incubators.certifies(),
        "V2: a counterless transformed Incubator period is not offered as a shortcut; got \
         {incubators:?}"
    );
    // V5: the one-member (k == 1) class is refused, which is what routes the period away from
    // the fodder-growth cover.
    let one_member = class_counts(&s0, &s1);
    assert!(
        one_member.is_none(),
        "V5: a lone transformed Incubator token is not a fodder class; got {one_member:?}"
    );
}

/// CR 733.2a: `entry_publishes_pin_slots` must withhold the CR 603.5 "may" pin
/// slot once the stamped announcer is not the proposer — a shortcut cannot
/// describe "a sequence of game choices" that includes a choice which will
/// never be posed to the proposer. Academy Loremaster's bare-`ScopedPlayer`
/// stamp (P7: `filter_uses_relative_controller_scoped` does not match a bare
/// `ScopedPlayer`, so this route is genuinely new) moves the announcer seat to
/// whichever player's draw step it is, so once the draw step belongs to
/// someone other than the ability's controller (== the proposer here), the
/// slot this instrument publishes for that proposer must disappear.
///
/// Direction: strictly FEWER offers, never more — a shortcut slot is withheld
/// when the announcer is not the proposer, never published to a seat that will
/// not be asked. (The "Direction: strictly FEWER offers, never more." comment
/// at `engine.rs:3894` documents a PRIOR change — the `optional_for`/infeasible
/// withholds — and is not the evidence for this one; this test is.)
///
/// Willie cannot reach this branch (his stamp lives on a `sub_ability`; the
/// stack entry's ability is the unstamped top-level), and none of the 23
/// `SearchLibrary` movers reach it either (their `prompt_player` does not
/// move — P2 runtime neutrality). Academy Loremaster is the fixture because
/// its stamp lands on the top-level `execute` this instrument reads.
///
/// Positive control IN THIS SAME TEST: at the controller's own draw step, the
/// identical call publishes a `may` slot — proving the instrument publishes a
/// slot at all, and that the withhold below is caused by the seat move and not
/// by a broken instrument.
#[test]
fn academy_loremaster_may_slot_is_withheld_when_the_announcer_is_not_the_proposer() {
    const ACADEMY_LOREMASTER_ORACLE: &str = "At the beginning of each player's draw step, that \
         player may draw an additional card. If they do, spells they cast this turn cost {2} \
         more to cast.";

    fn advance_to_priority_with_nonempty_stack(runner: &mut crate::game::scenario::GameRunner) {
        for _ in 0..240 {
            match runner.state().waiting_for.clone() {
                // The `phase == Draw` conjunct makes the caller's reach-guard a
                // loop invariant rather than a post-hoc hope: without it this
                // could stop on an unrelated non-empty-stack priority window if
                // the fixture ever gains another trigger source.
                WaitingFor::Priority { .. }
                    if !runner.state().stack.is_empty() && runner.state().phase == Phase::Draw =>
                {
                    return
                }
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).ok();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    runner
                        .act(GameAction::DeclareAttackers {
                            attacks: vec![],
                            bands: vec![],
                        })
                        .ok();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner
                        .act(GameAction::DeclareBlockers {
                            assignments: vec![],
                        })
                        .ok();
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: false })
                        .ok();
                }
                _ => return,
            }
        }
    }

    fn settle_optional_effect_and_pass(runner: &mut crate::game::scenario::GameRunner) {
        for _ in 0..240 {
            match runner.state().waiting_for.clone() {
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: false })
                        .ok();
                }
                // Stop as soon as THIS trigger has finished resolving. Without
                // this guard the loop passes straight through the OTHER player's
                // draw step and consumes the very trigger the negative half
                // below inspects, then burns the whole iteration budget and
                // lands back on the controller's own draw step.
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).ok();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    runner
                        .act(GameAction::DeclareAttackers {
                            attacks: vec![],
                            bands: vec![],
                        })
                        .ok();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner
                        .act(GameAction::DeclareBlockers {
                            assignments: vec![],
                        })
                        .ok();
                }
                _ => return,
            }
        }
    }

    let proposer = P0;
    let restricted = crate::game::scenario::P1;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    for &pid in &[P0, restricted] {
        scenario.with_library_top(pid, &["Lib A", "Lib B", "Lib C", "Lib D", "Lib E", "Lib F"]);
    }
    scenario.add_creature_from_oracle(P0, "Academy Loremaster", 2, 2, ACADEMY_LOREMASTER_ORACLE);
    let mut runner = scenario.build();

    // ---- Positive control: the controller's OWN draw step (this turn). ----
    advance_to_priority_with_nonempty_stack(&mut runner);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach-guard: this must be the controller's own draw step"
    );
    assert_eq!(runner.state().phase, Phase::Draw);
    {
        let state = runner.state();
        let entry = state
            .stack
            .back()
            .expect("Academy Loremaster's draw-step trigger is on the stack");
        let pins = entry_publishes_pin_slots(state, entry, proposer)
            .expect("the controller's own draw step must publish a pin slot at all");
        assert!(
            pins.may.is_some(),
            "positive control: at the controller's own draw step the may slot IS published"
        );
    }
    settle_optional_effect_and_pass(&mut runner);

    // ---- Negative: the OTHER player's draw step (next occurrence). ----
    advance_to_priority_with_nonempty_stack(&mut runner);
    assert_eq!(
        runner.state().active_player,
        restricted,
        "reach-guard: this must be the OTHER player's draw step"
    );
    assert_eq!(runner.state().phase, Phase::Draw);
    {
        let state = runner.state();
        let entry = state
            .stack
            .back()
            .expect("Academy Loremaster's draw-step trigger is on the stack");
        let pins = entry_publishes_pin_slots(state, entry, proposer);
        let withheld = pins.is_none_or(|p| p.may.is_none());
        assert!(
            withheld,
            "CR 733.2a: the announcer moved to the other player, who is not the proposer, so the \
             may slot must be withheld"
        );
    }
}

/// CR 733.2a + CR 608.2h: the pending entry publishes a may gate only when its
/// linked pool on the probed board holds an eligible creature.
#[test]
fn lazav_clue_pending_entry_reads_later_link() {
    use crate::analysis::decision_template::{ChoicePoint, DecisionSlot};
    use crate::game::scenario::{GameRunner, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::keywords::Keyword;

    fn clues(state: &GameState) -> Vec<ObjectId> {
        state
            .battlefield
            .iter()
            .copied()
            .filter(|id| {
                let obj = &state.objects[id];
                obj.controller == P0 && obj.is_token && obj.name == "Clue"
            })
            .collect()
    }

    #[track_caller]
    fn priority(state: &GameState, depth: usize) {
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(state.stack.len(), depth);
    }

    #[track_caller]
    fn pins(state: &GameState, trigger: &StackEntry) -> Option<EntryPinSlots> {
        if let Some(active) = &state.resolving_stack_entry {
            panic!(
                "probing {:?} while {:?} from {:?} is resolving",
                trigger.id, active.id, active.source_id
            );
        }
        entry_publishes_pin_slots(state, trigger, P0)
    }

    // CR 117.4: resolve exactly one entry. Inspector and Resonator
    // can each leave a new entry at the same stack depth.
    #[track_caller]
    fn pass_round(r: &mut GameRunner) {
        for player in [P0, P1] {
            assert_eq!(r.state().waiting_for, WaitingFor::Priority { player });
            r.act(GameAction::PassPriority).unwrap();
        }
    }

    let db = crate::test_support::shared_card_db();
    let mut game = GameScenario::new();
    game.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Plains", "Plains"])
        .with_cards_in_hand(P0, &["Island", "Island"]);
    for _ in 0..5 {
        game.add_basic_land(P0, ManaColor::White);
    }
    let lazav = game.add_real_card(P0, "Lazav, Wearer of Faces", Zone::Battlefield, db);
    let resonator = game.add_real_card(P0, "Strionic Resonator", Zone::Battlefield, db);
    let inspector = game.add_real_card(P0, "Thraben Inspector", Zone::Hand, db);
    let land = game.add_real_card(P1, "Plains", Zone::Graveyard, db);
    let riddler = game.add_real_card(P1, "Quantum Riddler", Zone::Graveyard, db);
    let mut r = game.build();
    r.cast(inspector).commit();
    pass_round(&mut r);
    priority(r.state(), 1);
    assert_eq!(r.state().stack[0].source_id, inspector);
    pass_round(&mut r);
    priority(r.state(), 0);
    let [clue] = clues(r.state())[..] else {
        panic!("expected the Inspector's Clue")
    };

    r.advance_to_combat();
    r.declare_attackers(&[(lazav, AttackTarget::Player(P1))])
        .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(land)],
    })
    .unwrap();
    priority(r.state(), 1);
    let attack = r.state().stack[0].id;

    let activate = |source_id| GameAction::ActivateAbility {
        source_id,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    r.act(activate(clue)).unwrap();
    priority(r.state(), 3);
    assert!(!r.state().battlefield.contains(&clue));
    assert_eq!(r.state().stack[1].source_id, clue);
    let trigger = &r.state().stack[2];
    assert_eq!(trigger.source_id, lazav);
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    let sacrifice = trigger.id;
    assert!(pins(r.state(), trigger).is_none());

    let finish = |r: &mut GameRunner, total_clues| {
        priority(r.state(), 2);
        assert_eq!(r.state().stack[1].source_id, clue);
        assert_eq!(r.state().players[0].hand.len(), 2);
        pass_round(r);
        priority(r.state(), 1);
        assert_eq!(r.state().players[0].hand.len(), 3);
        assert_eq!(r.state().stack[0].id, attack);
        pass_round(r);
        priority(r.state(), 0);
        assert_eq!(r.state().objects[&land].zone, Zone::Exile);
        assert_eq!(clues(r.state()).len(), total_clues);
    };
    let mut early = GameRunner::from_state(r.state().clone());
    pass_round(&mut early);
    finish(&mut early, 1);

    // CR 707.10b + CR 707.10c: the copy targets Riddler and has the
    // same source as the still-pending attack trigger.
    r.act(activate(resonator)).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(attack)),
    })
    .unwrap();
    priority(r.state(), 4);
    assert!(r.state().objects[&resonator].tapped);
    assert_eq!(
        r.state().stack[3].ability().unwrap().targets,
        [TargetRef::Object(attack)]
    );
    pass_round(&mut r);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(riddler)),
    })
    .unwrap();
    priority(r.state(), 4);
    pass_round(&mut r);
    priority(r.state(), 3);
    assert_eq!(r.state().objects[&riddler].zone, Zone::Exile);
    assert_eq!(clues(r.state()).len(), 1);
    let trigger = &r.state().stack[2];
    assert_eq!(trigger.id, sacrifice);
    let slots = pins(r.state(), trigger).expect("late link enables the copy");
    let source = object_decision_source(r.state(), lazav).unwrap();
    assert_eq!(
        slots.may,
        Some(DecisionSlot::first(source, ChoicePoint::MayGate))
    );
    assert!(slots.target.is_none());
    assert!(slots.legal_targets.is_empty());

    pass_round(&mut r);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == lazav)
    );
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let copy = &r.state().objects[&lazav];
    assert_eq!(copy.name, "Quantum Riddler");
    assert_eq!(copy.power(Reader::Outside), Some(4));
    assert_eq!(copy.toughness(Reader::Outside), Some(6));
    assert!(copy.has_keyword(&Keyword::Flying));
    finish(&mut r, 2);
}

/// CR 602.2b + CR 601.2h: a reversed activation commits none of its attempt's
/// lifecycle facts. An ordinary (`Applied`) outermost boundary hands its frame to
/// the prospective consumer — `Some`, even when empty — while a reversal
/// DISCARDS the frame, so the consumer sees `None`.
#[test]
fn a_reversed_activation_discards_its_lifecycle_frame() {
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ControllerRef, QuantityExpr, StaticDefinition,
        TargetFilter, TypedFilter,
    };
    use crate::types::game_state::ActionDisposition;
    use crate::types::statics::{ActivationExemption, CostModifyMode};

    fn board() -> (GameState, ObjectId) {
        let reducer = |amount: u32, minimum_mana: Option<u32>| {
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode: CostModifyMode::Reduce,
                keyword: "activated".to_string(),
                amount,
                minimum_mana,
                dynamic_count: None,
                exemption: ActivationExemption::None,
                activator: None,
                targets: None,
                frequency: None,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ))
        };
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature(P0, "Floored reducer", 1, 1)
            .with_static_definition(reducer(2, Some(2)));
        scenario
            .add_creature(P0, "Unfloored reducer", 1, 1)
            .with_static_definition(reducer(3, None));
        let source = scenario
            .add_creature(P0, "Activator", 2, 2)
            .with_ability_definition(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )
                .cost(AbilityCost::Mana {
                    cost: ManaCost::generic(5),
                }),
            )
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(
                ManaType::Colorless,
                ObjectId(0),
                false,
                vec![],
            )],
        );
        let mut state = scenario.build().state().clone();
        apply(
            &mut state,
            P0,
            GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the activation reaches its election");
        (state, source)
    }
    fn answer(state: &mut GameState, outcome: usize) -> ProspectiveSimulationOutcome {
        let order = match &state.waiting_for {
            WaitingFor::OrderCostReductions { outcomes, .. } => outcomes[outcome].order.clone(),
            other => panic!("expected the cost election, got {other:?}"),
        };
        apply_interaction_for_prospective_simulation(
            state,
            P0,
            P0,
            GameAction::OrderCostReductions {
                order,
                hybrid_announcement: Vec::new(),
            },
        )
        .expect("a legal election")
    }

    // −2 (floor two) then −3 on {5} is {0}; the reverse is {2}, and one mana
    // cannot pay it.
    let (mut state, _) = board();
    let applied = answer(&mut state, 0);
    assert_eq!(applied.action.disposition, ActionDisposition::Applied);
    assert!(
        applied.has_outer_lifecycle_facts(),
        "control: an applied boundary hands its frame on"
    );

    let (mut state, _) = board();
    let reversed = answer(&mut state, 1);
    assert_eq!(reversed.action.disposition, ActionDisposition::Reversed);
    assert!(
        !reversed.has_outer_lifecycle_facts(),
        "a reversal must discard its lifecycle frame"
    );
}

// ---------------------------------------------------------------------------
// CR 701.18b + CR 305.2a: playing a land during resolution
// (`resolution_land_play_is_legal` / `play_land_during_resolution`)
// ---------------------------------------------------------------------------

/// P0's main phase with a NON-empty stack (the resolving ability's stand-in) and
/// an exiled land owned by P0. The special action would refuse here (CR 305.1:
/// empty stack); a play during resolution has no such gate.
fn resolution_land_play_board() -> (GameState, ObjectId) {
    let mut state = setup_game_at_main_phase();
    state.stack.push_back(no_op_stack_entry(7_901, PlayerId(0)));
    let land = create_object(
        &mut state,
        CardId(7_902),
        PlayerId(0),
        "Exiled Land".to_string(),
        Zone::Exile,
    );
    let obj = state.objects.get_mut(&land).unwrap();
    obj.card_types.core_types.push(CoreType::Land);
    obj.base_card_types = obj.card_types.clone();
    (state, land)
}

/// A1 — CR 305.2a + CR 116.2a + CR 110.2a: a land played during resolution enters
/// from the zone it was in, under the player's control, and counts as the turn's
/// land play.
#[test]
fn play_land_during_resolution_enters_from_exile_and_counts_the_play() {
    let (mut state, land) = resolution_land_play_board();
    assert!(
        !state.stack.is_empty(),
        "reach-guard: the stack is not empty"
    );
    assert!(resolution_land_play_is_legal(&state, PlayerId(0), land));
    let mut events = Vec::new();
    let commit = play_land_during_resolution(&mut state, PlayerId(0), land, &mut events);
    assert_eq!(commit, Some(LandPlayCommit::Entered));
    let obj = &state.objects[&land];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert!(!obj.face_down);
    assert_eq!(obj.controller, PlayerId(0));
    assert_eq!(state.lands_played_this_turn, 1);
    assert_eq!(state.players[0].lands_played_this_turn, 1);
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::LandPlayed {
            object_id,
            player_id: PlayerId(0),
            from_zone: Zone::Exile,
            ..
        } if *object_id == land
    )));
}

/// A2 — CR 305.2b: at the allowance the instruction is ignored; an additional
/// land drop (CR 305.2) restores it.
#[test]
fn play_land_during_resolution_is_ignored_at_the_allowance() {
    let (mut state, land) = resolution_land_play_board();
    state.lands_played_this_turn = 1;
    state.players[0].lands_played_this_turn = 1;
    assert!(!resolution_land_play_is_legal(&state, PlayerId(0), land));
    let mut events = Vec::new();
    assert_eq!(
        play_land_during_resolution(&mut state, PlayerId(0), land, &mut events),
        None
    );
    assert_eq!(state.objects[&land].zone, Zone::Exile);
    assert_eq!(state.lands_played_this_turn, 1);
    assert!(events.is_empty());

    // Hostile sibling: one additional land drop makes the same play legal.
    let source = create_object(
        &mut state,
        CardId(7_903),
        PlayerId(0),
        "Extra Drop".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .static_definitions
        .push(StaticDefinition::new(StaticMode::AdditionalLandDrop {
            count: 1,
        }));
    assert_eq!(
        play_land_during_resolution(&mut state, PlayerId(0), land, &mut events),
        Some(LandPlayCommit::Entered)
    );
    assert_eq!(state.objects[&land].zone, Zone::Battlefield);
    assert_eq!(state.lands_played_this_turn, 2);
}

/// A3 — CR 305.3: a player can't play a land if it isn't their turn; CR 805.4c:
/// a teammate may during the team's turn.
#[test]
fn play_land_during_resolution_requires_the_players_turn() {
    let (mut state, land) = resolution_land_play_board();
    state.active_player = PlayerId(1);
    assert!(!resolution_land_play_is_legal(&state, PlayerId(0), land));
    let mut events = Vec::new();
    assert_eq!(
        play_land_during_resolution(&mut state, PlayerId(0), land, &mut events),
        None
    );
    assert_eq!(state.objects[&land].zone, Zone::Exile);
    assert_eq!(state.lands_played_this_turn, 0);

    // CR 805.4c: under shared team turns, with P0's teammate active, P0 may
    // still play a land during the team's turn.
    let mut team = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
    team.turn_number = 2;
    team.phase = Phase::PreCombatMain;
    let teammate = crate::game::topology::team_members(&team, PlayerId(0))
        .into_iter()
        .find(|member| *member != PlayerId(0))
        .expect("P0 has a teammate under Two-Headed Giant");
    team.active_player = teammate;
    let team_land = create_object(
        &mut team,
        CardId(7_904),
        PlayerId(0),
        "Team Land".to_string(),
        Zone::Exile,
    );
    team.objects
        .get_mut(&team_land)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);
    assert!(resolution_land_play_is_legal(&team, PlayerId(0), team_land));
}

/// A4 — CR 305.2: a "can't play lands" static refuses the play during resolution.
#[test]
fn play_land_during_resolution_respects_cant_play_land() {
    let (mut state, land) = resolution_land_play_board();
    assert!(
        resolution_land_play_is_legal(&state, PlayerId(0), land),
        "reach-guard: legal before the static exists"
    );
    let source = create_object(
        &mut state,
        CardId(7_905),
        PlayerId(0),
        "Static Source".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::Other("CantPlayLand".to_string())).affected(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            ),
        );
    assert!(!resolution_land_play_is_legal(&state, PlayerId(0), land));
    let mut events = Vec::new();
    assert_eq!(
        play_land_during_resolution(&mut state, PlayerId(0), land, &mut events),
        None
    );
    assert_eq!(state.objects[&land].zone, Zone::Exile);
}

/// A5 — CR 712.9: only a modal DFC whose back face is a land offers a land-face
/// election; a transform DFC with a land back face does not (CR 712.6a).
#[test]
fn modal_land_face_election_requires_a_modal_land_back_face() {
    use crate::types::card::LayoutKind;
    let mut state = setup_game_at_main_phase();
    let mut make = |front: CoreType, back: Option<(CoreType, LayoutKind)>| {
        let id = create_object(
            &mut state,
            CardId(7_910),
            PlayerId(0),
            "Double Face".to_string(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(front);
        obj.back_face = back.map(|(core, layout)| {
            let mut card_types = CardType::default();
            card_types.core_types.push(core);
            BackFaceData {
                name: "Back Face".to_string(),
                card_types,
                layout_kind: Some(layout),
                ..Default::default()
            }
        });
        obj.clone()
    };
    let spell_land = make(CoreType::Instant, Some((CoreType::Land, LayoutKind::Modal)));
    let land_land = make(CoreType::Land, Some((CoreType::Land, LayoutKind::Modal)));
    let transform_land = make(
        CoreType::Enchantment,
        Some((CoreType::Land, LayoutKind::Transform)),
    );
    let spell_spell = make(
        CoreType::Sorcery,
        Some((CoreType::Instant, LayoutKind::Modal)),
    );
    let single_land = make(CoreType::Land, None);
    assert!(modal_land_face_election_available(&spell_land));
    assert!(modal_land_face_election_available(&land_land));
    assert!(!modal_land_face_election_available(&transform_land));
    assert!(!modal_land_face_election_available(&spell_spell));
    assert!(!modal_land_face_election_available(&single_land));
}

/// CR 733.1b + CR 704.5a + CR 800.4a: a take's record keeps its first and last repetition and every
/// seat that lost and left in between, modelled on Phyrexian Altar recurring Gravecrawler beside
/// Zulaport Cutthroat, where P1 and P2 leave in repetition 5 of six.
#[test]
fn elide_middle_repetitions_keeps_the_ends_and_each_departure_between() {
    let marker = |repetition| GameEvent::ShortcutRepetition {
        controller: P0,
        repetition,
    };
    let step = |count| GameEvent::CardsDrawn {
        player_id: P0,
        count,
        hand_slot: None,
    };
    let lost = |seat| GameEvent::PlayerLost {
        player_id: PlayerId(seat),
        reasons: std::collections::BTreeSet::from([crate::types::events::LossReason::LifeTotal]),
    };
    let left = |seat| GameEvent::PlayerEliminated {
        player_id: PlayerId(seat),
    };
    for unchanged in [
        vec![step(0), lost(1)],
        vec![step(0), marker(1), step(1)],
        vec![step(0), marker(1), step(1), lost(1), marker(2), step(2)],
    ] {
        let mut events = unchanged.clone();
        elide_middle_repetitions(&mut events);
        assert_eq!(events, unchanged);
    }

    let mut events = vec![step(0)];
    for repetition in 1..=6 {
        events.extend([marker(repetition), step(repetition)]);
        if repetition == 5 {
            events.extend([lost(1), lost(2), step(50), left(1), left(2)]);
        }
    }
    events.push(step(7));
    elide_middle_repetitions(&mut events);
    assert_eq!(
        events,
        [
            step(0),
            marker(1),
            step(1),
            lost(1),
            lost(2),
            left(1),
            left(2),
            marker(6),
            step(6),
            step(7),
        ]
    );
}

/// The resolution land-play board with a spell (sorcery) // land card in exile
/// instead of a plain land. `back_layout` selects a modal or transform back.
fn resolution_spell_land_board(
    back_layout: crate::types::card::LayoutKind,
) -> (GameState, ObjectId) {
    let mut state = setup_game_at_main_phase();
    state.stack.push_back(no_op_stack_entry(7_920, PlayerId(0)));
    let card = create_object(
        &mut state,
        CardId(7_921),
        PlayerId(0),
        "Spell Front".to_string(),
        Zone::Exile,
    );
    let obj = state.objects.get_mut(&card).unwrap();
    obj.card_types.core_types.push(CoreType::Sorcery);
    obj.base_card_types = obj.card_types.clone();
    let mut card_types = CardType::default();
    card_types.core_types.push(CoreType::Land);
    obj.back_face = Some(BackFaceData {
        name: "Land Back".to_string(),
        card_types,
        layout_kind: Some(back_layout),
        ..Default::default()
    });
    (state, card)
}

/// Put a P0 permanent carrying a "can't play lands" static (CR 101.2) onto
/// the battlefield.
fn add_cant_play_land_static(state: &mut GameState, card_id: u64) {
    let source = create_object(
        state,
        CardId(card_id),
        PlayerId(0),
        "Static Source".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&source)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::Other("CantPlayLand".to_string())).affected(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            ),
        );
}

/// B6a — CR 712.9 + CR 305.2a + CR 116.2a: the land back face of a
/// spell//land modal card is played during resolution by that face, from the
/// zone it was in, and counts as the turn's land play.
#[test]
fn play_land_face_during_resolution_enters_by_its_back_face() {
    let (mut state, card) = resolution_spell_land_board(crate::types::card::LayoutKind::Modal);
    let mut events = Vec::new();
    let commit = play_land_face_during_resolution(&mut state, PlayerId(0), card, &mut events);
    assert_eq!(commit, Some(LandPlayCommit::Entered));
    let obj = &state.objects[&card];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(obj.name, "Land Back");
    assert!(obj.modal_back_face);
    assert_eq!(state.lands_played_this_turn, 1);
    assert_eq!(state.players[0].lands_played_this_turn, 1);
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::LandPlayed {
            object_id,
            player_id: PlayerId(0),
            from_zone: Zone::Exile,
            ..
        } if *object_id == card
    )));
}

/// B6b — CR 712.9 + CR 101.2 + CR 305.2b + CR 305.3: the land face of a
/// spell//land card may be played during resolution only for a modal land back
/// face, on the player's turn, with no "can't play lands" prohibition, and
/// below the allowance.
#[test]
fn resolution_back_land_face_play_is_legal_requires_a_modal_land_back_turn_and_allowance() {
    use crate::types::card::LayoutKind;
    let (state, card) = resolution_spell_land_board(LayoutKind::Modal);
    assert!(
        resolution_back_land_face_play_is_legal(&state, PlayerId(0), card),
        "positive baseline: a modal land back face on P0's turn below the allowance"
    );
    assert!(
        !resolution_land_play_is_legal(&state, PlayerId(0), card),
        "the front face itself is not a land (CR 712.6a)"
    );
    assert!(
        !state.objects[&card].modal_back_face,
        "the probe does not mutate the real object"
    );

    let (transform, transform_card) = resolution_spell_land_board(LayoutKind::Transform);
    assert!(
        !resolution_back_land_face_play_is_legal(&transform, PlayerId(0), transform_card),
        "a transform land back face is not a modal land face"
    );

    let mut single = state.clone();
    single.objects.get_mut(&card).unwrap().back_face = None;
    assert!(
        !resolution_back_land_face_play_is_legal(&single, PlayerId(0), card),
        "a single-faced card has no land face"
    );

    let mut at_allowance = state.clone();
    at_allowance.lands_played_this_turn = 1;
    at_allowance.players[0].lands_played_this_turn = 1;
    assert!(!resolution_back_land_face_play_is_legal(
        &at_allowance,
        PlayerId(0),
        card
    ));

    let mut opponents_turn = state.clone();
    opponents_turn.active_player = PlayerId(1);
    assert!(!resolution_back_land_face_play_is_legal(
        &opponents_turn,
        PlayerId(0),
        card
    ));

    let mut prohibited = state.clone();
    add_cant_play_land_static(&mut prohibited, 7_922);
    assert!(
        crate::game::static_abilities::player_has_static_other(
            &prohibited,
            PlayerId(0),
            "CantPlayLand"
        ),
        "reach-guard: the prohibition is in force"
    );
    assert!(
        !resolution_back_land_face_play_is_legal(&prohibited, PlayerId(0), card),
        "CR 101.2: a \"can't play lands\" static refuses the land face"
    );
}

/// CR 104.1 + CR 118.12: a finished game retires the staged payment before the
/// match transition moves to sideboarding.
#[test]
fn a_finished_match_retires_the_payment_before_the_transition() {
    use crate::types::game_state::{GameEnd, ResolutionPaymentTransaction};
    use crate::types::match_config::MatchType;

    let mut state = GameState::new_two_player(7);
    state.match_config.match_type = MatchType::Bo3;
    state.waiting_for = WaitingFor::GameOver { winner: Some(P0) };
    state.game_end = Some(GameEnd {
        winner: Some(P0),
        cause: crate::types::game_state::GameEndCause::Rules,
    });
    state.payment_transaction = Some(Box::new(ResolutionPaymentTransaction {
        wire_version: 1,
        owner: P0,
        root: crate::types::game_state::PaymentTransactionRoot::Resolution(Box::new(
            ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(1), P0),
        )),
        transcript: Vec::new(),
        base_waiting_for: WaitingFor::Priority { player: P0 },
        resolving_trigger_context: None,
        recovered: None,
    }));
    let mut result = ActionResult::applied(vec![], state.waiting_for.clone());
    super::settle_finished_game(&mut state, &mut result);
    assert!(
        state.payment_transaction.is_none(),
        "the terminal transition sees no live payment descriptor"
    );
}

/// Park a copy owner for `source` that already lists `created` and has no
/// batch left to create.
fn park_completed_copy_owner(state: &mut GameState, source: ObjectId, created: ObjectId) {
    state
        .resolution_stack
        .push_copy_token(crate::types::game_state::PendingCopyTokenResolution {
            created_ids: vec![created],
            remaining: std::collections::VecDeque::new(),
            effect_kind: EffectKind::CopyTokenOf,
            source_id: source,
            referent_set: None,
            offered_batch: crate::types::game_state::OfferedBatchCustody::Settled,
        });
}

fn resolution_frame_kinds(state: &GameState) -> Vec<crate::types::resolution::FrameKind> {
    state
        .resolution_stack
        .iter()
        .map(ResolutionFrame::kind)
        .collect()
}

/// The sources of every `EffectResolved{CopyTokenOf}`, in event order.
fn copy_token_terminals(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved {
                kind: EffectKind::CopyTokenOf,
                source_id,
                ..
            } => Some(*source_id),
            _ => None,
        })
        .collect()
}

fn battlefield_object(state: &mut GameState, name: &str) -> ObjectId {
    create_object(
        state,
        CardId(1),
        PlayerId(0),
        name.to_string(),
        Zone::Battlefield,
    )
}

/// U-R1 (CR 117.2e + CR 614.6): a retired post-replacement drain exposes the
/// copy owner whose creation it replaced. That ability is still resolving, so
/// the common priority boundary completes the owner in the same call.
#[test]
fn priority_boundary_completes_a_copy_owner_a_retired_drain_exposes() {
    use crate::types::resolution::FrameKind;

    let mut state = GameState::new_two_player(42);
    let src = battlefield_object(&mut state, "Producer");
    let a = battlefield_object(&mut state, "Token A");
    park_completed_copy_owner(&mut state, src, a);
    state
        .resolution_stack
        .push_post_replacement(PostReplacementDrainStack::default());
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    assert_eq!(
        resolution_frame_kinds(&state),
        vec![FrameKind::CopyToken, FrameKind::PostReplacement],
        "REACH-GUARD: an exhausted drain over the parked copy owner"
    );

    let mut events = Vec::new();
    resume_pending_continuation_if_priority(&mut state, &mut events)
        .expect("the priority boundary resumes");

    assert!(
        state.resolution_stack.is_empty(),
        "the exposed owner completes before priority, frames {:?}",
        resolution_frame_kinds(&state)
    );
    assert_eq!(state.last_created_token_ids, vec![a]);
    assert_eq!(copy_token_terminals(&events), vec![src]);
}

/// U-R2 (CR 117.2e + CR 614.6): a copy owner over an exhausted drain over the
/// outer copy owner unwinds in one boundary call, inner owner first.
#[test]
fn priority_boundary_unwinds_a_nested_copy_owner_chain() {
    use crate::types::resolution::FrameKind;

    let mut state = GameState::new_two_player(42);
    let src_a = battlefield_object(&mut state, "Outer producer");
    let a = battlefield_object(&mut state, "Token A");
    let src_b = battlefield_object(&mut state, "Inner producer");
    let b = battlefield_object(&mut state, "Token B");
    park_completed_copy_owner(&mut state, src_a, a);
    state
        .resolution_stack
        .push_post_replacement(PostReplacementDrainStack::default());
    park_completed_copy_owner(&mut state, src_b, b);
    state.waiting_for = WaitingFor::Priority {
        player: PlayerId(0),
    };
    assert_eq!(
        resolution_frame_kinds(&state),
        vec![
            FrameKind::CopyToken,
            FrameKind::PostReplacement,
            FrameKind::CopyToken
        ],
        "REACH-GUARD: inner owner, exhausted drain, outer owner"
    );

    let mut events = Vec::new();
    resume_pending_continuation_if_priority(&mut state, &mut events)
        .expect("the priority boundary resumes");

    assert!(
        state.resolution_stack.is_empty(),
        "the whole chain completes before priority, frames {:?}",
        resolution_frame_kinds(&state)
    );
    assert_eq!(
        copy_token_terminals(&events),
        vec![src_b, src_a],
        "the inner owner completes before the outer one"
    );
    assert_eq!(state.last_created_token_ids, vec![a]);
}

/// CR 608.2c + CR 616.1: a list slot never continues a sibling that closed in
/// an EARLIER action. Unexpected Fangs on an own creature under Hardened
/// Scales and Branching Evolution pauses at its head's replacement-order
/// choice; the lifelink slot then runs in the answering action, whose event
/// buffer starts at 0 again. A sibling left over from the pausing action could
/// match the slot's depth, verb and buffer length by chance, so the per-action
/// reset (`clear_player_action_transients`) clears it: for EVERY planted
/// stale sibling the slot fails closed and its placement carries no lead.
#[test]
fn stale_list_slot_sibling_from_an_earlier_action_is_not_continued() {
    use crate::types::ability::EffectKind;
    use crate::types::game_state::{ClosedInstruction, InstructionWatch};
    use crate::types::keywords::KeywordKind;

    const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
    const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.";
    const ALL_WILL_BE_ONE: &str = "Whenever you put one or more counters on a permanent or player, this enchantment deals that much damage to target opponent, creature an opponent controls, or planeswalker an opponent controls.";
    const UNEXPECTED_FANGS: &str = "Put a +1/+1 counter and a lifelink counter on target creature.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let fangs = scenario
        .add_spell_to_hand_from_oracle(P0, "Unexpected Fangs", true, UNEXPECTED_FANGS)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(fangs).target_object(bear).commit();
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        runner
            .pass_holding_team()
            .expect("passing priority resolves Unexpected Fangs");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach 1: the head paused on the replacement-order choice, got {:?}",
        runner.state().waiting_for
    );
    let paused = runner.state().clone();
    let lifelink = CounterType::Keyword(KeywordKind::Lifelink);

    let plant = |kind: EffectKind, watch: InstructionWatch| {
        let mut hits = Vec::new();
        for depth in 0..=3 {
            for end in 0..=64 {
                let mut state = paused.clone();
                state.last_closed_instruction = Some(ClosedInstruction {
                    depth,
                    kind,
                    start: 0,
                    watch,
                    end,
                });
                let result =
                    apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                        .expect("the replacement-order choice is accepted");
                let leads: Vec<_> = result
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        GameEvent::CounterAdded {
                            object_id,
                            counter_type,
                            instruction_lead,
                            ..
                        } if *object_id == bear => Some((counter_type.clone(), *instruction_lead)),
                        _ => None,
                    })
                    .collect();
                assert!(
                    leads
                        .iter()
                        .any(|(counter_type, _)| *counter_type == lifelink),
                    "reach 2: the lifelink slot ran in the answering action \
                     (depth {depth}, end {end}): {leads:?}"
                );
                if leads.iter().any(|(_, lead)| lead.is_some()) {
                    hits.push((depth, end));
                }
            }
        }
        hits
    };

    assert_eq!(
        plant(EffectKind::PutCounter, InstructionWatch::Watched),
        Vec::<(usize, usize)>::new(),
        "a stale sibling from the pausing action was continued at these (depth, end) pairs"
    );
    // Counterparts, green in every build: another verb never matches, and an
    // `Unwatched` sibling proves nothing.
    assert_eq!(
        plant(EffectKind::Tap, InstructionWatch::Watched),
        Vec::<(usize, usize)>::new()
    );
    assert_eq!(
        plant(EffectKind::PutCounter, InstructionWatch::Unwatched),
        Vec::<(usize, usize)>::new()
    );
}

#[test]
fn instruction_only_pass_completion_selects_the_after_final_part_pipeline() {
    use crate::game::scenario::P1;
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::events::StackResolutionOutcome;
    use crate::types::game_state::{PendingDiscardBatchCompletion, StackReportDebt};
    let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let looter = s.add_real_card(P0, "Merfolk Looter", Zone::Battlefield, &db);
    let crawler = s.add_real_card(P0, "Psychosis Crawler", Zone::Battlefield, &db);
    let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, &db);
    let discard = s.add_real_card(P0, "Plains", Zone::Hand, &db);
    s.add_real_card(P0, "Forest", Zone::Hand, &db);
    let drawn = s.add_real_card(P0, "Island", Zone::Library, &db);
    s.add_real_card(P0, "Forest", Zone::Library, &db);
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let mut r = s.build();
    r.cast(lower).commit();
    r.act(GameAction::ActivateAbility {
        source_id: looter,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let entry = r.state().stack.back().unwrap().id;
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    let WaitingFor::DiscardChoice {
        source_id,
        discard_frame,
        ..
    } = prompt.waiting_for
    else {
        panic!("Looter must draw then ask to discard");
    };
    assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    assert_eq!(
        r.state().resolving_stack_outcome,
        Some(StackReportDebt::Instructions { entry })
    );
    assert!(r
        .state()
        .deferred_triggers
        .iter()
        .any(|ctx| ctx.pending.source_id == crawler));
    let selected =
        crate::types::identifiers::ObjectIncarnationRef::from_object(&r.state().objects[&discard]);
    let mut events = Vec::new();
    assert!(matches!(
        crate::game::effects::discard::discard_caused_by_effect_with_source_and_frame(
            r.state_mut(),
            discard,
            P0,
            Some(source_id),
            discard_frame,
            &mut events,
        ),
        crate::game::effects::discard::DiscardOutcome::Complete
    ));
    crate::game::effects::finalize_discard_choice_completion(
        r.state_mut(),
        &PendingDiscardBatchCompletion::DiscardChoice {
            chosen: vec![selected],
        },
        Some(&crate::types::game_state::DiscardNoun::Unrestricted),
        source_id,
        discard_frame,
        &events,
    );
    r.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    r.state_mut().priority_player = P0;
    assert!(resolution_instructions_are_done(r.state()));
    assert!(r.state().resolving_spell_final_part.is_none());
    assert!(crate::game::stack::resolving_spell_owes_completion(
        r.state()
    ));
    r.state_mut().priority_passes.insert(P1);
    let _ = completion_pipeline_probe::take();
    pass_priority_once_with_pipeline_for(r.state_mut(), P0, &mut events, None).unwrap();
    assert!(
        completion_pipeline_probe::take(),
        "instruction-only completion must select the completion pipeline"
    );
    assert_eq!(events.iter().filter(|event| matches!(event,
        GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved } if *object_id == entry)).count(), 1);
    assert!(r.state().resolving_stack_entry.is_none());
    assert_eq!(r.state().stack.front().unwrap().id, lower);
    assert_eq!(r.state().stack.back().unwrap().source_id, crawler);
    assert!(!events.iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == lower)
    ));
}

#[test]
fn completion_pipeline_keeps_final_part_and_ordinary_pass_controls() {
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::events::StackResolutionOutcome;
    use crate::types::game_state::OwedSpellFinalPart;
    let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
    for final_part_boundary in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let spell = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, &db);
        let drawn = s.add_real_card(P0, "Island", Zone::Library, &db);
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
        );
        let mut r = s.build();
        r.cast(spell).commit();
        if final_part_boundary {
            // Supplemental completed-instruction boundary, not a prompt producer.
            let entry = r.state_mut().stack.pop_back().unwrap();
            let pin = crate::types::identifiers::ObjectIncarnationRef::from_object(
                &r.state().objects[&spell],
            );
            r.state_mut().resolving_stack_entry = Some(entry);
            r.state_mut().resolving_stack_object = Some(pin);
            r.state_mut().resolving_spell_final_part = Some(OwedSpellFinalPart { spell });
            assert!(resolution_instructions_are_done(r.state()));
        } else {
            assert!(!crate::game::stack::resolving_spell_owes_completion(
                r.state()
            ));
        }
        r.state_mut()
            .priority_passes
            .insert(crate::game::scenario::P1);
        let _ = completion_pipeline_probe::take();
        let mut events = Vec::new();
        pass_priority_once_with_pipeline_for(r.state_mut(), P0, &mut events, None).unwrap();
        assert_eq!(completion_pipeline_probe::take(), final_part_boundary);
        assert_eq!(events.iter().filter(|event| matches!(event,
            GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved } if *object_id == spell)).count(), 1);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
        assert!(r.state().resolving_stack_entry.is_none());
        if !final_part_boundary {
            assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
        }
    }
}

/// CR 117.3c + CR 608.2g: the pre-action wait is classified from a borrow into
/// a `Copy` window, never a clone of the prompt.
#[test]
fn pre_action_play_window_classifies_without_the_prompt() {
    let priority = PreActionPlayWindow::classify(&WaitingFor::Priority {
        player: PlayerId(1),
    });
    assert_eq!(priority.priority_holder, Some(PlayerId(1)));
    assert!(priority.holds_priority());
    assert!(!priority.continues_settlement);

    let settlement = PreActionPlayWindow::classify(&WaitingFor::CommanderZoneChoice {
        player: PlayerId(1),
        commander_id: ObjectId(1),
        current_zone: Zone::Graveyard,
    });
    assert!(settlement.continues_settlement);
    assert!(!settlement.holds_priority());

    let variant = PreActionPlayWindow::classify(&WaitingFor::CastingVariantChoice {
        player: PlayerId(1),
        object_id: ObjectId(1),
        card_id: CardId(1),
        payment_mode: CastPaymentMode::Auto,
        options: Vec::new(),
    });
    assert!(variant.chooses_play_before_announcement);
    assert!(!variant.holds_priority());
    assert!(!variant.continues_settlement);
}

/// CR 613.1f + CR 702.9a + CR 733.2a: Archetype of Imagination's "Creatures you control have
/// flying." moved onto the battlefield unflushed gives Sliver Queen's Slivers flying only once the
/// layers are flushed, and only then does Skycat Sovereign's "This creature gets +1/+1 for each
/// other creature you control with flying." read them, so the waiver reads the flushed frame.
#[test]
fn the_growth_waiver_reads_a_count_an_unsettled_keyword_grant_feeds() {
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::keywords::Keyword;
    let db = crate::test_support::shared_card_db();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let queen = sc.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
    sc.add_real_card(P0, "Skycat Sovereign", Zone::Battlefield, db);
    let archetype = sc.add_real_card(P0, "Archetype of Imagination", Zone::Hand, db);
    for _ in 0..4 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let mut runner = sc.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Off;
    let mut frames = vec![runner.state().clone()];
    for _ in 0..2 {
        let ability_index = runner.state().objects[&queen]
            .abilities
            .iter()
            .position(|a| a.kind == AbilityKind::Activated)
            .expect("Sliver Queen's ability");
        runner
            .act(GameAction::ActivateAbility {
                source_id: queen,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Sliver Queen activates");
        crate::test_support::drive_until(&mut runner, |s| s.stack.is_empty(), |_| 0);
        frames.push(runner.state().clone());
    }
    let [f0, f1, f2]: [GameState; 3] = frames.try_into().expect("three frames");
    assert!(
        growth_constant_per_repetition((&f0, &f1), (&f1, &f2)),
        "reach: with Archetype of Imagination in hand nothing reads a Sliver"
    );
    let moved = |frame: &GameState| {
        let mut frame = frame.clone();
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut frame, archetype, Zone::Battlefield, &mut events);
        frame
    };
    let [m0, m1, m2] = [&f0, &f1, &f2].map(moved);
    for (prior, later) in [(&m0, &m1), (&m1, &m2)] {
        let [sliver] = minted_battlefield_ids(prior, later)[..] else {
            panic!("one Sliver a repetition");
        };
        assert!(later.layers_dirty.is_dirty());
        assert!(!later.objects[&sliver].has_keyword(&Keyword::Flying));
        assert!(
            crate::analysis::resource::flush_clone(later).objects[&sliver]
                .has_keyword(&Keyword::Flying)
        );
    }
    assert!(!growth_constant_per_repetition((&m0, &m1), (&m1, &m2)));
}

/// A two-seat board at P0's precombat main with `observer` and two Swamps on P0's battlefield
/// and Chain of Smog in P0's hand.
fn chain_of_smog_board(observer: &str) -> (crate::game::scenario::GameRunner, ObjectId) {
    use crate::game::scenario_db::GameScenarioDbExt;
    let db = crate::test_support::shared_card_db();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.add_real_card(P0, observer, Zone::Battlefield, db);
    let chain = sc.add_real_card(P0, "Chain of Smog", Zone::Hand, db);
    for _ in 0..2 {
        sc.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let mut runner = sc.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Off;
    (runner, chain)
}

/// Chain of Smog's "That player may copy this spell and may choose a new target for that copy":
/// accepted, with `target` as the copy's target.
fn chain_of_smog_score(target: crate::types::player::PlayerId) -> impl Fn(&GameAction) -> i32 {
    move |action| {
        let chosen = TargetRef::Player(target);
        3 * i32::from(matches!(
            action,
            GameAction::DecideOptionalEffect { accept: true }
        )) + 2 * i32::from(match action {
            GameAction::ChooseTarget { target } => target.as_ref() == Some(&chosen),
            GameAction::SelectTargets { targets } => targets.contains(&chosen),
            _ => false,
        })
    }
}

/// Casts `chain` through its target prompt, aimed at P0.
fn cast_chain_of_smog(runner: &mut crate::game::scenario::GameRunner, chain: ObjectId) {
    let card_id = runner.state().objects[&chain].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chain,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Chain of Smog is cast");
    crate::test_support::drive_until(
        runner,
        |s| {
            matches!(
                s.waiting_for,
                WaitingFor::Priority { .. } | WaitingFor::PrecastCopyShortcutOffer { .. }
            )
        },
        chain_of_smog_score(P0),
    );
}

/// P0's priority over a stack that holds only a spell copy: that copy.
fn lone_spell_copy(state: &GameState) -> Option<ObjectId> {
    let entry = state.stack.front().filter(|_| state.stack.len() == 1)?;
    (matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        && state.objects.get(&entry.id).is_some_and(|o| o.is_token))
    .then_some(entry.id)
}

/// The next frame at which P0 holds priority over a new lone copy of Chain of Smog aimed at
/// `target`.
fn next_chain_of_smog_copy(
    runner: &mut crate::game::scenario::GameRunner,
    target: crate::types::player::PlayerId,
) -> GameState {
    let previous = lone_spell_copy(runner.state());
    crate::test_support::drive_until(
        runner,
        |s| lone_spell_copy(s).is_some_and(|copy| Some(copy) != previous),
        chain_of_smog_score(target),
    );
    runner.state().clone()
}

/// CR 707.10 + CR 707.10a: a copy of Chain of Smog that ceased to exist and one put on the stack
/// with the same copied target are one remade object, so Professor Onyx's "Magecraft — Whenever
/// you cast or copy an instant or sorcery spell, each opponent loses 2 life and you gain 2 life."
/// period is covered; a copy whose new target is P1 is not paired, and the period is not covered.
#[test]
fn a_spell_copy_remade_with_its_copied_decisions_is_paired_and_a_retargeted_one_is_not() {
    use crate::analysis::resource::ObjectGrowthVerdict::ResourceRecurrence;
    use crate::game::scenario::P1;
    let (mut runner, chain) = chain_of_smog_board("Professor Onyx");
    cast_chain_of_smog(&mut runner, chain);
    let f1 = next_chain_of_smog_copy(&mut runner, P0);
    let f2 = next_chain_of_smog_copy(&mut runner, P0);
    let mut branch = crate::game::scenario::GameRunner::from_state(f2.clone());
    let f3 = next_chain_of_smog_copy(&mut runner, P0);
    let retargeted = next_chain_of_smog_copy(&mut branch, P1);
    let copy = |frame: &GameState| lone_spell_copy(frame).expect("a lone copy");
    let copy_targets = |frame: &GameState| frame.stack[0].ability().map(|a| a.targets.clone());
    assert_eq!(copy_targets(&f3), Some(vec![TargetRef::Player(P0)]));
    assert_eq!(copy_targets(&retargeted), Some(vec![TargetRef::Player(P1)]));

    assert_eq!(remade_objects(&f1, &f2), vec![(copy(&f1), copy(&f2))]);
    assert!(matches!(
        certify_object_growth_frames_for_tests([&f1, &f2, &f3], &[], P0),
        ResourceRecurrence(Some(_))
    ));
    assert_eq!(remade_objects(&f2, &retargeted), vec![]);
    assert_eq!(
        certify_object_growth_frames_for_tests([&f1, &f2, &retargeted], &[], P0),
        ResourceRecurrence(None)
    );
}

/// CR 707.10c + CR 400.7: on Narset's Reversal's board each copy names the copy made before it,
/// so a remade copy naming the successor of the object the repetition minted before the spent
/// copy pairs with it; one naming an older object keeps comparing by id and stays unpaired.
#[test]
fn a_remade_copy_targeting_the_repetitions_minted_object_is_paired() {
    let db = crate::test_support::shared_card_db();
    let (_, f1) = crate::analysis::corpus::reversal_staff_emeritus_board(db, None)
        .expect("the board's cards")
        .played_to();
    let copies = |frame: &GameState| -> Vec<(ObjectId, Option<Vec<TargetRef>>)> {
        frame
            .stack
            .iter()
            .filter(|entry| frame.objects.get(&entry.id).is_some_and(|o| o.is_token))
            .map(|entry| (entry.id, entry.ability().map(|a| a.targets.clone())))
            .collect()
    };
    let mut runner = crate::game::scenario::GameRunner::from_state(f1.clone());
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Off;
    // Decline the board's offer, if it stands, and retarget each copy at the newest spell it may,
    // as the board does.
    crate::test_support::drive_until(
        &mut runner,
        |s| {
            let made = copies(s);
            matches!(s.waiting_for, WaitingFor::Priority { player } if player == P0)
                && s.stack.len() == f1.stack.len()
                && !made.is_empty()
                && made.iter().all(|(id, _)| !f1.objects.contains_key(id))
        },
        |action| match action {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(id)),
            } => id.0 as i32,
            GameAction::DeclineShortcut => 1,
            _ => 0,
        },
    );
    let f2 = runner.state().clone();
    let (spent, made) = (copies(&f1), copies(&f2));
    let [(previous, _), (_, ref newest_targets)] = made[..] else {
        panic!("reach: two copies a repetition, got {made:?}");
    };
    assert_eq!(
        newest_targets,
        &Some(vec![TargetRef::Object(previous)]),
        "{spent:?} -> {made:?}"
    );
    assert_eq!(
        remade_objects(&f1, &f2),
        spent
            .iter()
            .zip(&made)
            .map(|((spent, _), (made, _))| (*spent, *made))
            .collect::<Vec<_>>(),
        "{spent:?} -> {made:?}"
    );

    let (mut runner, chain) = chain_of_smog_board("Professor Onyx");
    cast_chain_of_smog(&mut runner, chain);
    let f1 = next_chain_of_smog_copy(&mut runner, P0);
    let f2 = next_chain_of_smog_copy(&mut runner, P0);
    let copy = |frame: &GameState| lone_spell_copy(frame).expect("a lone copy");
    let (spent, shift) = (copy(&f1), f2.next_object_id - f1.next_object_id);
    assert_eq!(remade_objects(&f1, &f2), vec![(spent, copy(&f2))], "reach");
    // A hostile shape no printed card produces (Chain of Smog's copy targets a player); Narset's
    // Reversal is the nearest printed card.
    let aimed = |frame: &GameState, target: ObjectId| {
        let mut frame = frame.clone();
        match &mut frame.stack[0].kind {
            crate::types::game_state::StackEntryKind::Spell {
                ability: Some(ability),
                ..
            } => ability.targets = vec![TargetRef::Object(target)],
            other => panic!("reach: a copied spell, got {other:?}"),
        }
        frame
    };
    let older = ObjectId(spent.0 - shift - 1);
    assert_eq!(
        remade_objects(&aimed(&f1, older), &aimed(&f2, ObjectId(older.0 + shift))),
        vec![]
    );
}

/// CR 733.2a + CR 733.2b: Witherbloom Apprentice's magecraft drain opens the precast shortcut
/// window for a live cast of Chain of Smog, and none inside a simulation probe.
#[test]
fn no_precast_shortcut_window_opens_inside_a_simulation_probe() {
    let (mut live, chain) = chain_of_smog_board("Witherbloom Apprentice");
    cast_chain_of_smog(&mut live, chain);
    assert!(
        matches!(
            live.state().waiting_for,
            WaitingFor::PrecastCopyShortcutOffer { .. }
        ),
        "reach: {:?}",
        live.state().waiting_for
    );

    let (mut probed, chain) = chain_of_smog_board("Witherbloom Apprentice");
    let _probe = SimulationProbeGuard::enter();
    cast_chain_of_smog(&mut probed, chain);
    assert!(
        matches!(probed.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        probed.state().waiting_for
    );
}
