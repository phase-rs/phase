//! The repetition comparator: which `GameState` fields differ between two states.
//!
//! Each field compares by [`rendered_eq`]: its `Debug` rendering, which sees every value
//! serialization and a hand-written `PartialEq` drop, with each map or set's entries sorted,
//! because two equal hashed containers built separately render in different orders. A field
//! outside the comparison is bound `_` below with the rule that makes it no part of the
//! position. Both sides are clones (analysis mutates no live state), brought to the same derived
//! state first by [`recompute_derived`] and the action-boundary clears.
//!
//! A repetition's delta is the journal slice it appended ([`slice_between`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Debug};

use crate::game::combat::{
    AttackTarget, AttackerInfo, CombatParticipation, DamageAssignment, DamageTarget,
};
use crate::game::game_object::AttachTarget;
use crate::types::ability::{TargetRef, TriggerDefinitionRef};
use crate::types::events::PlayerActionKind;
use crate::types::game_state::GameState;
use crate::types::game_state::{
    AbilityActivationRecord, AbilityUsageKey, ActivationTargetFact, AttachmentSnapshot,
    DamageRecord, LKISnapshot, SpellCastRecord,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::mana::{ManaPipId, ManaUnit};
use crate::types::object_map::ObjectMap;
use crate::types::player::Player;
use crate::types::resolved_commands::{
    ManaPaymentRecipient, ProducedManaUnit, ResolvedAttachmentCommand,
    ResolvedCombatMembershipCommand, ResolvedCombatMembershipEdit, ResolvedCommandJournalEntry,
    ResolvedCommandOrdinal, ResolvedControllerOverrideCommand, ResolvedEntryProvenanceCommand,
    ResolvedFrameTransitionCommand, ResolvedInformationCommand, ResolvedInformationLifetime,
    ResolvedLedgerEdit, ResolvedLedgerEditCommand, ResolvedLibraryShuffleCommand,
    ResolvedManaInsertCommand, ResolvedManaSpendCommand, ResolvedManaSpentUnit,
    ResolvedObjectCeaseCommand, ResolvedObjectCounterCommand, ResolvedObjectCounterEdit,
    ResolvedObjectStatusCommand, ResolvedObjectTransformCommand, ResolvedPlayerEdit,
    ResolvedPlayerEditCommand, ResolvedPlayerLeaveCommand, ResolvedRulesJournal,
    ResolvedTokenCreationCommand, ResolvedTriggerLedgerEdit, ResolvedTurnTally,
    RetainedStickerTimestamp, RulesExecutionNodeKind, RulesExecutionNodeRef, SettlementNode,
    SettlementNodeOrdinal, SpentManaUnit,
};

/// One differing field. `sub` names the differing field of an `objects` or `players` entry,
/// collapsed over which entry it was.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RepetitionField {
    pub field: &'static str,
    pub sub: Option<String>,
}

impl fmt::Display for RepetitionField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.sub {
            Some(sub) => write!(f, "{}.*.{sub}", self.field),
            None => f.write_str(self.field),
        }
    }
}

/// Every hand-written `Debug` impl in `crates/engine/src` and `crates/phase-ast/src`, with what
/// the comparator does about what its rendering omits.
pub const DEBUG_CENSUS: &[(&str, &str)] = &[
    (
        "ManaPool",
        "omits provenance, compared through is_verified, and next_slot, a slot allocator",
    ),
    ("ObjectMap", "renders every entry"),
    ("TriggerSourceContext", "renders every field"),
    (
        "DisplayOnly",
        "renders a constant; its contents are display data",
    ),
    (
        "CardDbHandle",
        "renders a face count; the card database is static reference data",
    ),
    (
        "RunFrontier",
        "renders a constant; an offer's performance memo, derived from its position",
    ),
    ("Effect", "renders every field"),
    ("AbilityDefinition", "renders every field"),
];

/// Foreign types whose `Debug` renders no contents, and where the comparator reads them instead.
pub const FOREIGN_OPAQUE_DEBUG: &[(&str, &str)] =
    &[("ChaChaXCore", "rng word position and outcome draws")];

/// Whether `a` and `b` render equal by pretty `Debug`, up to the iteration order of any map or
/// set at any depth.
pub fn rendered_eq<T: Debug>(a: &T, b: &T) -> bool {
    // Equal compact renderings are equal values; only a differing pair pays for the sort.
    format!("{a:?}") == format!("{b:?}") || canonical_debug(a) == canonical_debug(b)
}

/// `value`'s pretty `Debug` rendering with every map or set block's entries in sorted order.
fn canonical_debug<T: Debug>(value: &T) -> String {
    let text = format!("{value:#?}");
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len() + 1);
    push_canonical(&lines, &mut out);
    out
}

/// Pushes `lines`, sorting the entries of each map or set block: a line ending `{` with nothing
/// or a `: ` before it (a struct's `{` follows its name), whose entries each end at a `,` line
/// one indent deeper.
fn push_canonical(lines: &[&str], out: &mut String) {
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let mut rest = lines;
    while let Some((&line, tail)) = rest.split_first() {
        out.push_str(line);
        out.push('\n');
        rest = tail;
        let opens_map = line
            .trim_start()
            .strip_suffix('{')
            .is_some_and(|head| head.is_empty() || head.ends_with(": "));
        if !opens_map {
            continue;
        }
        let depth = indent(line);
        let Some(close) = rest.iter().position(|next| indent(next) <= depth) else {
            continue;
        };
        let (body, after) = rest.split_at(close);
        let mut entries = Vec::new();
        let mut start = 0;
        for (end, entry_line) in body.iter().enumerate() {
            if indent(entry_line) == depth + 4 && entry_line.ends_with(',') {
                let mut entry = String::new();
                push_canonical(&body[start..=end], &mut entry);
                entries.push(entry);
                start = end + 1;
            }
        }
        if start == body.len() {
            entries.sort_unstable();
            entries.iter().for_each(|entry| out.push_str(entry));
        } else {
            push_canonical(body, out);
        }
        rest = after;
    }
}

/// Recomputes the state derived from the position: the layer pass (CR 613.1), then every
/// object's display projection, which `finalize_display_state` refreshes only for objects marked
/// dirty.
pub fn recompute_derived(state: &mut GameState) {
    crate::game::layers::evaluate_layers(state);
    crate::game::public_state::mark_public_state_all_dirty(state);
    crate::game::public_state::finalize_display_state(state);
}

/// Drops the action-scoped state no settle beat reads: the CR 608.2c anaphora id slots, and the
/// player-action transients and hidden-search sidecar `apply()` resets as each action starts.
pub fn clear_action_scope(state: &mut GameState) {
    crate::game::engine::clear_frame_bookkeeping(state);
    state.clear_completed_hidden_search_audiences();
}

