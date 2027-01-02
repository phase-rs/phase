pub mod ability_rw;
pub mod ability_scan;
pub mod ability_utils;
pub(crate) mod announcement_triggers;
pub(crate) mod ante;
pub mod arithmetic;
pub mod attractions;
pub mod augment;
pub mod bending;
pub mod blitz;
// Tests for `blitz` live in a sibling file (declared here, not in `blitz.rs`,
// so `blitz.rs` stays implementation-only).
#[cfg(test)]
#[path = "blitz_tests.rs"]
mod blitz_tests;
mod block_requirement_solver;
pub mod boosters;
pub mod bracket_estimate;
// The bracket corpus harness: labelled-deck fixtures, the scorer, and the
// golden-expectation ratchet. Gated so it is excluded from the shipped lib /
// WASM surface — it performs std::fs I/O and changes no game behavior.
// Mirrors `analysis::corpus`'s `combo-verify` gate (analysis/mod.rs:43-46).
#[cfg(any(test, feature = "bracket-corpus"))]
pub mod bracket_corpus;
pub mod bracket_explanation;
pub mod card_subset;
pub mod casting;
pub(crate) mod casting_costs;
pub(crate) mod casting_targets;
pub mod cipher;
// Tests for `cipher` live in a sibling file (declared here, not in `cipher.rs`,
// so `cipher.rs` stays implementation-only).
#[cfg(test)]
#[path = "cipher_tests.rs"]
mod cipher_tests;
pub mod combat;
pub mod combat_damage;
pub mod commander;
pub mod companion;
pub(crate) mod conditions;
pub mod contest;
pub mod contraptions;
#[cfg(test)]
#[path = "contraptions_tests.rs"]
mod contraptions_tests;
pub mod cost_payability;
pub(crate) mod costs;
pub mod could_produce;
pub mod coverage;
pub mod crew_payment;
pub mod dash;
#[cfg(test)]
#[path = "dash_tests.rs"]
mod dash_tests;
pub mod day_night;
pub mod deck_loading;
pub mod deck_validation;
pub mod decks;
pub mod derived;
pub mod derived_views;
pub mod devotion;
pub mod dungeon;
pub mod effects;
pub mod elimination;
pub mod emperor;
pub mod engine;
pub(crate) mod engine_casting;
#[cfg(feature = "test-support")]
pub use engine_casting::CastUndoReferenceCheck;
pub(crate) mod engine_combat;
pub(crate) mod engine_debug;
pub(crate) mod engine_modes;
pub(crate) mod engine_payment_choices;
pub(crate) mod engine_priority;
pub(crate) mod engine_replacement;
pub(crate) mod engine_resolution_choices;
pub mod engine_resolve_batch;
pub(crate) mod engine_stack;
// CR 116.2c: the "pay a cost to end a continuous effect" special action.
pub mod end_continuous_effect;
pub(crate) mod exert;
pub(crate) mod exile_links;
pub(crate) mod exile_window_memo;
pub mod extremum;
pub mod filter;
// CR 710: Kamigawa flip cards (flipping, alternative-face application).
pub mod flip;
pub mod functioning_abilities;
pub mod game_object;
mod game_record;
pub mod gap_analysis;
pub mod haunt;
pub mod interaction;
// Tests for `haunt` live in a sibling file (declared here, not in `haunt.rs`,
// so `haunt.rs` stays implementation-only).
#[cfg(test)]
#[path = "haunt_tests.rs"]
mod haunt_tests;
pub mod keywords;
pub mod layers;
pub mod ledger;
pub(crate) mod legend_scope;
pub mod lethal_damage;
pub mod library;
pub mod life_costs;
pub mod life_safety;
mod lifecycle;
pub mod log;
pub mod mana_abilities;
pub(crate) mod mana_burn;
pub mod mana_payment;
pub mod mana_sources;
pub mod match_flow;
pub mod meld;
// Tests for `meld` live in a sibling file (declared here, not in `meld.rs`,
// so `meld.rs` stays implementation-only).
#[cfg(test)]
#[path = "marksman_tests.rs"]
mod marksman_tests;
#[cfg(test)]
#[path = "meld_tests.rs"]
mod meld_tests;
pub mod merge;
#[cfg(test)]
#[path = "omnath_tests.rs"]
mod omnath_tests;
// Tests for `merge` live in a sibling file (declared here, not in `merge.rs`,
// so `merge.rs` stays implementation-only).
pub mod archenemy;
pub mod boss;
pub mod conspiracy;
pub mod horde;
// Tests for `conspiracy` live in a sibling file (declared here, not in
// `conspiracy.rs`, so `conspiracy.rs` stays implementation-only).
#[cfg(test)]
#[path = "conspiracy_tests.rs"]
mod conspiracy_tests;
#[cfg(test)]
#[path = "merge_tests.rs"]
mod merge_tests;
pub mod morph;
pub mod mulligan;
pub mod object_reads;
pub mod object_state;
pub(crate) mod off_zone_characteristics;
pub mod pairing;
pub mod perf_counters;
pub mod period_batch;
pub mod period_confirm;
// Tests for `archenemy` live in a sibling file (declared here, not in
// `archenemy.rs`, so `archenemy.rs` stays implementation-only).
#[cfg(test)]
#[path = "archenemy_tests.rs"]
mod archenemy_tests;
#[cfg(test)]
#[path = "augment_tests.rs"]
mod augment_tests;
pub mod phasing;
pub mod planechase;
// Tests for `planechase` live in a sibling file (declared here, not in
// `planechase.rs`, so `planechase.rs` stays implementation-only).
#[cfg(test)]
#[path = "planechase_tests.rs"]
mod planechase_tests;
pub mod planeswalker;
pub(crate) mod player_damage_history;
pub mod players;
pub(crate) mod pre_entry_view;
pub(crate) mod precast_copy_shortcut;
pub use precast_copy_shortcut::normalize_untrusted_restore;
pub use precast_copy_shortcut::rekey_after_trusted_restore;
pub(crate) mod payment_transaction;
/// Test-support accessor for the materialized shadow contract. Production
/// consumers continue to use viewer-filtered projections and never receive the
/// authoritative replay helper directly.
#[cfg(feature = "test-support")]
pub fn staged_payment_shadow_for_test(
    state: &crate::types::game_state::GameState,
) -> crate::types::game_state::GameState {
    payment_transaction::project(state)
}
pub(crate) mod play_trace;
#[cfg(any(test, feature = "test-support"))]
pub use play_trace::{
    install_plays_for_tests, play_trace_view, AnswerOptionality, CarriedView, CostMove, EntryKind,
    NamedSpan, NamingCause, PeriodReach, PlayLocus, PlayTraceView, PromptClass, SpanSource,
    TraceEntry,
};
pub mod preview;
pub mod printed_cards;
pub mod priority;
pub mod public_state;
pub mod quantity;
pub mod range;
// Tests for `range` live in a sibling file (declared here, not in `range.rs`,
// so `range.rs` stays implementation-only).
#[cfg(test)]
#[path = "range_tests.rs"]
mod range_tests;
// P2 central-reach-gate tests (same sibling-file split).
#[cfg(test)]
#[path = "range_gates_tests.rs"]
mod range_gates_tests;
// P3a1 choice-offer dual-range + 801.5c fallback tests (same sibling-file split).
#[cfg(test)]
#[path = "range_choice_tests.rs"]
mod range_choice_tests;
// P3b CR 801.7/7a, 801.8, 801.9, 801.12, 801.13a/b, 801.14, 801.16, 801.18 tests.
#[cfg(test)]
#[path = "range_p3b_tests.rs"]
mod range_p3b_tests;
pub mod replacement;
pub mod replay;
pub(crate) mod resolution_prompt;
pub(crate) mod restore_history_scan;
pub mod restrictions;
pub(crate) mod retarget_completion;
pub mod room;
pub(crate) mod sacrifice;
pub mod sba;
#[cfg(any(test, feature = "test-support"))]
pub mod scenario;
#[cfg(any(test, feature = "test-support"))]
pub mod scenario_db;
pub(crate) mod scoped_unless_poll;
pub mod specialize;
pub mod speed;
pub mod splice;
#[cfg(test)]
mod splice_tests;
pub mod stack;
pub mod star;
pub mod static_abilities;
pub mod static_source_index;
pub mod stickers;
#[cfg(test)]
#[path = "stickers_tests.rs"]
mod stickers_tests;
pub mod takeback;
pub mod target_occurrences;
pub mod targeting;
pub mod text_substitution;
pub mod token_presets;
pub mod topology;
pub mod transform;
pub mod trigger_index;
// Tests for the `trigger_index` live-zone guard live in a sibling file
// (declared here, not in `trigger_index.rs`, so that file stays
// implementation-only).
#[cfg(test)]
#[path = "trigger_index_zone_guard_tests.rs"]
mod trigger_index_zone_guard_tests;
pub(crate) mod trigger_matchers;
pub mod triggers;
pub mod turn_control;
pub mod turns;
pub mod un_actions;
pub mod visibility;
pub(crate) mod wish_scope;
pub(crate) mod x_funding;
pub mod zone_pipeline;
// Zone-mutation primitives. Production code outside the engine crate must go
// through zone_pipeline::move_object — the module is only public to test
// builds (feature "test-support") so integration tests can place objects.
#[cfg(any(test, feature = "test-support"))]
pub mod zones;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) mod zones;

