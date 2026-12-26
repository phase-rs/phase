// The auto-trait (`Send`) proof for the im-backed `GameState` exceeds the default
// recursion limit of 128 (a future-incompatibility error on newer toolchains).
#![recursion_limit = "512"]
pub mod ability_chain;
pub mod auto_play;
pub mod card_advantage;
pub mod card_hints;
// Every item in `card_value` is `pub(crate)`; the module follows.
pub(crate) mod card_value;
pub mod cast_facts;
pub mod combat_ai;
mod combat_group;
mod combat_tax;
pub mod combo;
pub mod config;
pub mod contest;
pub mod context;
pub mod damage_reflection;
pub mod decision_kind;
pub mod decision_receipt;
pub mod deck_knowledge;
pub mod deck_profile;
pub mod determinize;
pub mod draft_eval;
pub mod draft_profile;
pub mod duel_suite;
pub mod eval;
pub mod features;
pub mod harness_combo_table;
pub mod mana_colors;
pub(crate) mod manland;
pub mod plan;
pub mod planner;
pub mod pod;
pub mod pod_selection;
pub mod policies;
pub mod projection;
pub(crate) mod reach;
pub mod saved_state;
pub mod search;
pub mod session;
pub mod strategy_profile;
pub mod synergy;
pub mod tactical_gate;
#[cfg(test)]
pub(crate) mod test_support;
pub mod threat_profile;
pub mod tribute_eval;
pub mod winston_eval;
pub mod zone_eval;

pub use card_hints::should_play_now;
pub use combat_ai::{choose_attackers, choose_attackers_with_targets, choose_blockers};
pub use config::{
    create_config, create_config_for_players, AiConfig, AiDifficulty, AiProfile, OpponentModel,
    PlannerMode, Platform, SearchConfig,
};
pub use decision_receipt::{AiDecisionDiagnosticReceipt, AiDecisionReceiptStatus};
pub use deck_profile::ArchetypeMultipliers;
pub use draft_eval::{
    evaluate_draft_card, evaluate_draft_card_default, rarity_prior, DraftWeights,
};
pub use eval::{
    creature_combat_value, evaluate_creature, evaluate_creature_with_bonuses, evaluate_for_planner,
    evaluate_state, evaluate_state_breakdown, strategic_intent, threat_level,
    threat_level_projected, EvalWeightSet, EvalWeights, EvaluationBreakdown, KeywordBonuses,
    StrategicIntent,
};
pub use search::{
    choose_action, choose_action_with_issued_contract, choose_action_with_session,
    choose_action_with_session_diagnostic, fallback_action, score_candidates,
    score_candidates_for_parallel_worker, select_from_worker_scores,
    select_safe_action_from_scores, select_safe_action_index_from_scores, take_session_follow_up,
};
pub use session::{deck_pools_fingerprint, AiSession, SessionCache, SubmissionOutcome};