/// The fields in which `a` and `b` differ, each once, in field order.
pub fn repetition_state_diff(a: &GameState, b: &GameState) -> Vec<RepetitionField> {
    let mut a = a.clone();
    let mut b = b.clone();
    for state in [&mut a, &mut b] {
        recompute_derived(state);
        clear_action_scope(state);
    }
    let mut diff = Diff::default();
    let GameState {
        turn_number,
        active_player,
        phase,
        players,
        priority_player,
        turn_decision_controller,
        turn_decision_control_timestamp,
        active_full_turn_control,
        active_combat_phase_control,
        active_library_searches,
        active_search_decision_controls,
        objects,
        next_object_id,
        next_delayed_trigger_token,
        next_delayed_trigger_instance,
        next_resolution_cast_offer_id,
        next_logical_zone_change_group_id,
        next_pip_id,
        next_spell_announcement,
        resolved_rules_journal,
        ability_onset_record,
        active_payment_pins,
        active_rules_execution_node,
        active_copy_token_resolution_tokens,
        active_casting_permission_index,
        active_graveyard_permission_latch,
        active_paid_resolution_offer_tail,
        active_spend_only_on_x_count,
        ingress_life_window,
        released_entry_rows,
        replacement_quantity_overflow,
        active_auto_tap_row_policy,
        battlefield,
        stack,
        stack_paid_facts,
        exile,
        command_zone,
        rng_seed,
        rng_word_pos,
        rng,
        combat,
        waiting_for,
        game_end,
        next_resolve_all_consent_epoch,
        viewer_projection,
        resolve_all_consent_run,
        stack_resolution_session,
        interaction_session_id,
        interaction_generation,
        next_interaction_serial,
        // Prompt bindings, re-bound by `interaction::rebind_interaction_slots_after_action` for the frame reached.
        active_interaction_slots: _,
        has_pending_cast,
        allows_cancel_cast,
        lands_played_this_turn,
        max_lands_per_turn,
        // CR 117.3d: reset by `priority::reset_priority` when the next cycle is reseeded.
        priority_pass_count: _,
        pending_replacement,
        pending_combat_lifelink,
        liminal_entries,
        pending_liminal_entry_resume,
        entering_aura_authority,
        replacement_may_cost_paused,
        post_replacement_token_choice_applied,
        post_replacement_token_substitution_count,
        deferred_entry_events,
        unsettled_entry_batch_events,
        pending_token_battlefield_entry,
        // CR 613.1: a layer cache, cleared by `layers::evaluate_layers`.
        layers_dirty: _,
        layers_read_current_step,
        // CR 613.1: a layer cache, rebuilt by `layers::evaluate_layers`.
        static_gate_truth: _,
        // CR 603.2: rebuilt from the battlefield by `trigger_index::ensure_ready`.
        trigger_index: _,
        // CR 614.1: rebuilt from active replacements by `replacement::prepare_replacement_index_for_pipeline`.
        replacement_index: _,
        static_source_index,
        static_mode_presence,
        loop_decision_tally,
        play_trace,
        precast_shortcut_runtime,
        life_safety_probe,
        next_timestamp,
        public_state_dirty,
        // A reader-side memo key, not game state.
        state_revision: _,
        transient_continuous_effects,
        next_continuous_effect_id,
        next_end_effect_group_id,
        // CR 613.1: display attribution, rebuilt by `layers::evaluate_layers`.
        attribution: _,
        // CR 613.1: a layer cache, rebuilt by `layers::evaluate_layers`.
        remote_type_layer_recipients: _,
        day_night,
        spells_cast_this_turn,
        spells_cast_last_turn,
        most_spells_cast_by_one_previous_active_player,
        cancelled_casts,
        pending_activations,
        pending_trigger,
        pending_trigger_firing,
        pending_trigger_event_batch,
        pending_trigger_entry,
        deferred_triggers,
        pending_trigger_order,
        consumed_before_priority_trigger_events,
        exile_links,
        paradigm_primed,
        delayed_triggers,
        tracked_object_sets,
        next_tracked_set_id,
        chain_tracked_set_id,
        return_result_frames,
        active_return_result_occurrence,
        next_return_result_occurrence_id,
        resolving_modal_instruction,
        tracked_set_member_causes,
        tracked_set_member_origins,
        tracked_set_participants,
        commander_cast_count,
        commander_cast_owners,
        commander_declined_zone_return,
        objects_that_dealt_damage,
        extra_turns,
        extra_turn_sequence_anchor,
        turns_to_skip,
        steps_to_skip,
        pending_combat_phase_skips,
        combat_phase_skip_next_turn,
        scheduled_turn_controls,
        extra_phases,
        extra_phase_resume,
        next_extra_phase_id,
        last_added_phase_ids,
        turn_direction,
        current_combat_attacker_restriction,
        current_combat_attacker_restriction_source,
        seat_order,
        format_config,
        eliminated_players,
        commander_damage,
        // CR 117.3d: reset by `priority::reset_priority` when the next cycle is reseeded.
        priority_passes: _,
        auto_pass,
        phase_stops,
        priority_passing_modes,
        lands_tapped_for_mana,
        prepaid_mulligan_bottoms,
        debug_mode,
        debug_permitted,
        debug_infinite_mana,
        unbounded_resources,
        unbounded_rising,
        unbounded_loop_pile,
        unbounded_counter_targets,
        pending_unbounded_materialization,
        pending_materialization_count,
        unimplemented_oracle_ids,
        pending_trigger_abandons,
        loop_detection,
        match_config,
        match_phase,
        match_score,
        match_forfeit_result,
        game_number,
        current_starting_player,
        next_game_chooser,
        deck_pools,
        outside_game_cards_brought_in,
        sideboard_submitted,
        triggers_fired_this_turn,
        trigger_fire_counts_this_turn,
        triggers_fired_this_turn_per_opponent,
        trigger_indicated_actions_this_turn,
        triggers_fired_this_game,
        triggered_abilities_added_mana_this_turn,
        activated_abilities_this_turn,
        activated_abilities_this_game,
        departed_activated_abilities_this_turn,
        departed_activated_abilities_this_game,
        crew_activated_this_turn,
        crew_resolved_this_turn,
        crew_history_this_turn,
        creatures_fought_this_turn,
        loyalty_abilities_activated_this_turn,
        extra_loyalty_activations_this_turn,
        exerted_this_turn,
        object_tap_count_this_turn,
        object_counter_placement_count_this_turn,
        pending_attack_trigger_events,
        ability_resolutions_this_turn,
        graveyard_cast_permissions_used,
        graveyard_cast_permissions_used_per_type,
        pending_permanent_type_slot,
        hand_cast_free_permissions_used,
        alt_cost_grant_permissions_used,
        abilities_activated_this_turn_by_player,
        exile_play_permissions_used,
        exile_play_single_use_consumed,
        exile_cast_permissions_used,
        top_of_library_cast_permissions_used,
        cards_exiled_with_source_this_turn,
        first_card_drawn_this_turn,
        cards_drawn_this_turn,
        pending_miracle_offers,
        pending_paradigm_remaining_offers,
        spells_cast_this_game,
        spells_cast_this_game_by_player,
        spells_cast_this_turn_by_player,
        lands_played_this_turn_by_player,
        players_who_searched_library_this_turn,
        player_actions_this_turn,
        players_attacked_this_step,
        players_attacked_this_turn,
        attacking_creatures_this_turn,
        attacked_defenders_this_turn,
        attacked_defenders_last_turn,
        creature_attacked_defenders_this_turn,
        creature_blocked_attackers_this_turn,
        steps_started_this_turn,
        creatures_attacked_this_turn,
        attacker_declarations_this_turn,
        creatures_blocked_this_turn,
        players_who_created_token_this_turn,
        players_who_flipped_coins_this_turn,
        created_tokens_this_turn,
        counter_added_this_turn,
        players_who_discarded_card_this_turn,
        cards_discarded_this_turn_by_player,
        players_who_sacrificed_artifact_this_turn,
        sacrificed_permanents_this_turn,
        zone_changes_this_turn,
        battlefield_entry_observations,
        instruction_boundary_marks,
        batched_zone_change_trigger_fired,
        battlefield_entries_this_turn,
        damage_dealt_this_turn,
        creatures_exploited_this_turn,
        assassin_or_commander_dealt_combat_damage_this_turn,
        creature_types_dealt_combat_damage_this_turn,
        mana_spent_on_spells_this_turn,
        pending_spell_cost_reductions,
        pending_next_spell_modifiers,
        pending_etb_counters,
        modal_modes_chosen_this_turn,
        modal_modes_chosen_this_game,
        revealed_cards,
        public_revealed_cards,
        stack_bound_reveals,
        product_knowledge_state,
        resolution_stack,
        payment_transaction,
        spell_cast_reversal,
        payment_transaction_replay,
        payment_transaction_just_handled,
        resolving_continuation_attach_host,
        resolving_head_payment_origin,
        resolving_player_scope_tail,
        resolving_created_token_seats,
        merged_card_component_route,
        leaving_game_departure,
        resolution_coin_flip,
        repeat_process_requested,
        pending_player_scope_sacrifice_choice,
        pending_player_scope_choice,
        pending_player_scope_unless_payment,
        pending_discard_batch,
        pending_hero_event,
        pending_horde_reveal,
        pending_damage_post_loss,
        pending_single_discard,
        pending_exile_from_top_until,
        pending_mass_library_order_choice,
        pending_scoped_library_search,
        pending_library_search_delivery,
        completed_hidden_search_audiences,
        pending_search_found_batch,
        pending_die_roll_instruction,
        may_trigger_auto_choices,
        un_actions,
        replacement_auto_choices,
        replacement_auto_choice_tail,
        decision_templates,
        priority_yields,
        pending_begin_game_abilities,
        resolving_begin_game_abilities,
        last_named_choice,
        chosen_counter_kind_this_resolution,
        chosen_color_this_resolution,
        named_color_this_resolution,
        named_label_this_resolution,
        named_card_name_this_resolution,
        placed_sticker_this_resolution,
        noted_numbers_this_resolution,
        last_chosen_damage_source,
        all_creature_types,
        all_card_names,
        card_face_registry,
        meld_pair_registry,
        card_db,
        booster_shelf,
        booster_pack_pool,
        log_player_names,
        last_created_token_ids,
        last_revealed_ids,
        revealed_publications,
        last_parent_target_missing_reason,
        private_look_ids,
        private_look_player,
        last_zone_changed_ids,
        exile_rider_countered_ids,
        last_vote_ballots,
        player_actions_this_way,
        last_effect_amount,
        last_effect_excess_amount,
        die_result_this_resolution,
        die_result_publication,
        last_effect_count,
        last_effect_counts_by_player,
        clause_minimum_snapshot,
        control_change_captures,
        next_control_change_capture_id,
        control_change_observations,
        next_control_change_observation_id,
        exiled_from_hand_this_resolution,
        monarch,
        city_blessing,
        enduring_story,
        epic_effects,
        replacement_continuations,
        restrictions,
        // Compared below through `pending_shields_loop_eq` (CR 615.3 + CR 614.3: spent shields are not position).
        pending_damage_replacements: _,
        pending_step_end_mana_handlers,
        pending_phase_transition_progress,
        deferred_step_trigger_resume,
        step_entry_resume,
        pending_team_draw_step,
        pending_untap_declines,
        current_trigger_event,
        current_trigger_match_count,
        resolving_stack_entry,
        resolving_trigger_firing,
        resolving_spell_final_part,
        resolving_stack_object,
        pending_resolution_completion,
        announced_source_x,
        turn_up_paid_cost_source,
        resolution_source_relatch,
        current_trigger_events,
        last_discover_value,
        stack_trigger_event_batches,
        stack_trigger_firings,
        lki_cache,
        lki_copiable_values,
        lki_by_incarnation,
        lki_copiable_values_by_incarnation,
        departed_stack_spells,
        departed_activated_abilities,
        linked_exile_lki,
        cost_payment_failed_flag,
        pending_taps_for_mana_overrides,
        current_triggered_mana_override,
        pending_cost_move_resume,
        pending_deferred_life_cost_resume,
        pending_triggered_mana_resume,
        pending_trigger_construction_priority_recipient,
        active_accepted_triggered_mana_node,
        mana_subresolution_depth,
        // A debug witness reset at action entry, never part of state equality.
        trigger_construction_finisher_ran_this_action: _,
        // A memo of a CR 117.5 settle, not position.
        settle_witness: _,
        pending_discard_for_cost,
        pending_cast,
        legacy_unrouted_pending_casts,
        in_flight_spell_trigger_carrier,
        announcement_event_scope,
        ring_level,
        ring_bearer,
        dungeon_progress,
        planar_deck,
        planar_controller,
        planar_die_actions_this_turn,
        scheme_deck,
        archenemy,
        horde_wave_remaining,
        horde_wave_nontokens_remaining,
        horde_turn_index,
        horde_postcombat_activation_queue,
        horde_seats,
        active_horde_index,
        boss_deck,
        boss_stage,
        baxter_set_aside,
        initiative,
        combat_prevention_tally,
        combat_one_shot_applications,
    } = &a;
    macro_rules! compare {
        ($method:ident: $($field:ident),* $(,)?) => {
            $( diff.$method(stringify!($field), $field, &b.$field); )*
        };
    }
    compare!(by_debug:
        turn_number, active_player, phase, priority_player, turn_decision_controller,
        turn_decision_control_timestamp, active_full_turn_control,
        active_combat_phase_control, active_library_searches,
        active_search_decision_controls, next_object_id, next_delayed_trigger_token,
        next_delayed_trigger_instance, next_resolution_cast_offer_id,
        next_logical_zone_change_group_id, next_pip_id, next_spell_announcement,
        resolved_rules_journal, ability_onset_record, active_payment_pins,
        active_rules_execution_node, active_copy_token_resolution_tokens,
        active_casting_permission_index, active_graveyard_permission_latch,
        active_paid_resolution_offer_tail, active_spend_only_on_x_count,
        ingress_life_window, released_entry_rows, replacement_quantity_overflow,
        active_auto_tap_row_policy, battlefield, stack, exile, command_zone, rng_seed,
        rng_word_pos, combat, waiting_for, game_end, next_resolve_all_consent_epoch,
        viewer_projection, resolve_all_consent_run, stack_resolution_session,
        interaction_session_id, interaction_generation, next_interaction_serial,
        has_pending_cast, allows_cancel_cast, lands_played_this_turn, max_lands_per_turn,
        pending_replacement, pending_combat_lifelink, pending_liminal_entry_resume,
        entering_aura_authority, replacement_may_cost_paused,
        post_replacement_token_substitution_count, deferred_entry_events,
        unsettled_entry_batch_events, pending_token_battlefield_entry,
        layers_read_current_step, static_source_index, static_mode_presence,
        loop_decision_tally, play_trace, precast_shortcut_runtime, life_safety_probe,
        next_timestamp, public_state_dirty, transient_continuous_effects,
        next_continuous_effect_id, next_end_effect_group_id, day_night,
        spells_cast_this_turn, spells_cast_last_turn,
        most_spells_cast_by_one_previous_active_player, cancelled_casts,
        pending_activations, pending_trigger, pending_trigger_firing,
        pending_trigger_event_batch, pending_trigger_entry, deferred_triggers,
        pending_trigger_order, consumed_before_priority_trigger_events, exile_links,
        paradigm_primed, delayed_triggers, next_tracked_set_id, chain_tracked_set_id,
        return_result_frames, active_return_result_occurrence,
        next_return_result_occurrence_id, resolving_modal_instruction, extra_turns,
        extra_turn_sequence_anchor, turns_to_skip, pending_combat_phase_skips,
        combat_phase_skip_next_turn, scheduled_turn_controls, extra_phases,
        extra_phase_resume, next_extra_phase_id, last_added_phase_ids, turn_direction,
        current_combat_attacker_restriction, current_combat_attacker_restriction_source,
        seat_order, format_config, eliminated_players, commander_damage, debug_mode,
        debug_permitted, debug_infinite_mana, unbounded_resources, unbounded_rising,
        unbounded_loop_pile, unbounded_counter_targets, pending_unbounded_materialization,
        pending_materialization_count, unimplemented_oracle_ids, pending_trigger_abandons,
        loop_detection, match_config, match_phase, match_score, match_forfeit_result,
        game_number, current_starting_player, next_game_chooser, deck_pools,
        outside_game_cards_brought_in, sideboard_submitted, pending_attack_trigger_events,
        pending_permanent_type_slot, pending_miracle_offers,
        pending_paradigm_remaining_offers, player_actions_this_turn,
        steps_started_this_turn, attacker_declarations_this_turn, created_tokens_this_turn,
        counter_added_this_turn, sacrificed_permanents_this_turn, zone_changes_this_turn,
        battlefield_entry_observations, instruction_boundary_marks,
        battlefield_entries_this_turn, damage_dealt_this_turn,
        creatures_exploited_this_turn, pending_spell_cost_reductions,
        pending_next_spell_modifiers, pending_etb_counters, stack_bound_reveals,
        product_knowledge_state, resolution_stack, payment_transaction, spell_cast_reversal,
        payment_transaction_replay, payment_transaction_just_handled,
        resolving_continuation_attach_host, resolving_head_payment_origin,
        resolving_player_scope_tail, resolving_created_token_seats,
        merged_card_component_route, leaving_game_departure, resolution_coin_flip,
        repeat_process_requested, pending_player_scope_sacrifice_choice,
        pending_player_scope_choice, pending_player_scope_unless_payment,
        pending_discard_batch, pending_hero_event, pending_horde_reveal,
        pending_damage_post_loss, pending_single_discard, pending_exile_from_top_until,
        pending_mass_library_order_choice, pending_scoped_library_search,
        pending_library_search_delivery, completed_hidden_search_audiences,
        pending_search_found_batch, pending_die_roll_instruction, may_trigger_auto_choices,
        un_actions, replacement_auto_choices, replacement_auto_choice_tail,
        decision_templates, priority_yields, pending_begin_game_abilities,
        resolving_begin_game_abilities, last_named_choice,
        chosen_counter_kind_this_resolution, chosen_color_this_resolution,
        named_color_this_resolution, named_label_this_resolution,
        named_card_name_this_resolution, placed_sticker_this_resolution,
        noted_numbers_this_resolution, last_chosen_damage_source, all_creature_types,
        all_card_names, card_db, booster_shelf, booster_pack_pool, log_player_names,
        last_created_token_ids, last_revealed_ids, revealed_publications,
        last_parent_target_missing_reason, private_look_ids, private_look_player,
        last_zone_changed_ids, exile_rider_countered_ids, last_vote_ballots,
        last_effect_amount, last_effect_excess_amount, die_result_this_resolution,
        die_result_publication, last_effect_count, clause_minimum_snapshot,
        control_change_captures, next_control_change_capture_id,
        control_change_observations, next_control_change_observation_id,
        exiled_from_hand_this_resolution, monarch, epic_effects, replacement_continuations,
        restrictions, pending_step_end_mana_handlers, pending_phase_transition_progress,
        deferred_step_trigger_resume, step_entry_resume, pending_team_draw_step,
        pending_untap_declines, current_trigger_event, current_trigger_match_count,
        resolving_stack_entry, resolving_trigger_firing, resolving_spell_final_part,
        resolving_stack_object, pending_resolution_completion, announced_source_x,
        turn_up_paid_cost_source, resolution_source_relatch, current_trigger_events,
        last_discover_value, cost_payment_failed_flag, current_triggered_mana_override,
        pending_cost_move_resume, pending_deferred_life_cost_resume,
        pending_triggered_mana_resume, pending_trigger_construction_priority_recipient,
        active_accepted_triggered_mana_node, mana_subresolution_depth,
        pending_discard_for_cost, pending_cast, legacy_unrouted_pending_casts,
        in_flight_spell_trigger_carrier, announcement_event_scope, planar_deck,
        planar_controller, scheme_deck, archenemy, horde_wave_remaining,
        horde_wave_nontokens_remaining, horde_turn_index, horde_postcombat_activation_queue,
        horde_seats, active_horde_index, boss_deck, boss_stage, baxter_set_aside,
        initiative, combat_one_shot_applications, liminal_entries,
        stack_paid_facts, post_replacement_token_choice_applied,
        tracked_object_sets, tracked_set_member_causes, tracked_set_member_origins,
        tracked_set_participants, commander_cast_count, commander_cast_owners,
        commander_declined_zone_return, objects_that_dealt_damage, steps_to_skip, auto_pass,
        phase_stops, priority_passing_modes, lands_tapped_for_mana,
        prepaid_mulligan_bottoms, triggers_fired_this_turn, trigger_fire_counts_this_turn,
        triggers_fired_this_turn_per_opponent, trigger_indicated_actions_this_turn,
        triggers_fired_this_game, triggered_abilities_added_mana_this_turn,
        activated_abilities_this_turn, activated_abilities_this_game,
        departed_activated_abilities_this_turn, departed_activated_abilities_this_game,
        crew_activated_this_turn, crew_resolved_this_turn, crew_history_this_turn,
        creatures_fought_this_turn, loyalty_abilities_activated_this_turn,
        extra_loyalty_activations_this_turn, exerted_this_turn, object_tap_count_this_turn,
        object_counter_placement_count_this_turn, ability_resolutions_this_turn,
        graveyard_cast_permissions_used, graveyard_cast_permissions_used_per_type,
        hand_cast_free_permissions_used, alt_cost_grant_permissions_used,
        abilities_activated_this_turn_by_player, exile_play_permissions_used,
        exile_play_single_use_consumed, exile_cast_permissions_used,
        top_of_library_cast_permissions_used, cards_exiled_with_source_this_turn,
        first_card_drawn_this_turn, cards_drawn_this_turn, spells_cast_this_game,
        spells_cast_this_game_by_player, spells_cast_this_turn_by_player,
        lands_played_this_turn_by_player, players_who_searched_library_this_turn,
        players_attacked_this_step, players_attacked_this_turn,
        attacking_creatures_this_turn, attacked_defenders_this_turn,
        attacked_defenders_last_turn, creature_attacked_defenders_this_turn,
        creature_blocked_attackers_this_turn, creatures_attacked_this_turn,
        creatures_blocked_this_turn, players_who_created_token_this_turn,
        players_who_flipped_coins_this_turn, players_who_discarded_card_this_turn,
        cards_discarded_this_turn_by_player, players_who_sacrificed_artifact_this_turn,
        batched_zone_change_trigger_fired,
        assassin_or_commander_dealt_combat_damage_this_turn,
        creature_types_dealt_combat_damage_this_turn, mana_spent_on_spells_this_turn,
        modal_modes_chosen_this_turn, modal_modes_chosen_this_game, revealed_cards,
        public_revealed_cards, card_face_registry, meld_pair_registry,
        player_actions_this_way, last_effect_counts_by_player, city_blessing,
        enduring_story, stack_trigger_event_batches, stack_trigger_firings, lki_cache,
        lki_copiable_values, lki_by_incarnation, lki_copiable_values_by_incarnation,
        departed_stack_spells, departed_activated_abilities, linked_exile_lki,
        pending_taps_for_mana_overrides, ring_level, ring_bearer, dungeon_progress,
        planar_die_actions_this_turn, combat_prevention_tally,
    );
    diff.objects(objects, &b.objects);
    diff.players(players, &b.players);
    // `GameRng`'s rendering omits its ChaCha core, so it is compared through its stream
    // position and outcome draws (the seed is `rng_seed`).
    diff.by_debug(
        "rng",
        &(rng.get_word_pos(), rng.outcome_draws()),
        &(b.rng.get_word_pos(), b.rng.outcome_draws()),
    );
    if !crate::types::game_state::pending_shields_loop_eq(&a, &b) {
        diff.push("pending_damage_replacements", None);
    }
    diff.fields
}

