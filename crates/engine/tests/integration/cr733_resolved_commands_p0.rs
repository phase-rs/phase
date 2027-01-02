use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

// Fixtures are gzipped to keep the repo small; regenerating via
// scripts/cr733_mutation_census.py requires re-gzipping (`gzip -9 -n`).
fn gunzip(gz: &[u8]) -> String {
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    json
}

fn authority_matrix() -> Value {
    let mut matrix: Value = serde_json::from_str(&gunzip(include_bytes!(
        "../fixtures/cr733/authority_matrix.json.gz"
    )))
    .expect("CR733 authority matrix fixture must be valid JSON");
    // CR 734.1: the committed damage command owns both journals. The
    // decode-only carrier is consumed before a restored game can be played.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "player_damage_history",
            "classification": "proposed_authority",
            "reason": "The DamageDealt ledger applier calls GameState::record_player_damage_history for the physical insertion.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/ledger.rs",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "ResolvedLedgerEdit::DamageDealt records the recipient, kind, damage-time characteristics and source provenance."
            }],
            "composition_policy": "Idempotent insertion per distinct game-long entry, independent of amount. No turn reset.",
            "census_site_count": 7,
            "reachable_site_count": 4,
            "reroute_site_ids": [
                "crates/engine/src/types/game_state.rs:4549:record_player_damage_history:borrow"
            ],
            "excluded_clone_site_ids": [
                "crates/engine/src/analysis/repetition_delta.rs:785:compare:destructure",
                "crates/engine/src/analysis/resource.rs:9892:project_out_resources:assign",
                "crates/engine/src/game/visibility.rs:6342:redact_hidden_identity_side_tables:borrow",
                "crates/engine/src/types/game_state.rs:52420:collect_reference:borrow"
            ],
            "excluded_non_gamestate_site_ids": [
                "crates/engine/src/types/game_state.rs:52654:_loop_incarnation_carriers_are_classified:destructure",
                "crates/engine/src/types/game_state.rs:54399:_gamestate_partition_is_total:destructure"
            ]
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "missing_player_damage_history",
            "classification": "out_of_reachable_closure",
            "reason": "Persistence ingress records field absence and consumes it after rehydration. No rules-resolution writer."
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "legacy_unrecorded_attack_requirements",
            "classification": "out_of_reachable_closure",
            "reason": "Persistence ingress records field absence and consumes it after rehydration. No rules-resolution writer."
        }));
    // The decode-only previous-turn damage-history carrier records field absence
    // at persistence ingress and is consumed after rehydration; no rules-resolution
    // writer.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "legacy_unrecorded_damage_last_turn",
            "classification": "out_of_reachable_closure",
            "reason": "Persistence ingress records field absence and consumes it after rehydration. No rules-resolution writer."
        }));
    // The compressed P0 snapshot predates the dealt-life receipt. Classify the
    // setup-only field in the expected matrix, not as a census exclusion.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "fixed_team_seed_remainder",
            "classification": "out_of_reachable_closure",
            "reason": "Bound by GameState::new and cleared only by historical replay reconstruction; no ability-cost, mana-ability or replacement-resolution writer."
        }));
    // The compressed P0 snapshot also predates the AutoPass interruption latch.
    // A record written under the previous reading journals the actors it latched
    // (`interrupted_actors`; new pushes journal none) and replay only extends the
    // set; the other writers are a player's own action, a mode change and
    // elimination, none of which is a rules-resolution effect.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "priority_passing_interrupted",
            "classification": "proposed_authority",
            "final_authority": "crate::game::stack::apply_resolved_stack_push",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "exact actor insertion by a recorded stack push; removal only by that actor's own action, a changed preference or elimination."
            }],
            "composition_policy": "replay extends the set with the journaled actors and never recomputes it from later preferences."
        }));
    // The compressed P0 snapshot also predates the runtime-only priority-window counter. Its
    // writers are the action boundary (`advance_priority_window`), the concession departure, the
    // takeback, the between-games carry and the payment-recovery shadow hydration: presentation
    // identity, not a rules-resolution effect.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "priority_windows_opened",
            "classification": "out_of_reachable_closure",
            "reason": "Serde-skipped presentation counter written only by the action boundary (advance_priority_window), the concession departure, takeback, the between-games carry and the payment-recovery shadow hydration; no ability-cost, mana-ability or replacement-resolution writer."
        }));
    // The compressed P0 snapshot also predates the runtime-only touch receipt. The successful end
    // of every action boundary overwrites it (finish_action_boundary_with_lifecycle): a receipt
    // for a clean Un-card touch, otherwise none. The viewer projection and the loop normalizer
    // clear it on their clones. A rejected action and a takeback restore it with the whole board;
    // it is published only to the player who touched, and only while the state revision is still
    // the one that touch produced. Saves skip it.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "touch_receipt",
            "classification": "out_of_reachable_closure",
            "reason": "Serde-skipped presentation receipt, overwritten at the successful end of every action boundary (finish_action_boundary_with_lifecycle) and cleared on clones by the viewer projection and the loop normalizer; a rejection or takeback restores it only with the whole board, and a load starts with none. No ability-cost, mana-ability or replacement-resolution writer, and no rule reads it."
        }));
    // The compressed P0 snapshot also predates the record of departures and finished games.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "game_record",
            "classification": "derived",
            "derivability": "DisplayOnly record of who left the game and how each game of the match ended, for the end screen. No rule reads it. Elimination and the end of the game write it, the next game of a match keeps the finished games, and the viewer projection clears it on its clone.",
            "rebuild_entry": "crate::game::game_record::record_departure"
        }));
    // The compressed P0 snapshot also predates the count of the damage each card dealt.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "damage_tally",
            "classification": "derived",
            "derivability": "DisplayOnly count of the damage each card dealt to opponents, for the end screen. No rule reads it. The DamageDealt ledger applier adds each hit, a loop the engine rules won marks it incomplete, and the viewer projection clears it on its clone.",
            "rebuild_entry": "crate::game::game_record::count_damage"
        }));
    // The compressed P0 snapshot also predates the notes of what brought each player closer to a
    // loss.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "loss_notes",
            "classification": "derived",
            "derivability": "DisplayOnly notes of what brought each player closer to a loss since the last check, for the end screen. No rule reads them. Written where a life loss settles and where commander damage is credited. A gain first notes an already unsafe life total if nothing has noted it this window, so a later hit does not get credit. A check empties the notes if the game continues; the terminal check retains them. The viewer projection clears them on its clone.",
            "rebuild_entry": "crate::game::game_record::note_life_loss"
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "settled_discards_this_way",
            "classification": "proposed_authority",
            "reason": "Later clauses read the settled discard receipt across continuations. Settlement, chain reset, and replacement dispatch and retirement all write authoritative resolution state.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/ledger.rs",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "exact settled discard receipt for the current instruction, scoped to the owning resolution chain."
            }],
            "composition_policy": "Apply settlement and reset in resolution order, preserving the distinction between an empty receipt and an unset one. A paused post-replacement drain owns the receipt to restore when the child retires.",
            "census_site_count": 11,
            "reachable_site_count": 9,
            "reroute_site_ids": [
                "crates/engine/src/game/effects/mod.rs:25633:settle_discard_result:assign",
                "crates/engine/src/game/effects/mod.rs:29459:reset_top_level_resolution_state:assign",
                "crates/engine/src/game/effects/scoped_discard.rs:203:deliver_scoped_discards:assign",
                "crates/engine/src/game/engine_replacement.rs:8555:resolve_post_replacement_chain:mut_method:take",
                "crates/engine/src/game/engine_replacement.rs:8557:resolve_post_replacement_chain:assign",
                "crates/engine/src/game/engine_replacement.rs:8724:dispatch_pending_post_replacement_effect:mut_method:take",
                "crates/engine/src/game/engine_replacement.rs:8810:dispatch_pending_post_replacement_effect:assign",
                "crates/engine/src/types/game_state.rs:43046:finish_active_paused_post_replacement_dispatch:assign"
            ],
            "excluded_clone_site_ids": [
                "crates/engine/src/game/visibility.rs:1770:filter_state_for_scope:assign"
            ],
            "excluded_non_gamestate_site_ids": [
                "crates/engine/src/types/game_state.rs:49942:_loop_incarnation_carriers_are_classified:destructure",
                "crates/engine/src/types/game_state.rs:51621:_gamestate_partition_is_total:destructure"
            ]
        }));
    // The compressed P0 snapshot also predates the die-result ledger. The roll
    // writes it and the stack-entry boundaries clear it; later clauses of the
    // same resolution read it ("for each even result", "if you rolled 6 exactly
    // seven times").
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "die_results_this_resolution",
            "classification": "proposed_authority",
            "reason": "Later clauses of the same stack resolution read the surviving die results. The roll writes them, and the start and end of a stack-entry resolution clear them.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/ledger.rs",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "surviving post-modifier die results of the latest roll, scoped to the resolving stack entry."
            }],
            "composition_policy": "Each roll replaces the results; a prevented or zero-dice roll and the stack-entry boundaries clear them. Nested depth-0 chains inside the resolution leave them intact.",
            "census_site_count": 8,
            "reachable_site_count": 6,
            "reroute_site_ids": [
                "crates/engine/src/game/effects/roll_die.rs:350:resolve_step:mut_method:clear",
                "crates/engine/src/game/effects/roll_die.rs:501:execute_roll:mut_method:clear",
                "crates/engine/src/game/effects/roll_die.rs:1087:resume_after_ignore:assign",
                "crates/engine/src/game/stack.rs:118:finish_resolving_stack_entry:mut_method:clear",
                "crates/engine/src/game/stack.rs:2908:resolve_top:mut_method:clear"
            ],
            "excluded_clone_site_ids": [
                "crates/engine/src/analysis/repetition_delta.rs:883:compare:destructure"
            ],
            "excluded_non_gamestate_site_ids": [
                "crates/engine/src/types/game_state.rs:54595:_loop_incarnation_carriers_are_classified:destructure",
                "crates/engine/src/types/game_state.rs:56045:_gamestate_partition_is_total:destructure"
            ]
        }));
    // The compressed P0 snapshot also predates the coin-result ledger. The run
    // that flips the coins writes it and the stack-entry boundaries clear it;
    // later clauses of the same resolution read it ("for each flip you lose",
    // "if you won five flips this way").
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "coin_flips_this_resolution",
            "classification": "proposed_authority",
            "reason": "Later clauses of the same stack resolution read the kept coin results. The run writes them where it publishes CoinFlipped, and the start and end of a stack-entry resolution clear them.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/ledger.rs",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "kept coin results of the latest coin-flip instruction, scoped to the resolving stack entry."
            }],
            "composition_policy": "Each coin-flip instruction clears the results and appends its kept coins; the stack-entry boundaries clear them. Nested depth-0 chains inside the resolution leave them intact.",
            "census_site_count": 0,
            "reachable_site_count": 0,
            "reroute_site_ids": [],
            "excluded_clone_site_ids": [],
            "excluded_non_gamestate_site_ids": []
        }));
    // The compressed P0 snapshot also predates the player-vote ledger. The tally writes it
    // and the stack-entry boundaries clear it; later clauses of the same resolution read it
    // ("for each vote they received").
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "votes_received_this_resolution",
            "classification": "proposed_authority",
            "reason": "Later clauses of the same stack resolution read who received the votes. The tally writes them, and the next vote and the start and end of a stack-entry resolution clear them.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/ledger.rs",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "recipients of the latest player vote, one per ballot, scoped to the resolving stack entry."
            }],
            "composition_policy": "Each player vote replaces the recipients; the stack-entry boundaries clear them. Nested depth-0 chains inside the resolution leave them intact.",
            "census_site_count": 0,
            "reachable_site_count": 0,
            "reroute_site_ids": [],
            "excluded_clone_site_ids": [],
            "excluded_non_gamestate_site_ids": []
        }));
    // The compressed P0 snapshot also predates the draw-count rules of older recordings.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "shared_draw_count_rules",
            "classification": "derived",
            "derivability": "Rebuilt from the recording's format version when a replay sets up its game; the default everywhere else. Skipped in serialization. It selects when a draw by several players fixes its counts, and no command writes it.",
            "rebuild_entry": "crate::game::replay::reconstruct_initial_state_for_version",
            "composition_policy": "recompute_after_semantic_commands",
            "census_site_count": 0,
            "reachable_site_count": 0
        }));
    // The compressed P0 snapshot also predates the reaction-aware Pass turn
    // record. Its writers are the direct auto-pass install (a player's own
    // action) and the scrubs that end the request with it (cancel, finish, turn
    // start, elimination, a deliberate action, a probe clear); the step and stop
    // edits clear a consumed-stop marker. A player's pass, a new step and a
    // land play maintain the kept window and the passed triggers. None is a
    // rules-resolution effect.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "pass_turn_shortcuts",
            "classification": "out_of_reachable_closure",
            "reason": "Written by a player's own SetAutoPass install or CancelAutoPass (which keeps the record for a held window, surviving deliberate actions) and otherwise cleared with the request it rides on (cancel, finish, turn start, elimination, a deliberate action, probe clear) or by a step or stop-list change, and the action boundary marks the held entry when the seat starts a mana ability, which the seat's pass clears; a pass records the opposing trigger it passed, which a deliberate action from a priority window, a pass over a spell or ability, a land play or a new step forgets, and a cancel at a held window keeps the record for that window; no writer inside ability-cost, mana-ability or replacement resolution."
        }));
    // The compressed P0 snapshot also predates the AutoPass return memory. It is
    // a seat's own preference state: written by that seat's mode selection,
    // consumed when the mode ends at a turn start or between games, replaced by
    // a rewind's preference carry and cleared by a probe.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "priority_passing_returns",
            "classification": "out_of_reachable_closure",
            "reason": "Written only by a player's own SetPriorityPassingMode, the turn-start and between-games end of a standing AutoPass, a rewind's preference carry and the probe clear; no ability-cost, mana-ability or replacement-resolution writer."
        }));
    // CR 603.3b: live-only bookkeeping of which triggers went onto the stack together.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "trigger_placements",
            "classification": "proposed_authority",
            "reason": "The placement authority that inserts stack_trigger_event_batches stamps each trigger it puts on the stack with the current batch, and the batch advances when a player receives priority; loop recognition reads the stamps across resolutions.",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/triggers.rs",
            "final_authority": "crate::game::triggers::apply_resolved_trigger_occurrence (P2, new)",
            "command_family": "Trigger/LKI collection",
            "command_scopes": [
                {
                    "family": "Trigger/LKI collection",
                    "scope": "exact stack-entry insertion of the current batch when push_pending_trigger_to_stack_with_firing_and_duration_events puts a trigger on the stack, removing entries no longer on the stack."
                },
                {
                    "family": "Turn/combat/game outcome",
                    "scope": "batch advance when a player receives priority: a priority pass (handle_priority_pass_with_limit) or an action taken at priority (apply_action_boundary_core)."
                }
            ],
            "composition_policy": "Monotone batch counter; a stamp records the counter when its entry is placed and is never recomputed, and pruning removes only entries that left the stack."
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "arranged_libraries_this_resolution",
            "classification": "derived",
            "rebuild_entry": "crate::game::engine_resolution_choices::handle_resolution_choice",
            "derivability": "The chosen Dig order supplies DisplayOnly evidence for prompt wording. Shuffling that library or ending the resolution clears the evidence. Only the library order itself affects rules state."
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "viewer_serialization",
            "classification": "out_of_closure_clone",
            "clone_site_ids": ["crates/engine/src/game/visibility.rs:1892:filter_state_for_scope:assign"],
            "provenance_ref": "crates/engine/src/game/visibility.rs::filter_state_for_scope",
            "reason": "Only the filtered clone receives the serialization policy, including for unseated viewers. The comparison destructure ignores it. Neither site writes authoritative game state."
        }));
    // The compressed P0 snapshot also predates the previous-turn damage ledger
    // (`damage_dealt_last_turn`), which rotates from `damage_dealt_this_turn`
    // at `turns::begin_next_turn` after turn-skip exits and shares its P2
    // ledger command family.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "damage_dealt_last_turn",
            "classification": "proposed_authority",
            "final_authority": "crate::game::ledger::apply_resolved_ledger_edit (P2, new)",
            "command_family": "Ledgers and once-per-* facts",
            "command_scopes": [{
                "family": "Ledgers and once-per-* facts",
                "scope": "previous-turn damage ledger rotated from damage_dealt_this_turn at committed turn boundaries."
            }],
            "composition_policy": "semantic keyed edit; rotate from damage_dealt_this_turn only at a committed turn boundary after turn-skip exits."
        }));
    // The compressed P0 snapshot predates the lexical pre-entry facts of a
    // detached staged batch (`detached_staged_entry`): copied from the owner's
    // `population_devour_snapshot` and `pre_choice_player_life`, installed and
    // restored within one synchronous scheduler consultation, recheck or
    // delivery run, never serialized and never persisted.
    // The staged team-attack shares are written only by a teammate's own
    // declaration submit (stage_team_attack_declaration), the declare-attackers
    // step entry, the empty-declaration advance, the attack-tax decline, and
    // the departure scrub: turn-structure and player-action writers, none of
    // them inside ability-cost, mana-ability or replacement resolution.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "detached_staged_entry",
            "classification": "derived",
            "rebuild_entry": "crate::game::zone_pipeline::with_detached_staged_entry",
            "derivability": "A synchronous lexical view of a detached staged battlefield batch's population_devour_snapshot and pre_choice_player_life (CR 614.12 + CR 616.1): installed and restored within one scheduler consultation, recheck or delivery run and never serialized, so no command carries it."
        }));
    // The search record is written by the same search install and decision
    // end as `active_library_searches`, and classified as that row is.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "library_search_memory",
            "classification": "proposed_authority",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/effects/mod.rs",
            "final_authority": "crate::game::effects::apply_resolution_prompt_transition (P2, new)",
            "command_family": "Continuation/prompt state",
            "command_scopes": [{
                "family": "Continuation/prompt state",
                "scope": "typed prompt/frame transition captures the exact active frame, answer, and return boundary."
            }],
            "composition_policy": "top-frame semantic transition only; use ResolutionStack top-only APIs and never reconstruct a prompt from an effect AST."
        }));
    // A parked take is written beside its search dialogue and retired with it, and is
    // classified as that prompt's continuation state.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "parked_take",
            "classification": "proposed_authority",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/engine.rs",
            "final_authority": "crate::game::effects::apply_resolution_prompt_transition (P2, new)",
            "command_family": "Continuation/prompt state",
            "command_scopes": [{
                "family": "Continuation/prompt state",
                "scope": "typed prompt/frame transition captures the exact active frame, answer, and return boundary."
            }],
            "composition_policy": "top-frame semantic transition only; use ResolutionStack top-only APIs and never reconstruct a prompt from an effect AST."
        }));
    // The compressed P0 snapshot predates the layer pass's record of which static
    // effects started (`started_static_effects`, CR 613.6), a serde-skipped cache.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "started_static_effects",
            "classification": "derived",
            "rebuild_entry": "crate::game::layers::evaluate_layers",
            "derivability": "Every full layer pass replaces the set from the static effects that started in that pass; incremental passes never write it, and it is never serialized, so no command carries it."
        }));
    // The compressed P0 snapshot predates the memo of announced X ranges
    // (`exile_window_memo`), a serde-skipped cache.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "exile_window_memo",
            "classification": "derived",
            "rebuild_entry": "crate::game::casting_costs::graveyard_exile_x_range_once",
            "derivability": "Each X range is kept with the board it was searched on and reused only on a board that serializes alike; a missing one is searched again. Never serialized, and the viewer projection clears it on its clone, so no command carries it."
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "staged_attack_declarations",
            "classification": "out_of_reachable_closure",
            "reason": "Written only by a teammate's own attack-declaration submit, the declare-attackers step entry, the empty-declaration advance, the attack-tax decline and the departure scrub; no ability-cost, mana-ability or replacement-resolution writer."
        }));
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "cached_attack_target_support",
            "classification": "derived",
            "rebuild_entry": "crate::game::combat::build_declare_attackers_waiting_for_cached",
            "derivability": "Pure derived cache of the unstaged attacker-target support for the live DeclareAttackers prompt. Never serialized, cleared by any non-DeclareAttackers/SetAutoPass action, departure, refresh, tax decline, empty attackers, or combat commit, and recomputed on demand."
        }));
    // The compressed P0 snapshot predates the canonical multi-face pairs for
    // outside-the-game pools. `rehydrate_game_from_card_db` rebuilds this
    // serde-skipped cache from the card database; payment shadows copy it from
    // the live state, the repetition comparison includes it, and the manual
    // `GameState` equality ignores it.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "outside_game_back_faces",
            "classification": "derived",
            "rebuild_entry": "crate::game::printed_cards::rehydrate_game_from_card_db",
            "derivability": "Rehydrates the skipped canonical database-order face pairs for multi-face cards in outside-the-game pools (CR 709.3 + CR 702.102d + CR 712.6a + CR 400.11b) from the card database."
        }));
    // The compressed P0 snapshot predates the scheduled combat the turn is in
    // (`current_added_combat`), written beside `current_combat_attacker_restriction`.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .push(serde_json::json!({
            "field": "current_added_combat",
            "classification": "proposed_authority",
            "authority_status": "proposed_p2_seam",
            "owning_module": "crates/engine/src/game/turns.rs",
            "final_authority": "crate::game::turns::apply_resolved_turn_transition (P2, new)",
            "command_family": "Turn/combat/game outcome",
            "command_scopes": [{
                "family": "Turn/combat/game outcome",
                "scope": "named turn/combat transition edits only the stated cursor, phase, participant, or scoped reset."
            }],
            "composition_policy": "semantic transition; never replace GameState or a whole player/object container.",
            "census_site_count": 9,
            "reachable_site_count": 7,
            "reroute_site_ids": [
                "crates/engine/src/game/turns.rs:708:begin_scheduled_step:assign",
                "crates/engine/src/game/turns.rs:766:end_turn_to_cleanup:assign",
                "crates/engine/src/game/turns.rs:811:complete_end_combat_teardown:mut_method:take",
                "crates/engine/src/game/turns.rs:2629:begin_next_turn:assign"
            ],
            "excluded_clone_site_ids": [
                "crates/engine/src/analysis/repetition_delta.rs:725:compare:destructure",
                "crates/engine/src/analysis/resource.rs:7381:collapse_inserted_unit_run:assign",
                "crates/engine/src/types/game_state.rs:56454:normalize_for_loop_with_rank:assign"
            ],
            "excluded_non_gamestate_site_ids": [
                "crates/engine/src/types/game_state.rs:59249:_loop_incarnation_carriers_are_classified:destructure",
                "crates/engine/src/types/game_state.rs:60769:_gamestate_partition_is_total:destructure"
            ]
        }));
    // The snapshot's `transient_continuous_effects` row predates the loop
    // comparison's rewrite of `UntilEndOfAddedCombat` entries on its own clone.
    matrix["fields"]
        .as_array_mut()
        .expect("CR733 authority matrix must contain a fields array")
        .iter_mut()
        .find(|row| row["field"] == "transient_continuous_effects")
        .expect("CR733 authority matrix must list transient_continuous_effects")
        ["excluded_non_gamestate_site_ids"]
        .as_array_mut()
        .expect("the row's exclusions must be an array")
        .push(serde_json::json!(
            "crates/engine/src/types/game_state.rs:56455:normalize_for_loop_with_rank:clone:mut_method:iter_mut"
        ));
    // The resolution_stack row owns the rules operands of frame transitions.
    // The nested pending_look, predecessor_look and completed_look are derived
    // DisplayOnly values. record_frame_transition omits them from the journal
    // (see private_look_is_live_only_in_the_frame_that_owns_it).
    matrix
}