#[cfg(test)]
pub(crate) mod test_fixtures;

pub use ante::{ante_policy_admits_face, face_uses_ante};
#[cfg(any(test, feature = "bracket-corpus"))]
pub use bracket_corpus::{
    assert_floor_matches_population, assert_ratchet_history, expectation_row_from_reading,
    held_out_split, load_corpus_dir, load_expectations, parse_corpus_fixture, parse_expectations,
    reading_from_estimate, rows_digest, score_corpus, unresolved_names, AxisMiss, AxisScore,
    BandMiss, CorpusDispute, CorpusFixture, CorpusFixtureError, CorpusFraction, CorpusLabel,
    CorpusLoadError, CorpusMiss, CorpusReading, CorpusRuleStatus, CorpusScore, CorpusSource,
    CorpusSplit, ExpectationFiredRow, ExpectationRow, ExpectationsError, ExpectationsFile,
    FiredState, GateRegime, LabelBasis, RatchetEntry, ARMED_RULES, HELD_OUT_MODULUS,
    HELD_OUT_RESIDUE, HELD_OUT_RULE_SENTENCE, MIN_AXIS_POPULATION_N, MIN_BAND_POPULATION_N,
};
pub use bracket_estimate::{
    combo_declaration_floor, estimate_bracket, estimate_bracket_for_request, AxisReading,
    Barometer, BarometerAuthority, BracketAxis, BracketCheck, BracketCheckOutcome, BracketCoverage,
    BracketEstimate, BracketEstimateRequest, ComboBarometer, ComboCheck, ComboDeclaration,
    ComboFloorRule, ComboFloorTrigger, ComboWindow, CommanderBracketTier, DeclarationVerdict,
    EstimateConfidence, FloorRule, FloorRuleSource,
};
pub use bracket_explanation::{
    BracketCard, BracketCardRole, BracketCut, BracketExplanation, BracketLadderStep, BracketReason,
    BracketReasonSource, ExplainedCombo,
};
// Plumbing: read-only re-export of the X-affordability authority
// (`max_x_value`) and the cost-leg extractors that feed it
// (`extract_x_mana_cost`, `extract_mana_leg`) so the `phase-ai` consumer crate
// can price "the only legal X is 0" and the mana an activation commits without
// duplicating the cost machinery. `casting_costs` is otherwise `pub(crate)`;
// this exposes exactly those functions from it. The governing rule annotations
// live on the function definitions in `casting_costs.rs`, not on this
// visibility re-export.
#[cfg(feature = "test-support")]
pub use casting_costs::{
    alternative_mana_payable_with_nothing_held, oracle_alternative_reservation_verdict,
    oracle_alternative_reservation_verdict_with_budget, ReservationVerdict,
    RESERVATION_PROBE_BUDGET,
};
pub use casting_costs::{extract_mana_leg, extract_x_mana_cost, max_x_value};
pub use deck_loading::{
    create_commander_from_card_face, load_and_hydrate_decks, load_deck_into_state,
    resolve_deck_list, resolve_player_deck_list, DeckEntry, DeckList, DeckPayload, PlayerDeckList,
};
pub use deck_validation::{
    can_pair_commanders, commander_candidates, companion_candidates, deck_copy_limit_for,
    evaluate_deck_compatibility, infer_commander, is_brawl_commander_eligible,
    is_card_commander_eligible_for_format, is_commander_eligible, is_freeform_commander_eligible,
    is_tiny_leader_eligible, max_deck_copies, signature_spell_selection_policy,
    validate_deck_for_format, validate_name_deck_for_format, validate_name_deck_for_format_full,
    CommanderDeckComposition, CommanderInferenceRow, CompatibilityCheck, DeckCompatibilityRequest,
    DeckCompatibilityResult, DeckCoverage, SignatureSpellSelectionPolicy, UnsupportedCard,
};
pub use engine::{
    apply, apply_as_current, apply_with_rejection, new_game, preflight_debug_action,
    preflight_debug_action_with_rejection, require_explicit_debug_permission,
    resolve_all_ready_prefix_with_rejection, start_game, start_game_skip_mulligan,
    start_game_winner_plays_first, start_game_with_starting_player, EngineError,
};
pub use engine_debug::{
    create_debug_cards, create_debug_cards_with_rejection, debug_card_entry_source,
    route_debug_create_to_battlefield, DebugCardCreateRequest,
};
pub use engine_resolve_batch::{
    resolve_all_fast_forward, ResolveAllCallbackDecision, ResolveAllFastForwardResult,
};
pub use game_object::{BackFaceData, GameObject, PhaseOutCause, PhaseStatus};
pub use keywords::parse_keywords;
pub use mana_payment::{can_pay, pay_from_pool, produce_mana, PaymentError};
pub use printed_cards::{
    install_card_db, rehydrate_game_from_card_db, rehydrate_game_from_card_db_with_finalization,
    CardDbRehydrationFinalization,
};
pub use public_state::finalize_public_state;
pub use replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
pub use triggers::process_triggers;
pub use visibility::{filter_events_for_viewer, filter_state_for_viewer};
pub use zones::create_object;