#[derive(Default)]
struct Diff {
    fields: Vec<RepetitionField>,
}

impl Diff {
    fn push(&mut self, field: &'static str, sub: Option<String>) {
        self.fields.push(RepetitionField { field, sub });
    }

    fn by_debug<T: Debug>(&mut self, field: &'static str, a: &T, b: &T) {
        if !rendered_eq(a, b) {
            self.push(field, None);
        }
    }

    fn objects(&mut self, a: &ObjectMap, b: &ObjectMap) {
        let mut subs = BTreeSet::new();
        for (id, a_object) in a.iter() {
            match b.get(id) {
                Some(b_object) => subs.extend(entry_diff(a_object, b_object)),
                None => {
                    subs.insert("<absent-from-b>".to_string());
                }
            }
        }
        if b.keys().any(|id| !a.contains_key(id)) {
            subs.insert("<absent-from-a>".to_string());
        }
        for sub in subs {
            self.push("objects", Some(sub));
        }
    }

    fn players(&mut self, a: &[Player], b: &[Player]) {
        let mut subs = BTreeSet::new();
        if a.len() != b.len() {
            subs.insert("<count>".to_string());
        }
        for (a_player, b_player) in a.iter().zip(b) {
            subs.extend(entry_diff(a_player, b_player));
            // `ManaPool`'s rendering omits its provenance.
            if a_player.mana_pool.is_verified() != b_player.mana_pool.is_verified() {
                subs.insert("mana_pool".to_string());
            }
        }
        for sub in subs {
            self.push("players", Some(sub));
        }
    }
}