fn write_site_classifications_json() -> String {
    gunzip(include_bytes!(
        "../fixtures/cr733/blocked_write_sites.json.gz"
    ))
}

fn rng_allocator_map_json() -> String {
    gunzip(include_bytes!(
        "../fixtures/cr733/rng_allocator_map.json.gz"
    ))
}

fn side_effect_map_json() -> String {
    gunzip(include_bytes!("../fixtures/cr733/side_effect_map.json.gz"))
}

fn write_site_identity(site: &Value) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        site["field"]
            .as_str()
            .expect("CR733 write site must name its field"),
        site["file"]
            .as_str()
            .expect("CR733 write site must name its file"),
        site["fn"]
            .as_str()
            .expect("CR733 write site must name its enclosing function"),
        site["line"]
            .as_u64()
            .expect("CR733 write site must name its line"),
        site["pattern"]
            .as_str()
            .expect("CR733 write site must name its pattern"),
        site["receiver"]
            .as_str()
            .expect("CR733 write site must name its receiver"),
        site["reachable"]
            .as_bool()
            .expect("CR733 write site must name its reachability"),
    )
}

fn non_write_site_identity(site: &Value) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        site["family"]
            .as_str()
            .expect("CR733 side-effect site must name its family"),
        site["file"]
            .as_str()
            .expect("CR733 side-effect site must name its file"),
        site["fn"]
            .as_str()
            .expect("CR733 side-effect site must name its enclosing function"),
        site["line"]
            .as_u64()
            .expect("CR733 side-effect site must name its line"),
        site["pattern"]
            .as_str()
            .expect("CR733 side-effect site must name its pattern"),
        site["variant"].as_str().unwrap_or(""),
        site["reachable"]
            .as_bool()
            .expect("CR733 side-effect site must name its reachability"),
    )
}

