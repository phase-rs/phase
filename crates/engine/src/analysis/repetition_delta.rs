//! The repetition comparator: which `GameState` fields differ between two states.
//!
//! Each field compares by [`rendered_eq`]: its `Debug` rendering, which sees every value
//! serialization and a hand-written `PartialEq` drop, with each map or set's entries sorted,
//! because two equal hashed containers built separately render in different orders. A field
//! outside the comparison is bound `_` below with the rule that makes it no part of the
//! position. Both sides are clones (analysis mutates no live state), brought to the same derived
//! state first by [`recompute_derived`] and the action-boundary clears.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Debug};

use crate::types::game_state::GameState;
use crate::types::object_map::ObjectMap;
use crate::types::player::Player;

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