/// The differing fields of two entries, by their [`rendered_eq`] renderings.
fn entry_diff<T: Debug>(a: &T, b: &T) -> Vec<String> {
    if format!("{a:?}") == format!("{b:?}") {
        return Vec::new();
    }
    let (a_text, b_text) = (canonical_debug(a), canonical_debug(b));
    let (a_fields, b_fields) = (debug_fields(&a_text), debug_fields(&b_text));
    let names: BTreeSet<&str> = a_fields.keys().chain(b_fields.keys()).copied().collect();
    names
        .into_iter()
        .filter(|name| a_fields.get(name) != b_fields.get(name))
        .map(str::to_string)
        .collect()
}

/// A pretty `Debug` struct rendering split by top-level field: each field's name and lines.
fn debug_fields(text: &str) -> BTreeMap<&str, Vec<&str>> {
    let mut fields: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut current = "<head>";
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix("    ")
            .filter(|rest| !rest.starts_with(' '))
            .and_then(|rest| rest.split_once(':'))
            .map(|(name, _)| name)
            .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            current = name;
        }
        fields.entry(current).or_default().push(line);
    }
    fields
}

/// The journal records one repetition appended, in journal order.
#[derive(Debug, Clone, PartialEq)]
pub struct RepetitionSlice {
    pub entries: im::Vector<ResolvedCommandJournalEntry>,
    pub nodes: im::Vector<SettlementNode>,
    pub produced: im::Vector<ProducedManaUnit>,
    pub spent: im::Vector<SpentManaUnit>,
    pub settles: im::Vector<ResolvedCommandOrdinal>,
}

/// The lengths of a journal's record vectors.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JournalLengths {
    entries: usize,
    nodes: usize,
    produced: usize,
    spent: usize,
    settles: usize,
}

impl JournalLengths {
    pub(crate) fn of(journal: &ResolvedRulesJournal) -> Self {
        Self {
            entries: journal.entries().len(),
            nodes: journal.nodes().len(),
            produced: journal.produced_mana().len(),
            spent: journal.spent_mana().len(),
            settles: journal.settles().len(),
        }
    }
}

impl RepetitionSlice {
    /// What `journal` holds past `start`, by position.
    pub(crate) fn appended(journal: &ResolvedRulesJournal, start: JournalLengths) -> Self {
        Self {
            entries: journal.entries().skip(start.entries),
            nodes: journal.nodes().skip(start.nodes),
            produced: journal.produced_mana().skip(start.produced),
            spent: journal.spent_mana().skip(start.spent),
            settles: journal.settles().skip(start.settles),
        }
    }
}

/// The slice `b`'s journal appended to `a`'s, or `None` unless `b`'s journal extends `a`'s
/// record for record within `a`'s turn: the turn boundary truncates the journal and restarts its
/// ordinals, so a new turn's first records can repeat the last turn's.
pub fn slice_between(a: &GameState, b: &GameState) -> Option<RepetitionSlice> {
    fn extends<T: PartialEq + Clone>(a: &im::Vector<T>, b: &im::Vector<T>) -> bool {
        a.len() <= b.len() && a.iter().eq(b.iter().take(a.len()))
    }
    let same_turn = a.turn_number == b.turn_number;
    let (a, b) = (&a.resolved_rules_journal, &b.resolved_rules_journal);
    (same_turn
        && extends(a.entries(), b.entries())
        && extends(a.nodes(), b.nodes())
        && extends(a.produced_mana(), b.produced_mana())
        && extends(a.spent_mana(), b.spent_mana())
        && extends(a.settles(), b.settles()))
    .then(|| RepetitionSlice::appended(b, JournalLengths::of(a)))
}

/// A high-water mark a repetition mints identities from; each operand it minted advances by the
/// mark's stride.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, strum::EnumIter)]
pub(crate) enum Allocator {
    CommandOrdinal,
    NodeOrdinal,
    /// CR 400.7 + CR 111.1: a moved object or a new token is a new object with a fresh id.
    Object,
    /// CR 613.7: a fresh timestamp orders the new object or effect after every earlier one.
    Timestamp,
    Pip,
    DelayedTriggerToken,
    DelayedTriggerInstance,
    ExtraPhase,
    SpellAnnouncement,
    LogicalZoneChangeGroup,
    TrackedSet,
    DrawSequenceFrame,
    DiscardFrame,
    PostReplacementFrame,
}

impl Allocator {
    fn read(self, state: &GameState) -> u64 {
        match self {
            Self::CommandOrdinal => state.resolved_rules_journal.next_command_ordinal().0,
            Self::NodeOrdinal => {
                state
                    .resolved_rules_journal
                    .next_settlement_node_ordinal()
                    .0
            }
            Self::Object => state.next_object_id,
            Self::Timestamp => state.next_timestamp,
            Self::Pip => state.next_pip_id,
            Self::DelayedTriggerToken => state.next_delayed_trigger_token,
            Self::DelayedTriggerInstance => state.next_delayed_trigger_instance,
            Self::ExtraPhase => state.next_extra_phase_id,
            Self::SpellAnnouncement => state.next_spell_announcement,
            Self::LogicalZoneChangeGroup => state.next_logical_zone_change_group_id,
            Self::TrackedSet => state.next_tracked_set_id,
            Self::DrawSequenceFrame => state.resolution_stack.next_draw_sequence_frame_id(),
            Self::DiscardFrame => state.resolution_stack.next_discard_frame_id(),
            Self::PostReplacementFrame => state.resolution_stack.last_post_replacement_frame_id(),
        }
    }

    fn write(self, state: &mut GameState, value: u64) {
        match self {
            // Re-recording allocates the journal's own ordinals.
            Self::CommandOrdinal | Self::NodeOrdinal => {}
            Self::Object => state.next_object_id = value,
            Self::Timestamp => state.next_timestamp = value,
            Self::Pip => state.next_pip_id = value,
            Self::DelayedTriggerToken => state.next_delayed_trigger_token = value,
            Self::DelayedTriggerInstance => state.next_delayed_trigger_instance = value,
            Self::ExtraPhase => state.next_extra_phase_id = value,
            Self::SpellAnnouncement => state.next_spell_announcement = value,
            Self::LogicalZoneChangeGroup => state.next_logical_zone_change_group_id = value,
            Self::TrackedSet => state.next_tracked_set_id = value,
            Self::DrawSequenceFrame => state
                .resolution_stack
                .restore_next_draw_sequence_frame_id(value),
            Self::DiscardFrame => state.resolution_stack.restore_next_discard_frame_id(value),
            Self::PostReplacementFrame => state
                .resolution_stack
                .restore_last_post_replacement_frame_id(value),
        }
    }
}