/// The function names a `final_authority` path names: its last segment, or each member of a
/// trailing `{a, b}` group; a parenthesised status suffix is dropped.
fn authority_fns(path: &str) -> BTreeSet<String> {
    let path = path.split(" (").next().unwrap_or(path);
    match path.split_once('{') {
        Some((_, group)) => group
            .trim_end_matches('}')
            .split(',')
            .map(|function| function.trim().to_owned())
            .collect(),
        None => path
            .rsplit("::")
            .next()
            .map(str::to_owned)
            .into_iter()
            .collect(),
    }
}

#[test]
fn cr733_authority_matrix_covers_the_fresh_write_census() {
    let matrix = authority_matrix();
    let matrix_fields = matrix["fields"]
        .as_array()
        .expect("CR733 authority matrix must contain a fields array");

    let site_classifications: Value = serde_json::from_str(&write_site_classifications_json())
        .expect("CR733 write-site classification fixture must be valid JSON");
    let classified_sites = site_classifications["sites"]
        .as_array()
        .expect("CR733 write-site classification fixture must contain a sites array");
    let clone_provenance = site_classifications["clone_provenance"]
        .as_array()
        .expect("CR733 write-site classification fixture must contain clone provenance");
    let clone_site_ids: BTreeSet<_> = clone_provenance
        .iter()
        .flat_map(|entry| {
            entry["site_ids"]
                .as_array()
                .expect("each clone-provenance entry must contain site IDs")
        })
        .map(|site_id| {
            site_id
                .as_str()
                .expect("each clone-provenance site ID must be a string")
                .to_owned()
        })
        .collect();
    let rng_allocator_map: Value = serde_json::from_str(&rng_allocator_map_json())
        .expect("CR733 RNG/allocator map fixture must be valid JSON");
    let rng_allocator_sites = rng_allocator_map["sites"]
        .as_array()
        .expect("CR733 RNG/allocator map must contain a sites array");
    let side_effect_map: Value = serde_json::from_str(&side_effect_map_json())
        .expect("CR733 side-effect map fixture must be valid JSON");
    let side_effect_sites = side_effect_map["sites"]
        .as_array()
        .expect("CR733 side-effect map must contain a sites array");

    let mut matrix_field_counts = BTreeMap::new();
    for entry in matrix_fields {
        let field = entry["field"]
            .as_str()
            .expect("each CR733 authority-matrix entry must name a field");
        *matrix_field_counts
            .entry(field.to_owned())
            .or_insert(0_usize) += 1;

        match entry["classification"]
            .as_str()
            .expect("each CR733 authority-matrix entry must have a classification")
        {
            "proposed_authority" => {
                assert!(
                    entry["final_authority"].as_str().is_some(),
                    "proposed authority {field:?} must name its final P2 seam"
                );
                assert!(
                    entry["command_family"].as_str().is_some(),
                    "proposed authority {field:?} must name its command family"
                );
                assert!(
                    entry["command_scopes"]
                        .as_array()
                        .is_some_and(|scopes| !scopes.is_empty()),
                    "proposed authority {field:?} must name at least one semantic scope"
                );
                assert!(
                    entry["composition_policy"].as_str().is_some(),
                    "proposed authority {field:?} must state its composition policy"
                );
            }
            "out_of_closure_clone" => {
                assert!(
                    entry["clone_site_ids"]
                        .as_array()
                        .is_some_and(|sites| !sites.is_empty()),
                    "out-of-closure field {field:?} must name its discarded clone sites"
                );
                assert!(
                    entry["provenance_ref"].as_str().is_some(),
                    "out-of-closure field {field:?} must point to clone provenance evidence"
                );
            }
            "derived" => {
                assert!(
                    entry["rebuild_entry"].as_str().is_some(),
                    "derived field {field:?} must name its rebuild entry"
                );
            }
            "blocked" => {
                assert!(
                    entry["blocker_reason"].as_str().is_some(),
                    "blocked field {field:?} must state its narrowed hard-stop reason"
                );
            }
            "out_of_reachable_closure" => {
                assert!(
                    entry["reason"].as_str().is_some(),
                    "out-of-reachable field {field:?} must state why it is outside the P0 closure"
                );
            }
            // The provenance journal (P1) is the recording sink itself: its
            // writes are the recording mechanism and must never receive a
            // command family (self-referential).
            "provenance_sink" => {
                assert!(
                    entry["reason"].as_str().is_some(),
                    "provenance-sink field {field:?} must state why it is never journaled"
                );
            }
            unexpected => panic!(
                "CR733 authority matrix field {field:?} has unsupported classification {unexpected:?}"
            ),
        }
    }

    for site in classified_sites {
        let field = site["field"]
            .as_str()
            .expect("each CR733 write-site record must name its field");
        match site["classification"]
            .as_str()
            .expect("each CR733 write-site record must have a classification")
        {
            "proposed_authority" => {
                assert!(
                    matrix_field_counts.contains_key(field),
                    "proposed write site for {field:?} must have a matrix field"
                );
            }
            "out_of_closure_clone" => {
                assert_eq!(
                    site["reroute_required"].as_bool(),
                    Some(false),
                    "discarded clone site for {field:?} must not be rerouted by P2"
                );
                let site_id = format!(
                    "{}:{}:{}:{}",
                    site["file"]
                        .as_str()
                        .expect("discarded clone site must name its file"),
                    site["line"]
                        .as_u64()
                        .expect("discarded clone site must name its line"),
                    site["fn"]
                        .as_str()
                        .expect("discarded clone site must name its enclosing function"),
                    site["pattern"]
                        .as_str()
                        .expect("discarded clone site must name its write pattern"),
                );
                assert!(
                    clone_site_ids.contains(&site_id),
                    "discarded clone site {site_id:?} must have source-read provenance"
                );
            }
            "derived" | "blocked" | "out_of_reachable_closure" | "provenance_sink" => {
                assert_eq!(
                    site["reroute_required"].as_bool(),
                    Some(false),
                    "non-rerouted write site for {field:?} must not be sent through P2"
                );
            }
            unexpected => panic!(
                "CR733 write-site record for {field:?} has unsupported classification {unexpected:?}"
            ),
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|path| path.parent())
        .expect("engine crate must be nested below the repository root");
    let output_path =
        std::env::temp_dir().join(format!("cr733-mutation-census-{}.json", std::process::id()));
    let _ = fs::remove_file(&output_path);

    let output = Command::new("python3")
        .arg(repo_root.join("scripts/cr733_mutation_census.py"))
        .arg("--json")
        .arg(&output_path)
        .current_dir(repo_root)
        .output()
        .expect("python3 must start the CR733 census generator");
    assert!(
        output.status.success(),
        "CR733 census generation failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    let census_text = fs::read_to_string(&output_path)
        .expect("successful CR733 census generation must produce its JSON output");
    fs::remove_file(&output_path).expect("remove temporary CR733 census output");
    let census: Value =
        serde_json::from_str(&census_text).expect("fresh CR733 census must be valid JSON");

    let mut census_fields = BTreeSet::new();
    let mut reachable_fields = BTreeSet::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
    {
        if site["family"].as_str() != Some("write") {
            continue;
        }
        let Some(field) = site["field"].as_str() else {
            continue;
        };
        census_fields.insert(field.to_owned());
        if site["reachable"].as_bool() == Some(true) {
            reachable_fields.insert(field.to_owned());
        }
    }

    let matrix_fields: BTreeSet<_> = matrix_field_counts.keys().cloned().collect();
    let missing: Vec<_> = census_fields.difference(&matrix_fields).cloned().collect();
    let nonexistent: Vec<_> = matrix_fields.difference(&census_fields).cloned().collect();
    assert!(
        missing.is_empty(),
        "fresh CR733 write-family fields missing from the authority matrix: {missing:?}"
    );
    assert!(
        nonexistent.is_empty(),
        "CR733 authority matrix references fields absent from the fresh census: {nonexistent:?}"
    );

    for field in &census_fields {
        assert_eq!(
            matrix_field_counts.get(field),
            Some(&1),
            "CR733 authority matrix must map write-family field {field:?} exactly once"
        );
    }
    for field in &reachable_fields {
        assert!(
            matrix_field_counts.contains_key(field),
            "new reachable CR733 write-family field {field:?} is unmapped"
        );
    }

    // A `landed` row's field is written, at every reachable site, only inside its final
    // authority or at one of its excluded clone sites, and the authority itself writes it.
    let mut landed_rows = 0;
    for entry in matrix["fields"]
        .as_array()
        .expect("CR733 authority matrix must contain a fields array")
        .iter()
        .filter(|entry| entry["authority_status"].as_str() == Some("landed"))
    {
        landed_rows += 1;
        let field = entry["field"].as_str().expect("landed row names its field");
        let authority = authority_fns(
            entry["final_authority"]
                .as_str()
                .expect("landed row names its final authority"),
        );
        let excluded: BTreeSet<(String, String)> = entry["excluded_clone_site_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| {
                let mut parts = id.as_str().expect("site ids are strings").splitn(4, ':');
                let file = parts.next().unwrap_or_default().to_owned();
                let function = parts.nth(1).unwrap_or_default().to_owned();
                (file, function)
            })
            .collect();
        // A row whose exclusions name receivers (`file:line:fn:receiver:pattern`) is checked at
        // every census site, keyed by `(file, fn, receiver)`; the rest at reachable `(file, fn)`.
        let receiver_excluded: BTreeSet<(String, String, String)> = entry
            ["excluded_non_gamestate_site_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| {
                let mut parts = id.as_str().expect("site ids are strings").splitn(5, ':');
                let file = parts.next().unwrap_or_default().to_owned();
                let function = parts.nth(1).unwrap_or_default().to_owned();
                let receiver = parts.next().unwrap_or_default().to_owned();
                (file, function, receiver)
            })
            .collect();
        let every_site = !receiver_excluded.is_empty();
        let sites: Vec<(String, String, String, bool)> = census["sites"]
            .as_array()
            .expect("fresh CR733 census must contain a sites array")
            .iter()
            .filter(|site| {
                site["family"].as_str() == Some("write")
                    && site["field"].as_str() == Some(field)
                    && (every_site || site["reachable"].as_bool() == Some(true))
            })
            .map(|site| {
                (
                    site["file"].as_str().unwrap_or_default().to_owned(),
                    site["fn"].as_str().unwrap_or_default().to_owned(),
                    site["receiver"].as_str().unwrap_or_default().to_owned(),
                    site["reachable"].as_bool() == Some(true),
                )
            })
            .collect();
        let stray: Vec<_> = sites
            .iter()
            .filter(|(file, function, receiver, _)| {
                !authority.contains(function)
                    && if every_site {
                        !receiver_excluded.contains(&(
                            file.clone(),
                            function.clone(),
                            receiver.clone(),
                        ))
                    } else {
                        !excluded.contains(&(file.clone(), function.clone()))
                    }
            })
            .map(|(file, function, receiver, _)| (file, function, receiver))
            .collect();
        assert!(
            stray.is_empty(),
            "landed field {field:?} is written outside its authority {authority:?}: {stray:?}"
        );
        assert!(
            sites
                .iter()
                .any(|(_, function, _, reachable)| *reachable && authority.contains(function)),
            "landed field {field:?} has no reachable write inside its authority {authority:?}"
        );
    }
    assert!(landed_rows > 0, "at least one CR733 matrix row is landed");

    // Everything below pins exact census counts and site identities (including
    // line numbers) for every scanned engine file. Running those pins
    // unconditionally would fail this test on any unrelated engine edit until
    // the fixtures are regenerated, red-locking shared CI. They are therefore
    // opt-in: the CR733 pipeline (and any future dedicated CI gate) sets
    // CR733_CENSUS_STRICT. The field-set ratchet above stays always-on — a new
    // reachable write-family field without a matrix row still fails everywhere.
    if std::env::var_os("CR733_CENSUS_STRICT").is_none() {
        return;
    }

    let summary = &census["summary"];
    assert_eq!(
        matrix["census"]["site_count"].as_u64(),
        Some(
            census["sites"]
                .as_array()
                .expect("fresh CR733 census must contain a sites array")
                .len() as u64
        ),
        "authority-matrix census site-count pin must match a fresh census"
    );
    for family in ["write", "rng", "allocator", "event_emission", "information"] {
        assert_eq!(
            matrix["census"]["family_counts"][family].as_u64(),
            summary["per_family_counts"][family].as_u64(),
            "authority-matrix census pin for {family:?} must match a fresh census"
        );
    }

    let mut expected_write_site_counts = BTreeMap::new();
    let mut classified_write_site_counts = BTreeMap::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
        .iter()
        .filter(|site| site["family"].as_str() == Some("write"))
    {
        *expected_write_site_counts
            .entry(write_site_identity(site))
            .or_insert(0_usize) += 1;
    }
    for site in classified_sites {
        *classified_write_site_counts
            .entry(write_site_identity(site))
            .or_insert(0_usize) += 1;
    }
    assert_eq!(
        classified_write_site_counts, expected_write_site_counts,
        "CR733 write-site classifications must mirror every fresh write-family census site exactly"
    );

    let mut expected_rng_allocator_counts = BTreeMap::new();
    let mut mapped_rng_allocator_counts = BTreeMap::new();
    let mut expected_side_effect_counts = BTreeMap::new();
    let mut mapped_side_effect_counts = BTreeMap::new();
    for site in census["sites"]
        .as_array()
        .expect("fresh CR733 census must contain a sites array")
    {
        match site["family"].as_str() {
            Some("rng" | "allocator") => {
                *expected_rng_allocator_counts
                    .entry(non_write_site_identity(site))
                    .or_insert(0_usize) += 1;
            }
            Some("event_emission" | "information") => {
                *expected_side_effect_counts
                    .entry(non_write_site_identity(site))
                    .or_insert(0_usize) += 1;
            }
            Some("write") => {}
            other => panic!("unexpected CR733 census family {other:?}"),
        }
    }
    for entry in rng_allocator_sites {
        *mapped_rng_allocator_counts
            .entry(non_write_site_identity(&entry["site"]))
            .or_insert(0_usize) += 1;
    }
    for entry in side_effect_sites {
        *mapped_side_effect_counts
            .entry(non_write_site_identity(&entry["site"]))
            .or_insert(0_usize) += 1;
    }
    assert_eq!(
        mapped_rng_allocator_counts, expected_rng_allocator_counts,
        "CR733 RNG/allocator receipts must mirror every fresh census site exactly"
    );
    assert_eq!(
        mapped_side_effect_counts, expected_side_effect_counts,
        "CR733 event/information map must mirror every fresh census site exactly"
    );
}