/// Every allocator's mark on one frame. The interaction serial is a decimal string, kept beside
/// its generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Marks {
    numeric: BTreeMap<Allocator, u64>,
    interaction_generation: u64,
    interaction_serial: String,
}

/// How far each mark moved over one repetition; the serial's in `increment_decimal` steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Strides {
    numeric: BTreeMap<Allocator, u64>,
    interaction_serial: u64,
}

impl Marks {
    pub(crate) fn of(state: &GameState) -> Self {
        use strum::IntoEnumIterator;
        Self {
            numeric: Allocator::iter().map(|a| (a, a.read(state))).collect(),
            interaction_generation: state.interaction_generation,
            interaction_serial: state.next_interaction_serial.clone(),
        }
    }

    /// An allocator operand at or above its mark here was minted in the repetition and advances
    /// by the stride; a smaller one names something older and stays. `None` on overflow.
    pub(crate) fn advance_minted(
        &self,
        strides: &Strides,
        allocator: Allocator,
        value: &mut u64,
    ) -> Option<()> {
        if *value >= self.numeric[&allocator] {
            *value = value.checked_add(strides.numeric[&allocator])?;
        }
        Some(())
    }

    /// Sets every mark of `state` to this one advanced by `strides`; `None` when the serial would
    /// roll over into the next generation.
    pub(crate) fn restore_advanced(&self, strides: &Strides, state: &mut GameState) -> Option<()> {
        let mut serial = self.interaction_serial.clone();
        for _ in 0..strides.interaction_serial {
            serial = crate::game::interaction::increment_decimal(&serial)?;
        }
        for (&allocator, &mark) in &self.numeric {
            allocator.write(state, mark.checked_add(strides.numeric[&allocator])?);
        }
        state.interaction_generation = self.interaction_generation;
        state.next_interaction_serial = serial;
        Some(())
    }
}

impl Strides {
    /// The marks' movement from `s1` to `s2`; `None` when one moved backwards or the serial
    /// changed generation.
    pub(crate) fn measure(s1: &GameState, s2: &GameState) -> Option<Self> {
        let (a, b) = (Marks::of(s1), Marks::of(s2));
        let numeric = a
            .numeric
            .iter()
            .map(|(&allocator, &mark)| Some((allocator, b.numeric[&allocator].checked_sub(mark)?)))
            .collect::<Option<_>>()?;
        if a.interaction_generation != b.interaction_generation {
            return None;
        }
        Some(Self {
            numeric,
            interaction_serial: serial_steps(&a.interaction_serial, &b.interaction_serial)?,
        })
    }
}

/// The `increment_decimal` steps from serial `from` to serial `to`; `None` when `to` is smaller
/// or not reached.
fn serial_steps(from: &str, to: &str) -> Option<u64> {
    let below = |a: &str, b: &str| (a.len(), a) < (b.len(), b);
    let mut current = from.to_string();
    let mut steps = 0;
    while current != to {
        if !below(&current, to) {
            return None;
        }
        current = crate::game::interaction::increment_decimal(&current)?;
        steps += 1;
    }
    Some(steps)
}

/// Where a numeric operand is stored.
pub(crate) enum ReadingRef<'a> {
    U8(&'a mut u8),
    U32(&'a mut u32),
    U64(&'a mut u64),
    Usize(&'a mut usize),
    I32(&'a mut i32),
}

/// The resource kind a recorded amount, or a magnitude read off it, belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ResourceKey {
    Life,
    Energy,
    Counters,
}

/// One integer a slice records, by how it moves from one repetition to the next.
pub(crate) enum Operand<'a> {
    /// Drawn from an allocator: minted in the repetition when at or above its mark.
    Id(Allocator, &'a mut u64),
    Object(&'a mut ObjectId),
    /// The incarnation of the named object, as recorded before the object's id is visited.
    Incarnation(ObjectId, &'a mut u64),
    /// A count or magnitude read off the state.
    Reading(Option<ResourceKey>, ReadingRef<'a>),
    /// A recorded change to a resource.
    Amount(ResourceKey, ReadingRef<'a>),
}

/// The operand-advance authority: every integer operand a slice record carries, in a fixed
/// order. Destructuring is exhaustive, so a new field fails to compile until classified; a field
/// bound `_` carries no operand, or carries one only inside rules text, copiable values or a
/// frame, and is compared whole, so a difference there refuses the delta.
pub(crate) trait AdvanceOperands {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>));
}

impl<T: AdvanceOperands> AdvanceOperands for Option<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        if let Some(value) = self {
            value.operands(f);
        }
    }
}

impl<T: AdvanceOperands> AdvanceOperands for Vec<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        self.iter_mut().for_each(|value| value.operands(f));
    }
}

impl<T: AdvanceOperands> AdvanceOperands for Box<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        self.as_mut().operands(f);
    }
}

impl AdvanceOperands for ObjectId {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Object(self));
    }
}

impl AdvanceOperands for ObjectIncarnationRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            incarnation,
        } = self;
        f(Operand::Incarnation(*object_id, incarnation));
        f(Operand::Object(object_id));
    }
}

impl AdvanceOperands for ResolvedCommandOrdinal {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::CommandOrdinal, &mut self.0));
    }
}

impl AdvanceOperands for SettlementNodeOrdinal {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::NodeOrdinal, &mut self.0));
    }
}

impl AdvanceOperands for ManaPipId {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::Pip, &mut self.0));
    }
}

fn reading(f: &mut impl FnMut(Operand<'_>), value: ReadingRef<'_>) {
    f(Operand::Reading(None, value));
}

impl AdvanceOperands for RulesExecutionNodeRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Proposal(ordinal) | Self::PlayerLeave(ordinal) => ordinal.operands(f),
            Self::ActivatedMana(ordinal)
            | Self::TriggeredMana(ordinal)
            | Self::Payment(ordinal) => ordinal.operands(f),
        }
    }
}

impl AdvanceOperands for ManaPaymentRecipient {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Object(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for TriggerDefinitionRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            occurrence: _,
        } = self;
        source.operands(f);
    }
}

impl AdvanceOperands for RulesExecutionNodeKind {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Proposal | Self::PlayerLeave => {}
            Self::ActivatedMana { source } => source.operands(f),
            Self::TriggeredMana { source, trigger } => {
                source.operands(f);
                trigger.operands(f);
            }
            Self::Payment {
                payer: _,
                recipient,
            } => recipient.operands(f),
        }
    }
}

impl AdvanceOperands for SettlementNode {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            ordinal,
            identity,
            kind,
            caused_by,
            depends_on,
            bundle_parent,
            produced_pips,
            spent_pips,
            journal_ordinals,
        } = self;
        ordinal.operands(f);
        identity.operands(f);
        kind.operands(f);
        caused_by.operands(f);
        depends_on.operands(f);
        bundle_parent.operands(f);
        produced_pips.operands(f);
        spent_pips.operands(f);
        journal_ordinals.operands(f);
    }
}

impl AdvanceOperands for ManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            color: _,
            source_id,
            pip_id,
            supertype: _,
            source_could_produce_two_or_more_colors: _,
            restrictions: _,
            grants: _,
            expiry: _,
        } = self;
        source_id.operands(f);
        pip_id.operands(f);
    }
}

impl AdvanceOperands for ProducedManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { unit, producer } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for SpentManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            unit,
            producer,
            payment,
            recipient,
        } = self;
        unit.operands(f);
        producer.operands(f);
        payment.operands(f);
        recipient.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaInsertCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            unit,
            producer,
        } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaSpentUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { unit, producer } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaSpendCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            payer: _,
            recipient,
            payment,
            units,
        } = self;
        recipient.operands(f);
        payment.operands(f);
        units.operands(f);
    }
}

impl AdvanceOperands for ResolvedPlayerEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            edit,
            cause,
        } = self;
        match edit {
            ResolvedPlayerEdit::Life { delta } => {
                f(Operand::Amount(ResourceKey::Life, ReadingRef::I32(delta)))
            }
            ResolvedPlayerEdit::Energy { delta } => {
                f(Operand::Amount(ResourceKey::Energy, ReadingRef::I32(delta)))
            }
            ResolvedPlayerEdit::Counter { kind: _, delta } => f(Operand::Amount(
                ResourceKey::Counters,
                ReadingRef::I32(delta),
            )),
            ResolvedPlayerEdit::Speed { old: _, new: _ } => {}
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectStatusCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            status: _,
            expected_old: _,
            new: _,
            cause,
        } = self;
        object.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectCounterCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            counter_type: _,
            expected_old,
            edit,
            cause,
        } = self;
        object.operands(f);
        f(Operand::Reading(
            Some(ResourceKey::Counters),
            ReadingRef::U32(expected_old),
        ));
        match edit {
            ResolvedObjectCounterEdit::Add { actor: _, count }
            | ResolvedObjectCounterEdit::Remove { count } => f(Operand::Amount(
                ResourceKey::Counters,
                ReadingRef::U32(count),
            )),
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectTransformCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_old_transformed: _,
            resulting_transformed: _,
            resulting_timestamp,
            resulting_transformation_count,
            cause,
        } = self;
        object.operands(f);
        f(Operand::Id(Allocator::Timestamp, resulting_timestamp));
        reading(f, ReadingRef::U32(resulting_transformation_count));
        cause.operands(f);
    }
}

impl AdvanceOperands for AttachTarget {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Object(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for ResolvedAttachmentCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            attachment,
            expected_old_host,
            resulting_host,
            resulting_timestamp,
            cause,
        } = self;
        attachment.operands(f);
        expected_old_host.operands(f);
        resulting_host.operands(f);
        if let Some(timestamp) = resulting_timestamp {
            f(Operand::Id(Allocator::Timestamp, timestamp));
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for AttackTarget {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Planeswalker(object) | Self::Battle(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for AttackerInfo {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            defending_player: _,
            attack_target,
            blocked: _,
            band_id: _,
        } = self;
        object_id.operands(f);
        attack_target.operands(f);
    }
}

impl AdvanceOperands for DamageAssignment {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { target, amount } = self;
        match target {
            DamageTarget::Object(object) => object.operands(f),
            DamageTarget::Player(_) => {}
        }
        f(Operand::Reading(
            Some(ResourceKey::Life),
            ReadingRef::U32(amount),
        ));
    }
}

impl AdvanceOperands for CombatParticipation {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            attacking,
            blocking,
            blocked_by,
            damage_assignments,
            attacked_by,
            outgoing_attack_target_identity,
        } = self;
        attacking.operands(f);
        blocking.operands(f);
        blocked_by.operands(f);
        damage_assignments.operands(f);
        attacked_by.operands(f);
        if let Some(identity) = outgoing_attack_target_identity {
            identity.operands(f);
        }
    }
}

impl AdvanceOperands for ResolvedCombatMembershipCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            edit,
            cause,
        } = self;
        object.operands(f);
        match edit {
            ResolvedCombatMembershipEdit::Attack {
                resulting_defending_player: _,
                resulting_attack_target,
                resulting_attack_target_identity,
            } => {
                resulting_attack_target.operands(f);
                resulting_attack_target_identity.operands(f);
            }
            ResolvedCombatMembershipEdit::Block {
                resulting_attacker,
                expected_attacker_blocked: _,
            } => resulting_attacker.operands(f),
            ResolvedCombatMembershipEdit::MarkBlocked => {}
            ResolvedCombatMembershipEdit::Remove {
                expected_participation,
            } => expected_participation.operands(f),
            ResolvedCombatMembershipEdit::RetireAttacked {
                expected_attacked_by,
            } => expected_attacked_by.operands(f),
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedControllerOverrideCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_old_base_controller: _,
            expected_old_controller: _,
            resulting_controller: _,
            zone_change_index,
            battlefield_entry_index,
            cause,
        } = self;
        object.operands(f);
        for index in [zone_change_index, battlefield_entry_index]
            .into_iter()
            .flatten()
        {
            reading(f, ReadingRef::Usize(index));
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedEntryProvenanceCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_old_source,
            resulting_source,
            cause,
        } = self;
        object.operands(f);
        expected_old_source.operands(f);
        resulting_source.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectCeaseCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_zone: _,
            owner: _,
            cause,
        } = self;
        object.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedPlayerLeaveCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { player: _, cause } = self;
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedTokenCreationCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            owner: _,
            entry_timestamp,
            entry_turn: _,
            body: _,
            resulting_tapped: _,
            entry_choices: _,
            resulting_next_object_id,
            cause,
        } = self;
        object.operands(f);
        f(Operand::Id(Allocator::Timestamp, entry_timestamp));
        f(Operand::Id(Allocator::Object, resulting_next_object_id));
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedInformationCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            occurrences,
            audience: _,
            lifetime,
            edit: _,
            cause,
        } = self;
        occurrences.operands(f);
        match lifetime {
            ResolvedInformationLifetime::UntilStackObjectLeaves { stack_entry } => {
                stack_entry.operands(f)
            }
            ResolvedInformationLifetime::UntilActionBoundary
            | ResolvedInformationLifetime::UntilZoneChange => {}
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for SpellCastRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            name: _,
            core_types: _,
            supertypes: _,
            subtypes: _,
            keywords: _,
            colors: _,
            mana_value: _,
            has_x_in_cost: _,
            has_adventure: _,
            from_zone: _,
            from_outside_game: _,
            cast_variant: _,
            was_kicked: _,
            spell_object_id,
            prepared_copy_source,
        } = self;
        spell_object_id.operands(f);
        prepared_copy_source.operands(f);
    }
}

impl AdvanceOperands for AbilityUsageKey {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            provenance,
            description: _,
            fingerprint: _,
            grant_chain,
        } = self;
        source.operands(f);
        provenance.operands(f);
        grant_chain.operands(f);
    }
}

impl AdvanceOperands for AttachmentSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            identity,
            controller: _,
            kind: _,
        } = self;
        object_id.operands(f);
        identity.operands(f);
    }
}

impl AdvanceOperands for LKISnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            name: _,
            token_image_ref: _,
            power,
            toughness,
            base_power,
            base_toughness,
            mana_value: _,
            controller: _,
            owner: _,
            card_types: _,
            subtypes: _,
            supertypes: _,
            keywords: _,
            colors: _,
            chosen_attributes: _,
            counters,
            tapped: _,
            is_suspected: _,
            was_prepared: _,
            attachments,
            intensity,
        } = self;
        for value in [power, toughness, base_power, base_toughness]
            .into_iter()
            .flatten()
        {
            reading(f, ReadingRef::I32(value));
        }
        let mut counters: Vec<_> = counters.iter_mut().collect();
        counters.sort_by(|a, b| a.0.cmp(b.0));
        for (_, count) in counters {
            f(Operand::Reading(
                Some(ResourceKey::Counters),
                ReadingRef::U32(count),
            ));
        }
        attachments.operands(f);
        reading(f, ReadingRef::U32(intensity));
    }
}

impl AdvanceOperands for ActivationTargetFact {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Player(_) => {}
            Self::Object { id, lki } => {
                id.operands(f);
                lki.operands(f);
            }
        }
    }
}

impl AdvanceOperands for AbilityActivationRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            activator: _,
            source,
            source_lki,
            source_zone: _,
            ability_tag: _,
            is_loyalty_ability: _,
            activation_cost: _,
            targets,
        } = self;
        source.operands(f);
        source_lki.operands(f);
        targets.operands(f);
    }
}

impl AdvanceOperands for DamageRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            source_controller: _,
            target,
            target_controller: _,
            target_incarnation,
            source_incarnation,
            amount,
            is_combat: _,
            source_name: _,
            source_core_types: _,
            source_subtypes: _,
            source_supertypes: _,
            source_keywords: _,
            source_power,
            source_toughness,
            source_colors: _,
            source_mana_value: _,
            source_controller_snapshot: _,
            source_owner: _,
            source_zone: _,
            excess,
        } = self;
        if let Some(incarnation) = source_incarnation {
            f(Operand::Incarnation(*source_id, incarnation));
        }
        source_id.operands(f);
        if let (TargetRef::Object(object), Some(incarnation)) = (&*target, target_incarnation) {
            f(Operand::Incarnation(*object, incarnation));
        }
        match target {
            TargetRef::Object(object) => object.operands(f),
            TargetRef::Player(_) => {}
        }
        f(Operand::Amount(ResourceKey::Life, ReadingRef::U32(amount)));
        for value in [source_power, source_toughness].into_iter().flatten() {
            reading(f, ReadingRef::I32(value));
        }
        f(Operand::Reading(
            Some(ResourceKey::Life),
            ReadingRef::U32(excess),
        ));
    }
}

impl AdvanceOperands for PlayerActionKind {
    fn operands(&mut self, _: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::AcceptedOptionalEffect
            | Self::SearchedLibrary
            | Self::Scry
            | Self::Surveil
            | Self::CollectEvidence
            | Self::ShuffledLibrary
            | Self::Proliferate
            | Self::Investigate
            | Self::Forage
            | Self::Draw => {}
        }
    }
}

impl AdvanceOperands for ResolvedTurnTally {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::AbilityResolved {
                source,
                ability_index: _,
            } => source.operands(f),
            Self::ObjectTapped { object } | Self::CounterPlacement { object } => object.operands(f),
        }
    }
}

impl AdvanceOperands for ResolvedTriggerLedgerEdit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::OncePerTurn
            | Self::OncePerGame
            | Self::OncePerOpponentPerTurn { opponent: _ }
            | Self::IndicatedActionTaken { player: _ } => {}
            Self::MaxTimesPerTurn { expected_old } => reading(f, ReadingRef::U32(expected_old)),
            Self::BatchedZoneChanges {
                turn_zone_change_keys,
            } => {
                for (_, index) in turn_zone_change_keys {
                    reading(f, ReadingRef::Usize(index));
                }
            }
        }
    }
}

impl AdvanceOperands for ResolvedLedgerEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { edit, cause } = self;
        match edit {
            ResolvedLedgerEdit::SpellCast {
                player: _,
                record,
                expected_turn_count,
                expected_game_count,
                expected_turn_history_len,
                expected_game_history_len,
            } => {
                record.operands(f);
                reading(f, ReadingRef::U8(expected_turn_count));
                for value in [
                    expected_game_count,
                    expected_turn_history_len,
                    expected_game_history_len,
                ] {
                    reading(f, ReadingRef::U32(value));
                }
            }
            ResolvedLedgerEdit::AbilityActivated {
                key,
                expected_turn_count,
                expected_game_count,
                record,
                expected_turn_history_len,
            } => {
                key.operands(f);
                reading(f, ReadingRef::U32(expected_turn_count));
                reading(f, ReadingRef::U32(expected_game_count));
                record.operands(f);
                if let Some(len) = expected_turn_history_len {
                    reading(f, ReadingRef::U32(len));
                }
            }
            ResolvedLedgerEdit::CrimeCommitted {
                player: _,
                expected_turn_count,
            } => reading(f, ReadingRef::U32(expected_turn_count)),
            ResolvedLedgerEdit::TriggerFired { trigger, edit } => {
                trigger.operands(f);
                edit.operands(f);
            }
            ResolvedLedgerEdit::OncePerTurnPermission {
                source,
                permission: _,
            } => source.operands(f),
            ResolvedLedgerEdit::CardsDrawn {
                player: _,
                drawn_object,
                attempted_empty_library: _,
                expected_has_drawn_this_turn: _,
                resulting_has_drawn_this_turn: _,
                expected_cards_drawn_this_turn,
                resulting_cards_drawn_this_turn,
                expected_cards_drawn_this_step,
                resulting_cards_drawn_this_step,
                expected_drew_from_empty_library: _,
                resulting_drew_from_empty_library: _,
                expected_drawn_cards_len,
                resulting_drawn_cards_len,
                expected_first_card_drawn_this_turn,
                resulting_first_card_drawn_this_turn,
            } => {
                drawn_object.operands(f);
                for value in [
                    expected_cards_drawn_this_turn,
                    resulting_cards_drawn_this_turn,
                    expected_cards_drawn_this_step,
                    resulting_cards_drawn_this_step,
                    expected_drawn_cards_len,
                    resulting_drawn_cards_len,
                ] {
                    reading(f, ReadingRef::U32(value));
                }
                expected_first_card_drawn_this_turn.operands(f);
                resulting_first_card_drawn_this_turn.operands(f);
            }
            ResolvedLedgerEdit::LoopDecisionTallied {
                counter: _,
                expected_old,
            } => reading(f, ReadingRef::U64(expected_old)),
            ResolvedLedgerEdit::TurnTally {
                tally,
                expected_old,
            } => {
                tally.operands(f);
                reading(f, ReadingRef::U32(expected_old));
            }
            ResolvedLedgerEdit::PlayerActionRecorded {
                player: _,
                action,
                expected_len,
            } => {
                action.operands(f);
                reading(f, ReadingRef::U32(expected_len));
            }
            ResolvedLedgerEdit::DamageDealt {
                record,
                expected_len,
            } => {
                record.operands(f);
                reading(f, ReadingRef::U32(expected_len));
            }
            ResolvedLedgerEdit::CreatureFought { fighter } => fighter.operands(f),
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedLibraryShuffleCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            precondition_order,
            resulting_order,
            pre_word_pos: _,
            post_word_pos: _,
            cause,
        } = self;
        precondition_order.operands(f);
        resulting_order.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedFrameTransitionCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            transition: _,
            cause,
        } = self;
        cause.operands(f);
    }
}

impl AdvanceOperands for RetainedStickerTimestamp {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            locator: _,
            prior_timestamp,
            timestamp,
        } = self;
        f(Operand::Id(Allocator::Timestamp, prior_timestamp));
        f(Operand::Id(Allocator::Timestamp, timestamp));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;
    use std::collections::{HashMap, HashSet};

    fn board() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(7);
        let bear = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        (state, bear)
    }

    fn rendered(value: &mut impl AdvanceOperands) -> Vec<String> {
        let number = |value: &ReadingRef<'_>| match value {
            ReadingRef::U8(v) => u64::from(**v),
            ReadingRef::U32(v) => u64::from(**v),
            ReadingRef::U64(v) => **v,
            ReadingRef::Usize(v) => **v as u64,
            ReadingRef::I32(v) => **v as u64,
        };
        let mut out = Vec::new();
        value.operands(&mut |operand| {
            out.push(match operand {
                Operand::Id(allocator, v) => format!("Id({allocator:?}, {v})"),
                Operand::Object(id) => format!("Object({})", id.0),
                Operand::Incarnation(id, v) => format!("Incarnation({}, {v})", id.0),
                Operand::Reading(key, v) => format!("Reading({key:?}, {})", number(&v)),
                Operand::Amount(key, v) => format!("Amount({key:?}, {})", number(&v)),
            })
        });
        out
    }

    fn counter(object: u64, cause: u64) -> ResolvedObjectCounterCommand {
        ResolvedObjectCounterCommand {
            object: ObjectIncarnationRef::of(ObjectId(object), 2),
            counter_type: crate::types::counter::CounterType::Plus1Plus1,
            expected_old: 3,
            edit: ResolvedObjectCounterEdit::Add {
                actor: PlayerId(0),
                count: 1,
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(cause)),
        }
    }

    fn tap(object: u64, cause: u64) -> ResolvedObjectStatusCommand {
        ResolvedObjectStatusCommand {
            object: ObjectIncarnationRef::of(ObjectId(object), 0),
            status: crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
            expected_old: false,
            new: true,
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(cause)),
        }
    }

    #[test]
    fn the_walker_classifies_each_operand_of_a_command() {
        assert_eq!(
            rendered(&mut counter(5, 10)),
            [
                "Incarnation(5, 2)",
                "Object(5)",
                "Reading(Some(Counters), 3)",
                "Amount(Counters, 1)",
                "Id(CommandOrdinal, 10)",
            ]
        );
        let mut unit = crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(40),
            false,
            Vec::new(),
        );
        unit.pip_id = ManaPipId(7);
        let mut insert = ResolvedManaInsertCommand {
            player: PlayerId(0),
            unit,
            producer: RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(4)),
        };
        assert_eq!(
            rendered(&mut insert),
            ["Object(40)", "Id(Pip, 7)", "Id(NodeOrdinal, 4)"]
        );
    }

    /// Frames before and after a repetition that minted three objects and four journal entries.
    fn stride_frames() -> (GameState, GameState) {
        let mut s1 = GameState::new_two_player(7);
        s1.next_object_id = 40;
        for _ in 0..10 {
            s1.resolved_rules_journal.begin_proposal().unwrap();
        }
        let mut s2 = s1.clone();
        s2.next_object_id = 43;
        for _ in 0..4 {
            s2.resolved_rules_journal.begin_proposal().unwrap();
        }
        (s1, s2)
    }

    #[test]
    fn minted_operands_advance_by_the_stride_and_older_ones_stay() {
        let (s1, s2) = stride_frames();
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        let start = Marks::of(&s1);
        let advanced =
            |mut commands: (ResolvedObjectStatusCommand, ResolvedObjectCounterCommand)| {
                let mut advance = |operand: Operand<'_>| match operand {
                    Operand::Id(allocator, value) => {
                        start.advance_minted(&strides, allocator, value).unwrap()
                    }
                    Operand::Object(id) => start
                        .advance_minted(&strides, Allocator::Object, &mut id.0)
                        .unwrap(),
                    Operand::Incarnation(..) | Operand::Reading(..) | Operand::Amount(..) => {}
                };
                commands.0.operands(&mut advance);
                commands.1.operands(&mut advance);
                commands
            };
        // The minted Treasure (41) and the repetition's own proposal (10) advance; the older
        // creature (5) and the earlier proposal (2) stay.
        assert_eq!(
            advanced((tap(41, 10), counter(5, 2))),
            (tap(44, 14), counter(5, 2))
        );
        assert_ne!(
            advanced((tap(41, 10), counter(5, 2))),
            (tap(45, 14), counter(5, 2)),
            "an off-stride minted id"
        );
    }

    #[test]
    fn strides_measure_each_mark_and_the_serial_in_steps() {
        let (mut s1, mut s2) = stride_frames();
        s1.next_interaction_serial = "8".to_string();
        s2.next_interaction_serial = "12".to_string();
        s2.next_timestamp = s1.next_timestamp + 2;
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        assert_eq!(strides.numeric[&Allocator::Object], 3);
        assert_eq!(strides.numeric[&Allocator::CommandOrdinal], 4);
        assert_eq!(strides.numeric[&Allocator::Timestamp], 2);
        assert_eq!(strides.numeric[&Allocator::DrawSequenceFrame], 0);
        assert_eq!(strides.interaction_serial, 4);

        let mut s3 = s2.clone();
        Marks::of(&s2)
            .restore_advanced(&strides, &mut s3)
            .expect("no rollover");
        assert_eq!(s3.next_object_id, 46);
        assert_eq!(s3.next_timestamp, s2.next_timestamp + 2);
        assert_eq!(s3.next_interaction_serial, "16");

        let refused = |edit: fn(&mut GameState)| {
            let mut s2 = s2.clone();
            edit(&mut s2);
            Strides::measure(&s1, &s2)
        };
        assert_eq!(refused(|s| s.interaction_generation += 1), None);
        assert_eq!(
            refused(|s| s.next_interaction_serial = "7".to_string()),
            None
        );
        assert_eq!(
            refused(|s| s.next_interaction_serial = "08".to_string()),
            None
        );
        assert_eq!(refused(|s| s.next_object_id = 39), None);

        let mut full = s2.clone();
        full.next_interaction_serial = "9".repeat(32);
        assert_eq!(
            Marks::of(&full).restore_advanced(&strides, &mut s3),
            None,
            "the serial would roll over into the next generation"
        );
    }

    #[test]
    fn a_slice_spans_one_turn_of_the_journal() {
        let (mut a, _) = board();
        a.resolved_rules_journal.begin_proposal().unwrap();
        let mut b = a.clone();
        b.resolved_rules_journal.begin_proposal().unwrap();
        let slice = slice_between(&a, &b).expect("a within-turn pair has a slice");
        assert_eq!((slice.entries.len(), slice.nodes.len()), (1, 1));

        let mut next = b.clone();
        next.turn_number += 1;
        next.reset_resolved_rules_journal();
        assert_eq!(slice_between(&b, &next), None, "truncated");
        next.resolved_rules_journal.begin_proposal().unwrap();
        next.resolved_rules_journal.begin_proposal().unwrap();
        assert_eq!(
            next.resolved_rules_journal.entries(),
            b.resolved_rules_journal.entries(),
            "the next turn restarts the same records"
        );
        assert_eq!(slice_between(&a, &next), None, "restarted");
    }

    fn reported(a: &GameState, b: &GameState) -> Vec<String> {
        repetition_state_diff(a, b)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_difference_in_any_compared_field_is_reported() {
        let (base, bear) = board();
        type Plant = fn(&mut GameState, ObjectId);
        let plants: [(Plant, &str); 7] = [
            (|s, _| s.turn_number += 1, "turn_number"),
            (|s, _| s.planar_deck.push_back(ObjectId(999)), "planar_deck"),
            (
                |s, bear| {
                    s.object_tap_count_this_turn.insert(bear, 1);
                },
                "object_tap_count_this_turn",
            ),
            (
                |s, bear| s.objects.get_mut(&bear).unwrap().tapped = true,
                "objects.*.tapped",
            ),
            (|s, _| s.players[1].life -= 1, "players.*.life"),
            (
                |s, _| s.players[0].mana_pool.mark_unverified(),
                "players.*.mana_pool",
            ),
            (
                |s, _| {
                    let pos = s.rng.get_word_pos();
                    s.rng.set_word_pos(pos + 16)
                },
                "rng",
            ),
        ];
        for (plant, field) in plants {
            let mut planted = base.clone();
            plant(&mut planted, bear);
            assert_eq!(reported(&base, &planted), [field], "plant in {field}");
        }
    }

    #[test]
    fn excluded_fields_are_named_by_rule() {
        let (base, _) = board();
        let mut planted = base.clone();
        planted.state_revision += 1;
        planted.priority_pass_count += 1;
        assert_eq!(reported(&base, &planted), Vec::<String>::new());

        let source = include_str!("repetition_delta.rs");
        let body = &source[..source
            .find("compare!(by_debug")
            .expect("the comparison follows the bindings")];
        let mut excluded = 0;
        let lines: Vec<&str> = body.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if crate::source_census::code(line)
                .trim_end()
                .ends_with(": _,")
            {
                excluded += 1;
                assert!(
                    lines[index - 1].trim_start().starts_with("//"),
                    "{line} has no rule"
                );
            }
        }
        assert!(
            excluded >= 12,
            "the walk found {excluded} excluded bindings"
        );
    }

    #[test]
    fn a_clone_of_a_live_state_compares_equal() {
        let (base, bear) = board();
        assert_eq!(reported(&base, &base.clone()), Vec::<String>::new());

        // Equal hashed containers built separately differ only in iteration order.
        let keys: Vec<ObjectId> = (100..116).map(ObjectId).collect();
        let counter_types: Vec<_> = (0..8)
            .map(|n| crate::types::CounterType::Generic(format!("c{n}")))
            .collect();
        let mut a = base.clone();
        a.object_tap_count_this_turn = keys.iter().map(|&id| (id, 1)).collect();
        a.objects.get_mut(&bear).unwrap().counters =
            counter_types.iter().cloned().map(|c| (c, 1)).collect();
        let mut b = a.clone();
        let rebuilt = (0..64).find_map(|_| {
            let taps: HashMap<ObjectId, u32> = keys.iter().rev().map(|&id| (id, 1)).collect();
            let counters: HashMap<_, u32> = counter_types
                .iter()
                .rev()
                .cloned()
                .map(|c| (c, 1))
                .collect();
            let a_counters = &a.objects.get(&bear).unwrap().counters;
            (format!("{taps:?}") != format!("{:?}", a.object_tap_count_this_turn)
                && format!("{counters:?}") != format!("{a_counters:?}"))
            .then_some((taps, counters))
        });
        let (taps, counters) = rebuilt.expect("separately built maps render in a different order");
        b.object_tap_count_this_turn = taps;
        b.objects.get_mut(&bear).unwrap().counters = counters;
        assert_eq!(reported(&a, &b), Vec::<String>::new());

        b.objects
            .get_mut(&bear)
            .unwrap()
            .counters
            .insert(counter_types[0].clone(), 2);
        assert_eq!(reported(&a, &b), ["objects.*.counters"]);
    }

    #[test]
    fn a_nested_map_compares_by_entries_and_a_list_by_order() {
        let (base, _) = board();
        let defenders: Vec<PlayerId> = (0..16).map(PlayerId).collect();
        let mut a = base.clone();
        a.creature_attacked_defenders_this_turn
            .insert(ObjectId(100), defenders.iter().copied().collect());
        let mut b = a.clone();
        let rendered = format!(
            "{:?}",
            a.creature_attacked_defenders_this_turn[&ObjectId(100)]
        );
        let rebuilt = (0..64)
            .map(|_| defenders.iter().rev().copied().collect::<HashSet<_>>())
            .find(|set| format!("{set:?}") != rendered)
            .expect("a separately built set renders in a different order");
        b.creature_attacked_defenders_this_turn
            .insert(ObjectId(100), rebuilt);
        assert_eq!(reported(&a, &b), Vec::<String>::new());

        let mut a = base.clone();
        a.lands_tapped_for_mana
            .insert(PlayerId(0), vec![ObjectId(1), ObjectId(2)]);
        let mut b = base.clone();
        b.lands_tapped_for_mana
            .insert(PlayerId(0), vec![ObjectId(2), ObjectId(1)]);
        assert_eq!(reported(&a, &b), ["lands_tapped_for_mana"]);
    }

    /// A pin `ResolvedAbility`'s `PartialEq` skips, and a total `LifeTotalReading`'s skips, are
    /// each reported.
    #[test]
    fn a_difference_a_partial_eq_skips_is_reported() {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::events::{GameEvent, LifeTotalReading};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::ObjectIncarnationRef;
        let (base, bear) = board();
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            bear,
            PlayerId(0),
        );
        let entry = StackEntry {
            id: ObjectId(900),
            source_id: bear,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: bear,
                ability: Box::new(ability),
            },
        };
        let life = |total| {
            vec![GameEvent::LifeChanged {
                player_id: PlayerId(1),
                amount: -1,
                new_total: LifeTotalReading(Some(total)),
            }]
        };
        let mut a = base.clone();
        a.departed_activated_abilities
            .insert(entry.id, entry.clone());
        a.stack_trigger_event_batches
            .insert(ObjectId(901), life(19));

        let mut pinned = a.clone();
        let StackEntryKind::ActivatedAbility { ability, .. } = &mut pinned
            .departed_activated_abilities
            .get_mut(&entry.id)
            .unwrap()
            .kind
        else {
            unreachable!()
        };
        ability
            .target_pins
            .push(Some(ObjectIncarnationRef::of(bear, 1)));
        assert_eq!(
            pinned.departed_activated_abilities,
            a.departed_activated_abilities
        );
        assert_eq!(reported(&a, &pinned), ["departed_activated_abilities"]);

        let mut reread = a.clone();
        reread
            .stack_trigger_event_batches
            .insert(ObjectId(901), life(18));
        assert_eq!(
            reread.stack_trigger_event_batches,
            a.stack_trigger_event_batches
        );
        assert_eq!(reported(&a, &reread), ["stack_trigger_event_batches"]);
    }

    fn debug_impls(file: &syn::File) -> Vec<String> {
        fn walk(items: &[syn::Item], out: &mut Vec<String>) {
            for item in items {
                match item {
                    syn::Item::Impl(item) => {
                        let is_debug = item
                            .trait_
                            .as_ref()
                            .and_then(|(_, path, _)| path.segments.last())
                            .is_some_and(|segment| segment.ident == "Debug");
                        if let (true, syn::Type::Path(ty)) = (is_debug, item.self_ty.as_ref()) {
                            if let Some(segment) = ty.path.segments.last() {
                                out.push(segment.ident.to_string());
                            }
                        }
                    }
                    syn::Item::Mod(module) => {
                        if let Some((_, items)) = &module.content {
                            walk(items, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&file.items, &mut out);
        out
    }

    #[test]
    fn every_hand_written_debug_impl_is_classified() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut found = std::collections::BTreeSet::new();
        let mut dirs = vec![root.join("src"), root.join("../phase-ast/src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("source dir reads") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).expect("source reads");
                    let file = syn::parse_file(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
                    found.extend(debug_impls(&file));
                }
            }
        }
        let classified: std::collections::BTreeSet<String> =
            DEBUG_CENSUS.iter().map(|(ty, _)| ty.to_string()).collect();
        assert!(found.contains("ManaPool"), "the walk found {found:?}");
        assert_eq!(found, classified);

        let commented = syn::parse_file("struct Foo; // impl fmt::Debug for Foo {}").unwrap();
        assert!(debug_impls(&commented).is_empty());
        let nested = syn::parse_file("mod m { impl std::fmt::Debug for Foo { } }").unwrap();
        assert_eq!(debug_impls(&nested), ["Foo"]);

        // Two pools equal in units, differing only in what `ManaPool`'s rendering omits.
        let (base, _) = board();
        let mut unverified = base.clone();
        unverified.players[0].mana_pool.mark_unverified();
        assert_eq!(
            format!("{:?}", base.players[0].mana_pool),
            format!("{:?}", unverified.players[0].mana_pool)
        );
        assert_eq!(reported(&base, &unverified), ["players.*.mana_pool"]);
    }
}
