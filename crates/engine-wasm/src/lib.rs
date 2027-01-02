use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

use engine::ai_support::{
    apply_ai_action_proposal, auto_pass_recommended, auto_pass_recommended_for_viewer,
    end_continuous_effect_offers, legal_actions_for_viewer, legal_actions_full, AiDecisionContract,
    AiProposalApplication,
};
use engine::analysis::deck_signals::{deck_signals, DeckSignals};
use engine::database::legality::{any_ai_difficulty_is_cedh, validate_cedh_bracket};
use engine::database::{CardDatabase, CardSearchQuery, ComboTable};
#[cfg(test)]
use engine::game::engine::apply;
use engine::game::engine::{
    apply_with_rejection, preflight_debug_action_with_rejection, priority_window_holder,
    resume_restored_stack_automation, RestoredStackAutomationOutcome,
    RestoredStackAutomationPresentation,
};
use engine::game::interaction::{
    bind_interaction_authority, preview_interaction, submit_interaction_with_rejection,
};
use engine::game::preview::{
    preview_action_with_rejection, preview_auto_payment_sources_with_rejection,
};
use engine::game::takeback::{
    admit_rewind, RewindRefusal, RewindTarget, TakebackCapture, TakebackLedger, TakebackOutcome,
    TakebackResolution, TakebackVote,
};
// Deep-path import by design: `engine::game::mod` re-exports `deck_validation`'s
// public surface, but this phase must not edit that file.
use engine::game::deck_loading::{
    resolve_deck_list_with_accepted_registrations, AcceptedLimitedRegistration,
};
use engine::game::deck_validation::{
    draft_set_concessions_for, evaluate_deck_format_gate, validate_player_deck_for_format,
    validate_supplied_horde_seat_supplementary_decks,
};
use engine::game::visibility::HandDisclosure;
use engine::game::CardDbRehydrationFinalization;
use engine::game::{
    can_pair_commanders, commander_candidates, companion_candidates, deck_copy_limit_for,
    estimate_bracket_for_request, evaluate_deck_compatibility, filter_events_for_viewer,
    filter_state_for_viewer, infer_commander,
    is_card_commander_eligible_for_format as engine_is_card_commander_eligible_for_format,
    is_commander_eligible, load_and_hydrate_decks, max_deck_copies,
    rehydrate_game_from_card_db_with_finalization, resolve_deck_list,
    signature_spell_selection_policy, start_game, start_game_with_starting_player, BracketEstimate,
    BracketEstimateRequest, CommanderDeckComposition, CommanderInferenceRow,
    DeckCompatibilityRequest, DeckList, PlayerDeckList, ReplayPlayer,
};
use engine::types::actions::{DebugAction, DebugCardCreationKind};
use engine::types::card_printing::{
    admit_validated_deck_printings, deserialize_deck_printings, validate_deck_printings_bounds,
    validate_saved_state_finish_bounds, FinishResolutionInput,
};
use engine::types::custom_format::{CustomFormatDef, CustomFormatRules};
use engine::types::events::GameEvent;
use engine::types::format::{
    validate_starting_life_bounds, DeckCopyLimit, DeckSupply, FormatConfig, GameFormat,
};
use engine::types::game_state::{
    is_incompatible_save_refusal, ActionResult, PersistedGameState, PersistedRestoreFinalization,
    PreparedPersistedGameState, TrustedGameStateEnvelope, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionPreviewRequest, InteractionSessionId, InteractionSubmission,
};
use engine::types::js_safe_json;
use engine::types::mana::ManaCost;
use engine::types::match_config::{MatchConfig, MatchType};
use engine::types::{
    ActionRejection, ActionRejectionCode, GameAction, GameState, PlayerId, ReplayHeader, ReplayLog,
};

use engine::game::resolve_player_deck_list;
use engine::starter_decks;
use phase_ai::choose_action_with_session_diagnostic;
use phase_ai::deck_profile::{ArchetypeClassification, DeckArchetype, DeckProfile};
use phase_ai::pod_selection::{
    select_pod, AiDeckCandidate, PodAssignment, PodConstraint, PodSeatOccupant, PodSelectionError,
    PodSelectionRequest, TierEnforcement, TierSet,
};
use seat_reducer::types::{DeckChoice, DeckResolver, ReducerCtx, SeatMutation, SeatState};

/// Enrich local diagnostic receipts with names already known to the engine.
/// This remains at the WASM boundary: AI ranking stays state-agnostic, while
/// the display receives the exact card/permanent an action refers to.
fn attach_receipt_object_names(
    state: &GameState,
    receipt: &mut phase_ai::decision_receipt::AiDecisionDiagnosticReceipt,
) {
    for candidate in &mut receipt.candidates {
        let object_id = match &candidate.action {
            GameAction::CastSpell { object_id, .. }
            | GameAction::PlayLand { object_id, .. }
            | GameAction::Foretell { object_id, .. } => Some(*object_id),
            GameAction::ActivateAbility { source_id, .. } => Some(*source_id),
            _ => None,
        };
        candidate.object_name = object_id
            .and_then(|id| state.objects.get(&id))
            .map(|object| object.name.clone());
        candidate.details = serde_json::to_value(&candidate.action)
            .ok()
            .and_then(|action| {
                action
                    .get("data")
                    .and_then(serde_json::Value::as_object)
                    .cloned()
            })
            .map(|data| {
                data.into_iter()
                    .map(
                        |(label, value)| phase_ai::decision_receipt::AiDecisionDiagnosticField {
                            label: humanize_diagnostic_field(&label),
                            value: format_diagnostic_value(&value),
                        },
                    )
                    .collect()
            })
            .unwrap_or_default();
    }
}

fn humanize_diagnostic_field(field: &str) -> String {
    field
        .split('_')
        .map(|word| match word {
            "id" => "ID".to_string(),
            _ => {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_diagnostic_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "None".to_string(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Array(values) => values
            .iter()
            .map(format_diagnostic_value)
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Object(values) => values
            .iter()
            .map(|(label, value)| {
                format!(
                    "{}: {}",
                    humanize_diagnostic_field(label),
                    format_diagnostic_value(value)
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

#[derive(Debug)]
struct PreparedRestoredGameState {
    state: PreparedPersistedGameState,
    debug_permitted_was_serialized: bool,
}

/// Stable machine-recognizable prefix for a paused cast menu created before a
/// face was part of its selection tuple. Callers can offer recovery without
/// parsing the human-facing guidance that follows it.
const LEGACY_CASTING_VARIANT_FACE_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_CASTING_VARIANT_FACE";

#[derive(Debug)]
struct DecodedRestoredGameState {
    state: GameState,
    debug_permitted_was_serialized: bool,
}

fn prepare_restored_game_state(json_str: &str) -> Result<PreparedRestoredGameState, String> {
    let serialized = serde_json::from_str::<serde_json::Value>(json_str)
        .map_err(|error| format!("Failed to deserialize GameState: {error}"))?;
    let state = serialized
        .get("state")
        .and_then(serde_json::Value::as_object)
        .or_else(|| serialized.as_object());
    if state.is_some_and(legacy_casting_variant_choice_lacks_face) {
        return Err(format!(
            "{LEGACY_CASTING_VARIANT_FACE_RESTORE_ERROR}: Cannot restore paused CastingVariantChoice without required face; start a new game or undo to a state before this casting choice."
        ));
    }
    let debug_permitted_was_serialized =
        state.is_some_and(|state| state.contains_key("debug_permitted"));
    let state = serde_json::from_value::<PersistedGameState>(serialized)
        .map_err(|error| format!("Failed to deserialize GameState: {error}"))?
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .map_err(|error| format!("Failed to restore GameState: {error}"))?;
    Ok(PreparedRestoredGameState {
        state,
        debug_permitted_was_serialized,
    })
}

/// Reject only the pre-face paused cast menu before generic serde reports a
/// field-path error. A menu index cannot be recovered because Fuse now has two
/// different Normal choices, so selecting a guessed face would change a cast.
fn legacy_casting_variant_choice_lacks_face(
    state: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    let Some(waiting_for) = state
        .get("waiting_for")
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };
    if waiting_for.get("type").and_then(serde_json::Value::as_str) != Some("CastingVariantChoice") {
        return false;
    }
    waiting_for
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|data| data.get("options"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|options| {
            options.iter().any(|option| {
                option
                    .as_object()
                    .is_some_and(|option| !option.contains_key("face"))
            })
        })
}

/// Native-only decode helper for restore-boundary tests that do not need card
/// database rehydration. Production callers use `prepare_restored_game_state`
/// and finalize only after their card database is present.
#[cfg(test)]
fn decode_restored_game_state(json_str: &str) -> Result<DecodedRestoredGameState, String> {
    let restored = prepare_restored_game_state(json_str)?;
    let state = restored
        .state
        .finalize_after_rehydration(|_| Ok(()))
        .map_err(|error| format!("Failed to restore GameState: {error}"))?;
    Ok(DecodedRestoredGameState {
        state,
        debug_permitted_was_serialized: restored.debug_permitted_was_serialized,
    })
}

fn validate_external_format_config(config: &FormatConfig, player_count: u8) -> Result<(), String> {
    config.validate_for_player_count(player_count)?;
    config.reject_unimplemented_range_of_influence()
}

/// Resolves and validates `initialize_game_impl`'s effective `FormatConfig`
/// from an already-decoded declared config (if any) and the resolved
/// `player_count`. `decoded_format_config` is `None` exactly when the JS
/// caller supplied no format config (`null`/`undefined`) — in that case this
/// is the WASM boundary's own site that supplies an UNDECLARED default (see
/// `FormatConfig::validate_for_player_count`'s doc comment for the taxonomy
/// of call sites), via the same shared `FormatConfig::default_for_player_count`
/// authority `server_core::session::SessionManager::create_game_n_players`
/// uses, so the two ingresses never disagree about what an undeclared config
/// defaults to for a given seat count.
fn resolve_and_validate_initialize_format_config(
    decoded_format_config: Option<FormatConfig>,
    resolved_player_count: u8,
) -> Result<FormatConfig, String> {
    let format_config = decoded_format_config
        .unwrap_or_else(|| FormatConfig::default_for_player_count(resolved_player_count));
    validate_external_format_config(&format_config, resolved_player_count)?;
    Ok(format_config)
}

/// The draft-match initializer's format authority (CR 100.2b): the generic
/// declared config is resolved and validated exactly as for any game (which
/// refuses a payload that already claims a draft session's deck-size
/// authority), and only THEN, when the caller is a draft-match launch holding
/// the accepted session's resolved minimum, is that minimum conferred through
/// `FormatConfig::with_draft_session_minimum`. `None` is every non-draft
/// caller, which therefore can never reach a non-registry Limited deck size.
fn resolve_initialize_format_config(
    decoded_format_config: Option<FormatConfig>,
    resolved_player_count: u8,
    draft_session_min_deck_size: Option<u32>,
) -> Result<FormatConfig, String> {
    let config = resolve_and_validate_initialize_format_config(
        decoded_format_config,
        resolved_player_count,
    )?;
    match draft_session_min_deck_size {
        None => Ok(config),
        Some(minimum) => {
            let minimum = u16::try_from(minimum).map_err(|_| {
                format!("draft session minimum deck size {minimum} is out of range")
            })?;
            config.with_draft_session_minimum(minimum)
        }
    }
}

/// A local or P2P-host start may reuse a config persisted by an earlier engine,
/// so it takes the persisted migration.
fn decode_initialize_format_config(mut config: serde_json::Value) -> Result<FormatConfig, String> {
    FormatConfig::migrate_persisted(&mut config);
    serde_json::from_value(config).map_err(|error| error.to_string())
}

/// The P2P host's saved pregame seat state may carry a format persisted by an
/// earlier engine, so its `format` takes the persisted migration.
fn decode_persisted_seat_state(json: &str) -> Result<SeatState, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(json).map_err(|error| error.to_string())?;
    if let Some(format) = value.get_mut("format") {
        FormatConfig::migrate_persisted(format);
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn parse_initialize_config<T>(
    decoded: Result<T, String>,
    what: &str,
) -> Result<T, serde_json::Value> {
    decoded.map_err(|error| {
        serde_json::json!({
            "error": true,
            "reasons": [format!("{what} deserialization failed: {error}")],
        })
    })
}

/// An absent match config is the default; one that fails to decode is refused.
fn initialize_match_config(
    decoded: Option<Result<MatchConfig, String>>,
) -> Result<MatchConfig, serde_json::Value> {
    decoded.map_or_else(
        || Ok(MatchConfig::default()),
        |decoded| parse_initialize_config(decoded, "Match config"),
    )
}

#[cfg(test)]
mod external_format_config_tests {
    use std::collections::BTreeMap;

    use super::*;
    use engine::types::custom_format::{
        CommandZoneMode, CommanderEligibilityRule, CustomFormatDef, CustomFormatId,
    };
    use engine::types::format::RangeOfInfluenceConfig;
    use seat_reducer::types::SeatKind;

    #[test]
    fn best_of_three_ceiling_reads_the_format_axis_and_fails_closed() {
        assert_eq!(
            best_of_three_ceiling_or_bo1(Some(GameFormat::Standard)),
            MatchType::Bo3
        );
        assert_eq!(
            best_of_three_ceiling_or_bo1(Some(GameFormat::Custom(CustomFormatId(1)))),
            MatchType::Bo3
        );
        assert_eq!(
            best_of_three_ceiling_or_bo1(Some(GameFormat::Dandan)),
            MatchType::Bo1
        );
        assert_eq!(best_of_three_ceiling_or_bo1(None), MatchType::Bo1);
    }

    #[test]
    fn restore_refuses_only_legacy_paused_casting_variant_menu_without_face() {
        let mut paused =
            serde_json::to_value(GameState::new_two_player(42)).expect("state serializes");
        paused["waiting_for"] = serde_json::json!({
            "type": "CastingVariantChoice",
            "data": {
                "player": 0,
                "object_id": 1,
                "card_id": 1,
                "options": [{ "variant": "Normal", "mana_cost": { "type": "NoCost" } }]
            }
        });
        let error = prepare_restored_game_state(&paused.to_string())
            .expect_err("legacy paused menu must receive actionable refusal");
        assert_eq!(
            error,
            format!(
                "{LEGACY_CASTING_VARIANT_FACE_RESTORE_ERROR}: Cannot restore paused CastingVariantChoice without required face; start a new game or undo to a state before this casting choice."
            )
        );

        paused["waiting_for"]["data"]["options"][0]["face"] = serde_json::json!("Left");
        assert!(
            prepare_restored_game_state(&paused.to_string()).is_ok(),
            "a paused menu with an explicit face must continue through generic restore handling"
        );
    }

    #[test]
    fn object_id_records_serialize_with_json_string_keys() {
        let record = object_id_record(HashMap::from([(ObjectId(42), "answer")]));

        assert_eq!(
            serde_json::to_value(record).expect("record serializes"),
            serde_json::json!({ "42": "answer" })
        );
    }

    /// A two-seat Standard game with range zero passes the radius check
    /// (`max_radius` 1): limited range is implemented, so the WASM boundary
    /// admits it. A range above the radius still refuses.
    #[test]
    fn external_initialization_accepts_supported_limited_range_configuration() {
        let mut config = FormatConfig::standard();
        config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
            default_range: 0,
            player_overrides: BTreeMap::new(),
        }));

        validate_external_format_config(&config, 2)
            .expect("range 0 with 2 players passes the radius check");

        let mut too_far = FormatConfig::standard();
        too_far.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
            default_range: 2,
            player_overrides: BTreeMap::new(),
        }));

        assert!(validate_external_format_config(&too_far, 2)
            .expect_err("range 2 with 2 players exceeds max_radius 1")
            .contains("at most"));
    }

    /// `validate_external_format_config`'s `validate_for_player_count` call
    /// (used by `initialize_game_impl`) is one of the five production call
    /// sites: `CommanderDraft`'s registry range is 3-8, so a 2-player
    /// initialize request must be rejected here too — a retryable wire
    /// rejection, unlike the same check's use at
    /// `server_core::session::GameSession::from_persisted`.
    #[test]
    fn external_initialization_rejects_player_count_outside_format_registry_range() {
        let config = FormatConfig::commander_draft();

        assert!(validate_external_format_config(&config, 2)
            .expect_err("2 players is outside CommanderDraft's 3-8 registry range")
            .contains("player_count"));
    }

    /// `format_config_for_custom_rules` resolves a saved custom-format
    /// definition into a live `FormatConfig` for the "select a saved custom
    /// format" lobby action; `custom_rules` is user-editable localStorage
    /// data, so bounding `starting_life` here fails early with a readable
    /// lobby-level message rather than a raw `FormatConfig::deserialize`
    /// error at game start — defense in depth, since that `Deserialize`
    /// remains the closing gate either way.
    /// `resolve_and_validate_custom_format_config` is the resolve-plus-bound
    /// step behind the `#[wasm_bindgen]` shell (which cannot be exercised
    /// natively — see its own doc comment).
    #[test]
    fn resolve_and_validate_custom_format_config_rejects_starting_life_outside_bounds() {
        use engine::types::custom_format::{
            CommandZoneMode, CustomFormatId, CustomFormatRules, LegacyRuleSet, LegalityRules,
            StructuralRules,
        };
        use engine::types::format::{DeckSizeRule, SideboardPolicy, MAX_STARTING_LIFE};

        fn rules_with_starting_life(starting_life: i32) -> CustomFormatRules {
            CustomFormatRules {
                id: CustomFormatId(1),
                structural: StructuralRules {
                    starting_life,
                    min_players: 2,
                    max_players: 4,
                    deck_size: DeckSizeRule::Minimum(60),
                    singleton: false,
                    command_zone_mode: CommandZoneMode::Disabled,
                    range_of_influence: None,
                    team_based: false,
                    sideboard_policy: SideboardPolicy::Unlimited,
                    default_deck_copy_limit: DeckCopyLimit::UpTo(4),
                    poison_counter_threshold: 10,
                },
                legality: LegalityRules {
                    legal_sets: None,
                    legal_cards: Vec::new(),
                    banned: Vec::new(),
                    restricted: Vec::new(),
                    legacy: LegacyRuleSet::default(),
                },
            }
        }

        assert!(
            resolve_and_validate_custom_format_config(&rules_with_starting_life(20)).is_ok(),
            "a playable, in-bounds starting_life must resolve"
        );
        assert!(
            resolve_and_validate_custom_format_config(&rules_with_starting_life(0))
                .expect_err("0 starting life loses every seat at the first SBA check (CR 704.5a)")
                .contains("starting_life"),
        );
        assert!(
            resolve_and_validate_custom_format_config(&rules_with_starting_life(
                MAX_STARTING_LIFE + 1
            ))
            .expect_err("a starting_life above MAX_STARTING_LIFE risks i32 overflow")
            .contains("starting_life"),
        );
    }

    /// Regression: `initialize_game_impl` previously defaulted an undeclared
    /// config to `FormatConfig::standard()` unconditionally, so a local
    /// 4-player game with no declared format config was rejected with
    /// "player_count 4 is outside Standard's seat range 2-2" — naming a
    /// format the caller never chose. `resolve_and_validate_initialize_
    /// format_config` is the exact function `initialize_game_impl` calls for
    /// this decision, so this test would fail if the fix were reverted.
    #[test]
    fn initialize_without_a_declared_format_config_accepts_a_four_player_local_game() {
        let config = resolve_and_validate_initialize_format_config(None, 4).expect(
            "an undeclared config for 4 players must default to a format that admits 4 seats",
        );
        assert_eq!(
            config.format,
            GameFormat::FreeForAll,
            "4 seats must default via FormatConfig::default_for_player_count, not Standard"
        );
    }

    #[test]
    fn initialize_with_a_declared_format_config_validates_that_config_unchanged() {
        let commander_draft = FormatConfig::commander_draft();

        let resolved =
            resolve_and_validate_initialize_format_config(Some(commander_draft.clone()), 4)
                .expect("CommanderDraft's registry range (3-8) admits 4 players");
        assert_eq!(resolved.format, GameFormat::CommanderDraft);

        assert!(
            resolve_and_validate_initialize_format_config(Some(commander_draft), 2)
                .expect_err("2 players is outside CommanderDraft's 3-8 registry range")
                .contains("player_count")
        );
    }

    fn with_damage_threshold(config: FormatConfig) -> serde_json::Value {
        let mut value = serde_json::to_value(config).expect("config serializes");
        value["commander_damage_threshold"] = serde_json::json!(21);
        value
    }

    /// A Custom config with Standard eligibility and no threshold, stored with the
    /// `uses_commander: false` an earlier engine derived for it.
    fn legacy_custom_config() -> (FormatConfig, serde_json::Value) {
        let mut rules =
            CustomFormatDef::from_lobby_config("Legacy".to_string(), &FormatConfig::commander())
                .expect("Commander saves as a custom format")
                .rules;
        rules.structural.command_zone_mode = CommandZoneMode::Enabled {
            commander_damage_threshold: None,
            eligibility_rule: CommanderEligibilityRule::Standard,
        };
        let current = FormatConfig::for_custom_rules(&rules);
        assert!(current.uses_commander);
        let mut legacy = serde_json::to_value(&current).expect("config serializes");
        legacy["uses_commander"] = false.into();
        (current, legacy)
    }

    /// Each persisted config paired with the config today's rules install for it.
    fn legacy_config_rows() -> Vec<(serde_json::Value, FormatConfig)> {
        let (custom, legacy_custom) = legacy_custom_config();
        let mut commander = FormatConfig::commander();
        commander.commander_damage_threshold = Some(21);
        vec![
            (
                with_damage_threshold(FormatConfig::brawl()),
                FormatConfig::brawl(),
            ),
            (
                with_damage_threshold(FormatConfig::historic_brawl()),
                FormatConfig::historic_brawl(),
            ),
            (legacy_custom, custom),
            (with_damage_threshold(FormatConfig::commander()), commander),
        ]
    }

    #[test]
    fn public_initializer_starts_a_legacy_config_under_current_rules() {
        for (persisted, expected) in legacy_config_rows() {
            let label = expected.format;
            clear_game_state();
            initialize_game_inner(
                None,
                42,
                Some(Ok(persisted)),
                MatchConfig::default(),
                2,
                Some(0),
                None,
                None,
                InitSessionKind::Local,
            )
            .unwrap_or_else(|error| panic!("{label:?}: {error}"));
            let installed = with_installed_state(|state| state.format_config.clone())
                .unwrap_or_else(|error| panic!("{label:?}: {error}"));
            let recorded = REPLAY_LOG.with(|cell| {
                let log = cell.take();
                let recorded = log.as_ref().map(|log| log.header.format_config.clone());
                cell.set(log);
                recorded
            });
            assert_eq!(installed, expected, "{label:?}");
            assert_eq!(recorded, Some(expected), "{label:?}");
        }
        clear_game_state();
    }

    #[test]
    fn persisted_seat_state_decodes_a_legacy_format_under_current_rules() {
        for (persisted, expected) in legacy_config_rows() {
            let label = expected.format;
            let mut seat_state = serde_json::to_value(SeatState {
                seats: vec![SeatKind::HostHuman, SeatKind::WaitingHuman],
                tokens: vec!["host-token".to_string(), String::new()],
                format: FormatConfig::standard(),
                game_started: false,
            })
            .expect("seat state serializes");
            seat_state["format"] = persisted;
            let decoded = decode_persisted_seat_state(&seat_state.to_string())
                .unwrap_or_else(|error| panic!("{label:?}: {error}"));
            assert_eq!(decoded.format, expected, "{label:?}");
        }
    }

    #[test]
    fn direct_format_config_decode_still_rejects_a_brawl_damage_threshold() {
        assert!(
            serde_json::from_value::<FormatConfig>(with_damage_threshold(FormatConfig::brawl()))
                .is_err()
        );
    }

    #[test]
    fn malformed_initialize_format_config_returns_an_error_envelope() {
        let malformed_js_config = serde_json::json!(42);
        let decoded = serde_json::from_value::<FormatConfig>(malformed_js_config)
            .map_err(|error| error.to_string());

        let error = parse_initialize_config(decoded, "Format config")
            .expect_err("malformed JS config must not fall back to Standard");

        assert_eq!(error["error"], true);
        assert!(error["reasons"][0]
            .as_str()
            .expect("error reason is a string")
            .contains("Format config deserialization failed"));
    }

    #[test]
    fn undecodable_initialize_match_config_is_refused_not_defaulted() {
        let decode = |json: serde_json::Value| {
            serde_json::from_value::<MatchConfig>(json).map_err(|error| error.to_string())
        };

        let error = initialize_match_config(Some(decode(serde_json::json!({
            "match_type": "Bo3",
            "loop_detection": { "type": "Bogus" },
        }))))
        .expect_err("an undecodable match config must not fall back to the default");
        assert_eq!(error["error"], true);
        assert!(error["reasons"][0]
            .as_str()
            .expect("error reason is a string")
            .contains("Match config deserialization failed"));

        let decoded = initialize_match_config(Some(decode(serde_json::json!({
            "match_type": "Bo3",
            "loop_detection": { "type": "Interactive" },
        }))))
        .expect("a decodable match config passes through");
        assert_eq!(decoded.match_type, MatchType::Bo3);
        assert_eq!(
            decoded.loop_detection,
            engine::types::game_state::LoopDetectionMode::Interactive
        );

        assert_eq!(
            initialize_match_config(None).expect("an absent match config is the default"),
            MatchConfig::default()
        );

        let legacy = initialize_match_config(Some(decode(serde_json::json!({
            "match_type": "Bo1",
            "loop_detection": { "type": "On" },
        }))))
        .expect("a stored legacy `On` match config still loads");
        assert_eq!(
            legacy.loop_detection,
            engine::types::game_state::LoopDetectionMode::Interactive
        );
    }

    #[test]
    fn restored_state_with_limited_range_restores_successfully() {
        let mut state = GameState::new_two_player(42);
        state.format_config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
            default_range: 0,
            player_overrides: BTreeMap::new(),
        }));
        let json = serde_json::to_string(&state).expect("state serializes");

        let decoded =
            decode_restored_game_state(&json).expect("a supported limited-range state restores");
        assert_eq!(
            decoded
                .state
                .format_config
                .range_of_influence
                .as_ref()
                .map(|range| range.default_range),
            Some(0),
            "the restored range survives the round trip"
        );
    }

    #[test]
    fn legacy_scalar_range_restore_migrates_successfully() {
        let mut serialized =
            serde_json::to_value(GameState::new_two_player(42)).expect("state serializes");
        serialized["format_config"]["range_of_influence"] = serde_json::json!(1);
        let json = serde_json::to_string(&serialized).expect("legacy state serializes");

        let decoded = decode_restored_game_state(&json)
            .expect("a migrated legacy range restores now that range is implemented");
        assert_eq!(
            decoded
                .state
                .format_config
                .range_of_influence
                .as_ref()
                .map(|range| range.default_range),
            Some(1),
            "the legacy scalar migrates (not a deserialize error) and restores"
        );
    }
}

/// Bind the engine's interaction authority for the one game this module hosts.
///
/// Both `GameState::new` and the persisted decode leave `interaction_session_id`
/// as `None`, and while it is unset `derive_viewer_interaction` reports
/// `AuthorityUnbound` and returns no opportunities at all — so every interaction
/// surface goes dark. `ensure_interaction_authority` cannot repair this: it only
/// *maintains* an already-bound session, and clears the slots when there is none.
///
/// Always a fresh random id, never the one carried in a restored blob. The id is
/// the namespace of every minted `InteractionId` (`"{session}.{generation}.{serial}"`),
/// and re-binding the *same* session deliberately preserves the counters — so
/// reusing a snapshot's id after an undo would re-issue ids already handed out on
/// the abandoned branch. A new namespace makes that collision impossible, and
/// matches server-core's rule that a persisted blob must not drive live authority.
///
/// Failure needs no log here (unlike server-core, which has `tracing`): the only
/// way to get one is decimal-serial exhaustion, so this uses the same
/// `debug_assert` discipline as `ensure_interaction_authority` itself rather than
/// pulling `web_sys` into a size-optimized WASM artifact for an unreachable arm.
fn bind_interaction_session(state: &mut GameState) {
    let session = InteractionSessionId(format!("wasm-{:016x}", rand::rng().random::<u64>()));
    let bound = bind_interaction_authority(state, session);
    debug_assert!(
        bound.is_ok(),
        "interaction authority bind failed: {bound:?}"
    );
}

/// Result of `get_legal_actions_js` — bundles actions with the engine's auto-pass
/// recommendation so frontends don't need to classify action meaningfulness.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LegalActionsResult {
    actions: Vec<GameAction>,
    auto_pass_recommended: bool,
    /// Ordered CR 116.2c offers already projected by the engine for display.
    end_continuous_effect_offers: Vec<GameAction>,
    /// Exact engine-authored actions for the deterministic mana-payment shortcut.
    mana_payment_shortcut_actions: Vec<GameAction>,
    /// Effective mana costs for castable spells, keyed by object_id.
    /// Reflects all cost modifiers (reductions, commander tax, alt costs).
    spell_costs: BTreeMap<String, ManaCost>,
    /// Engine-grouped subset of `actions` keyed by `GameAction::source_object()`.
    /// Frontend uses this for "what can I do with this card?" lookups so it
    /// doesn't have to introspect `GameAction` variants client-side.
    legal_actions_by_object: BTreeMap<String, Vec<engine::game::interaction::ObjectActionPayload>>,
    /// CR 118.3: per-object read-out of activated abilities the ACTING player is
    /// not offered solely because they can't pay the cost right now, keyed by
    /// object_id. Display only — deliberately not dispatchable.
    activation_block_reasons: BTreeMap<String, Vec<engine::types::ability::AbilityBlockEntry>>,
    /// Engine-level progress-wedge diagnostic: non-fatal signal that an owed
    /// decision has no legal action for any authorized submitter (an engine
    /// anomaly, not a rules outcome). `None` normally.
    #[serde(skip_serializing_if = "Option::is_none")]
    stuck_diagnostic: Option<engine::ai_support::StuckDecisionDiagnostic>,
    viewer_interaction: engine::types::interaction::ViewerInteraction,
}

/// Convert engine object IDs into the string-keyed records JSON requires at the
/// WASM boundary. The frontend already consumes these fields as `Record<string, _>`.
fn object_id_record<V>(values: HashMap<ObjectId, V>) -> BTreeMap<String, V> {
    values
        .into_iter()
        .map(|(object_id, value)| (object_id.0.to_string(), value))
        .collect()
}

/// Serialize a Rust value to a JS object via JSON.
///
/// Uses `serde_json` as the intermediary format, then `JSON.parse` on the JS side.
/// Callers must project numeric-keyed maps into string-keyed records before
/// crossing this boundary; JSON objects cannot encode numeric map keys.
///
/// V8's `JSON.parse` is heavily optimized and often outperforms equivalent direct
/// object construction for large payloads.
fn to_js<T: Serialize + ?Sized>(value: &T) -> JsValue {
    let json = serde_json::to_string(value)
        .unwrap_or_else(|e| panic!("serde_json serialization failed: {e}"));
    js_sys::JSON::parse(&json).unwrap_or_else(|e| panic!("JSON.parse failed: {e:?}"))
}

use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::{
    choose_action_with_issued_contract, score_candidates_for_parallel_worker,
    select_from_worker_scores, AiSession, SessionCache, SubmissionOutcome,
};
thread_local! {
    /// Game state uses Cell<Option<T>> with take/set to avoid RefCell borrow poisoning.
    /// In WASM, panics don't unwind (no RAII cleanup), so a RefCell::borrow_mut() that
    /// panics leaves the borrow flag permanently set — every subsequent call fails.
    /// Cell::take() + Cell::set() has no borrow guard, making it panic-resilient.
    static GAME_STATE: Cell<Option<GameState>> = const { Cell::new(None) };
    static CARD_DB: RefCell<Option<std::sync::Arc<CardDatabase>>> = const { RefCell::new(None) };
    /// Deliberately NOT a field on `CardDatabase`: the combo table is external,
    /// unlicensed, separately dated community data with its own refresh cadence.
    /// Keeping it out of the card pool keeps the provenance boundary visible in
    /// the type system instead of inside a struct that everything already trusts.
    static COMBO_TABLE: RefCell<Option<std::sync::Arc<ComboTable>>> =
        const { RefCell::new(None) };
    /// When set, this engine is claimed by a multiplayer host session. The
    /// engine claims it itself, in the same call that installs the game
    /// (`initialize_multiplayer_host_game`, `resume_multiplayer_host_state`),
    /// so there is never a window in which the flag and the game it describes
    /// disagree. Undo-style state rollback is refused while it is set because
    /// rewinding a single client's view would desync from the authoritative
    /// game on the wire. See `restore_game_state`.
    static MULTIPLAYER_MODE: Cell<bool> = const { Cell::new(false) };
    /// Runtime identity for local checkpoints, independent of interaction IDs.
    static LOCAL_INSTALLATION: Cell<Option<u128>> = const { Cell::new(None) };
    /// Per-thread cache of the last-built `AiSession`, keyed by deck-composition
    /// fingerprint. The WASM bridge cannot hold the session on the stack across
    /// JS round-trips (unlike native `run_ai_actions`), so it caches here and
    /// reuses whenever `deck_pools` are unchanged. Invalidated on game
    /// init/clear/resume. A restore keeps its deck analysis and state-keyed
    /// memos and drops the rest (`forget_ai_game_state`), so per-decision pool
    /// workers reuse them.
    static AI_SESSION_CACHE: Cell<SessionCache> = const { Cell::new(SessionCache::new_empty()) };
    /// In-progress recording of GAME_STATE's actions for the Replay system.
    /// Auto-started by `initialize_game` and appended to by `submit_action` on
    /// every successfully-applied action. `None` before any game has started,
    /// or after the recording was invalidated by undo/restore (see
    /// `restore_game_state`). Independent of CARD_DB/GAME_STATE's own
    /// take/set discipline but follows the same panic-resilient pattern.
    static REPLAY_LOG: Cell<Option<ReplayLog>> = const { Cell::new(None) };
    /// A loaded replay being scrubbed/played back by the Replay Viewer.
    /// Entirely independent of GAME_STATE / REPLAY_LOG — loading or seeking a
    /// replay never touches (or requires) a live game.
    static REPLAY_PLAYER: Cell<Option<ReplayPlayer>> = const { Cell::new(None) };
    /// Opaque AI proposals are capabilities issued by this live WASM authority.
    /// They deliberately do not serialize with `GameState`: a restore/new game
    /// starts a new generation even when the state revision happens to match.
    static AI_PROPOSALS: RefCell<AiProposalRegistry> = RefCell::new(AiProposalRegistry::default());
    /// Memory of prior LLM decisions per seat, preventing re-deciding pass
    /// decisions without new information.
    static LLM_DECISION_MEMORY: RefCell<phase_llm::LlmDecisionMemory> =
        RefCell::new(phase_llm::LlmDecisionMemory::new());
    /// Each LLM seat's Anthropic message thread for the installed game, for
    /// profiles that opted in. Session-scoped exactly like
    /// `LLM_DECISION_MEMORY` and cleared with it: a thread describes one game.
    static LLM_THREAD_MEMORY: RefCell<phase_llm::LlmThreadMemory> =
        RefCell::new(phase_llm::LlmThreadMemory::new());
    /// The local seat's requested hand disclosure for `get_game_state` (the
    /// "Show AI Hand" toggle). A view preference only: the engine decides
    /// whether the seat is entitled to it, and it never touches `GameState`.
    /// Installing a new game (initialize, clear, multiplayer-host resume)
    /// resets it (`reset_hand_disclosure`), so a request never outlives the
    /// game it was made in. A restore keeps it: only the client knows whether a
    /// restore rewinds this game (checkpoint undo, request kept) or replaces it
    /// (an import starts a new client game session, which withdraws and
    /// re-sends the request for the new game).
    static HAND_DISCLOSURE: Cell<HandDisclosure> = const { Cell::new(HandDisclosure::Rules) };
    /// The takeback ledger for the installed game. Replaced by every install
    /// (`install_game_state`); read only while `MULTIPLAYER_MODE` is claimed
    /// (`with_hosted_takeback`). Same take/set discipline as `GAME_STATE`.
    static TAKEBACK: Cell<Option<HostedTakeback>> = const { Cell::new(None) };
}

/// The browser host's takeback authority (GH #1507): the engine ledger for the
/// installed game and the AI seats the host last named. Never serialized.
struct HostedTakeback {
    ledger: TakebackLedger,
    ai_seats: Vec<PlayerId>,
}

#[derive(Clone, Copy)]
enum LocalInstall {
    Replace,
    Rewind,
}

fn install_game_state(state: Option<GameState>) {
    install_game_state_with_intent(state, LocalInstall::Replace);
}

/// Install the engine state, or clear it. All replacements start a new
/// checkpoint installation; a guarded rewind stays within its installation.
fn install_game_state_with_intent(state: Option<GameState>, intent: LocalInstall) {
    match intent {
        LocalInstall::Replace => {
            LOCAL_INSTALLATION.with(|slot| slot.set(state.as_ref().map(|_| rand::rng().random())));
        }
        LocalInstall::Rewind => {}
    }
    TAKEBACK.with(|cell| {
        cell.set(state.as_ref().map(|state| HostedTakeback {
            ledger: TakebackLedger::new(state.game_number),
            ai_seats: Vec::new(),
        }))
    });
    GAME_STATE.with(|cell| cell.set(state));
}

/// Run `f` on the takeback store while this engine hosts a multiplayer game;
/// `None` otherwise, so local and solo play never touch the ledger.
fn with_hosted_takeback<R>(f: impl FnOnce(&mut HostedTakeback) -> R) -> Option<R> {
    if !is_multiplayer_mode() {
        return None;
    }
    TAKEBACK.with(|cell| {
        let mut hosted = cell.take()?;
        let result = f(&mut hosted);
        cell.set(Some(hosted));
        Some(result)
    })
}

/// Runs a resolver against the loaded combo artifact. Browsers that have not
/// loaded the optional artifact use an explicit unmeasured table, so bracket
/// estimates remain honest about the unavailable combo floors.
fn with_combo_table<R>(f: impl FnOnce(&ComboTable) -> R) -> R {
    COMBO_TABLE.with(|cell| {
        let combos = cell.borrow();
        let unmeasured = ComboTable::default();
        f(combos.as_deref().unwrap_or(&unmeasured))
    })
}

#[derive(Debug, Clone)]
struct StoredAiProposal {
    generation: u64,
    contract: AiDecisionContract,
}

#[derive(Default)]
struct AiProposalRegistry {
    generation: u64,
    serial: u64,
    proposals: HashMap<String, StoredAiProposal>,
}

impl AiProposalRegistry {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.proposals.clear();
    }

    fn insert(&mut self, contract: AiDecisionContract) -> String {
        self.serial = self.serial.wrapping_add(1);
        // A newer proposal supersedes this pending player's earlier token, but
        // concurrent decisions (such as simultaneous mulligans) each retain
        // their own bounded capability. There can be at most one live token
        // per semantic owner in this authority generation.
        self.proposals
            .retain(|_, proposal| proposal.contract.semantic_owner != contract.semantic_owner);
        let token = format!(
            "ai-{}-{}-{:016x}",
            self.generation,
            self.serial,
            rand::rng().random::<u64>()
        );
        self.proposals.insert(
            token.clone(),
            StoredAiProposal {
                generation: self.generation,
                contract,
            },
        );
        token
    }

    fn proposal(&self, token: &str) -> Option<&StoredAiProposal> {
        self.proposals
            .get(token)
            .filter(|proposal| proposal.generation == self.generation)
    }
}

fn invalidate_ai_proposals() {
    AI_PROPOSALS.with(|registry| registry.borrow_mut().invalidate());
}

#[cfg(test)]
mod ai_proposal_registry_tests {
    use super::*;

    fn contract() -> AiDecisionContract {
        AiDecisionContract {
            semantic_owner: PlayerId(0),
            authorized_actor: PlayerId(0),
            state_revision: 7,
            candidates: Vec::new(),
        }
    }

    #[test]
    fn invalidation_revokes_every_token_even_when_a_restored_state_reuses_its_revision() {
        let mut registry = AiProposalRegistry::default();
        let token = registry.insert(contract());
        assert!(registry.proposal(&token).is_some());

        // Restore/new-game boundaries advance the live authority generation;
        // the serialized GameState revision is deliberately irrelevant here.
        registry.invalidate();
        assert!(registry.proposal(&token).is_none());
    }

    #[test]
    fn token_is_an_opaque_capability_not_a_reusable_contract_key() {
        let mut registry = AiProposalRegistry::default();
        let first = registry.insert(contract());
        let second = registry.insert(contract());

        assert_ne!(first, second);
        assert!(registry.proposal(&first).is_none());
        assert!(registry.proposal(&second).is_some());
        assert_eq!(registry.proposals.len(), 1);
        assert!(registry.proposal("forged-token").is_none());
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum AiProposalSubmission {
    Applied {
        result: Box<engine::types::game_state::ActionResult>,
    },
    Stale {
        reason: &'static str,
    },
    Rejected {
        rejection: ActionRejection,
    },
}

/// Private WASM boundary outcome for expected engine rejections. Serialization
/// keeps recoverable action failures distinct from raw WASM/runtime errors,
/// which continue to cross this boundary as strings or thrown `JsValue`s.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum ActionOutcome<T> {
    Applied { result: T },
    Rejected { rejection: ActionRejection },
}

fn action_outcome<T: Serialize>(result: Result<T, ActionRejection>) -> JsValue {
    to_js(&match result {
        Ok(result) => ActionOutcome::Applied { result },
        Err(rejection) => ActionOutcome::Rejected { rejection },
    })
}

fn rejected_action_outcome(rejection: ActionRejection) -> JsValue {
    to_js(&ActionOutcome::<()>::Rejected { rejection })
}

/// Set the multiplayer enforcement flag directly.
///
/// Entering multiplayer is *not* done here: the engine claims the flag itself,
/// in the same call that installs the game (`initialize_multiplayer_host_game`,
/// `resume_multiplayer_host_state`), so no client can leave the flag and the
/// game it describes out of step. This entry point serves the release side —
/// `releaseHostSession` clears the flag when a host session ends, so the next
/// local game on a shared worker may undo again.
#[wasm_bindgen]
pub fn set_multiplayer_mode(enabled: bool) {
    MULTIPLAYER_MODE.with(|cell| cell.set(enabled));
}

/// Read the multiplayer enforcement flag. Exposed primarily for tests and
/// adapters that need to defend their own paths (e.g., skip history pushes).
#[wasm_bindgen]
pub fn is_multiplayer_mode() -> bool {
    MULTIPLAYER_MODE.with(|cell| cell.get())
}

/// Stable sentinel prefix for "game state thread-local is None" errors.
/// JS adapter code matches on this prefix to classify the failure as
/// `AdapterErrorCode.STATE_LOST` and trigger transparent rehydrate-and-retry
/// recovery. Keep the prefix exact — it is part of the adapter contract.
const NOT_INITIALIZED_ERR: &str = "NOT_INITIALIZED: Game state not initialized. Call initialize_game or restore_game_state first.";

/// Take the game state out of the Cell, pass it to a closure that may mutate it,
/// then put it back. If the closure panics, the state is lost (None) but subsequent
/// calls won't fail with "RefCell already borrowed".
///
/// Returns a `String` error so `_inner` bodies stay natively callable (see
/// `restore_game_state_inner`); `with_state_mut` is the `JsValue` form.
fn with_installed_state_mut<R>(f: impl FnOnce(&mut GameState) -> R) -> Result<R, String> {
    GAME_STATE.with(|cell| {
        let mut state = cell.take().ok_or_else(|| NOT_INITIALIZED_ERR.to_string())?;
        let result = f(&mut state);
        cell.set(Some(state));
        Ok(result)
    })
}

/// Borrow the game state immutably. Same take/set pattern to avoid RefCell poisoning.
fn with_installed_state<R>(f: impl FnOnce(&GameState) -> R) -> Result<R, String> {
    GAME_STATE.with(|cell| {
        let state = cell.take().ok_or_else(|| NOT_INITIALIZED_ERR.to_string())?;
        let result = f(&state);
        cell.set(Some(state));
        Ok(result)
    })
}

fn with_state_mut<R>(f: impl FnOnce(&mut GameState) -> R) -> Result<R, JsValue> {
    with_installed_state_mut(f).map_err(|error| JsValue::from_str(&error))
}

fn with_state<R>(f: impl FnOnce(&GameState) -> R) -> Result<R, JsValue> {
    with_installed_state(f).map_err(|error| JsValue::from_str(&error))
}

/// Fetch (or lazily build) the per-thread `AiSession` for `state`, reusing the
/// cached session whenever the deck-composition fingerprint is unchanged.
fn ai_session_for(state: &GameState) -> Arc<AiSession> {
    AI_SESSION_CACHE.with(|cell| {
        let mut cache = cell.take();
        let session = cache.get_or_build(state);
        cell.set(cache);
        session
    })
}

/// Resolve the seat whose live prompt owns the requested AI seat's decision.
/// The requested seat keeps its own decision first, then a controlled owner
/// it submits for — else nothing: a seat with no decision must get no
/// proposal, not another seat's (CR 724.5).
///
/// CR 805.5a: on a shared-team priority window every living teammate is
/// entitled — the window parks on the representative, but any member may
/// act — so entitlement is the engine's pending decision bindings, not the
/// narrow acting players (which name only the parked holder). Retaining a
/// non-representative teammate here is what lets an explicitly requested P1
/// keep its own proposal instead of being rebound to P0.
fn ai_semantic_owner(state: &GameState, requested_ai: PlayerId) -> Option<PlayerId> {
    let bindings = engine::game::turn_control::pending_decision_bindings(state);
    // The seat's own decision: it both owns and may submit it.
    if bindings.iter().any(|binding| {
        binding.semantic_owner == requested_ai && binding.authorized_actor == requested_ai
    }) {
        return Some(requested_ai);
    }
    // A controlled owner the requested seat submits for.
    bindings
        .iter()
        .find(|binding| binding.authorized_actor == requested_ai)
        .map(|binding| binding.semantic_owner)
}

/// Mint an opaque proposal only after the engine's current decision contract
/// accepts the selected action.
fn mint_ai_action_proposal(
    state: &GameState,
    semantic_owner: PlayerId,
    contract: AiDecisionContract,
    action: GameAction,
) -> JsValue {
    ai_action_proposal(state, semantic_owner, contract, action)
        .map_or(JsValue::NULL, |proposal| to_js(&proposal))
}

/// The natively callable body of [`mint_ai_action_proposal`].
fn ai_action_proposal(
    state: &GameState,
    semantic_owner: PlayerId,
    contract: AiDecisionContract,
    action: GameAction,
) -> Option<serde_json::Value> {
    if !contract.contains_action(state, &action) {
        return None;
    }
    let actor = contract.authorized_actor;
    let token = issue_ai_proposal_token(contract)?;
    Some(serde_json::json!({
        "token": token,
        "semanticOwner": semantic_owner.0,
        "actor": actor.0,
        "action": action,
    }))
}

/// Register `contract` and return its opaque token, or `None` while a hosted
/// takeback vote is open: no AI seat acts while the table votes, and opening a
/// vote invalidates every token minted before it.
fn issue_ai_proposal_token(contract: AiDecisionContract) -> Option<String> {
    if with_hosted_takeback(|hosted| hosted.ledger.is_pending()) == Some(true) {
        return None;
    }
    Some(AI_PROPOSALS.with(|registry| registry.borrow_mut().insert(contract)))
}

/// Drop the cached session so the next `ai_session_for` rebuilds from scratch.
/// Called whenever the game identity changes (init/clear/resume).
fn clear_ai_session_cache() {
    AI_SESSION_CACHE.with(|cell| {
        let mut cache = cell.take();
        cache.clear();
        cell.set(cache);
    });
    clear_llm_memories();
}

/// Drop what the cached session learned or owes in the replaced game, keeping its deck analysis
/// for the restored one: a pool worker restores before every decision.
fn forget_ai_game_state() {
    AI_SESSION_CACHE.with(|cell| {
        let mut cache = cell.take();
        cache.forget_game_state();
        cell.set(cache);
    });
    clear_llm_memories();
}

/// Forget every seat's LLM decision memory and message thread. Both describe
/// the game that was installed, so they go when a new game is installed or the
/// game is restored. (The next game of a Bo3 replaces the game in place
/// without coming through here; a message thread is bound to its game number,
/// and a decision between games uses none.)
fn clear_llm_memories() {
    LLM_DECISION_MEMORY.with(|cell| cell.borrow_mut().clear());
    LLM_THREAD_MEMORY.with(|cell| cell.borrow_mut().clear());
}

const TAKEBACK_NOT_HOSTED: &str = "Takeback is only available while hosting a multiplayer game";

/// How a takeback vote ended and which call ended it (`None` for an
/// auto-approved request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TakebackNotice {
    resolution: TakebackResolution,
    resolved_by: Option<PlayerId>,
}

/// What a takeback call did, in the shape the server's transport turns into wire messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum TakebackReply {
    /// A vote opened: every seat is told who asked and who votes (server: `TakebackRequested`).
    Requested(TakebackVote),
    /// The response was counted and the vote is still open (server: nothing sent).
    Recorded,
    /// The vote ended; on `Approved` the target is installed and state delivery comes
    /// first (server: `broadcast_takeback_approved`, then `TakebackResolved`).
    Resolved(TakebackNotice),
    /// Refused; only the caller is told (server: `RequestRejected { reason }`).
    Rejected { reason: String },
}

/// `submit_action`'s reply. Without a `takeback` it serializes exactly as
/// `ActionOutcome::Applied`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum SubmittedAction {
    Applied {
        result: Box<ActionResult>,
        #[serde(skip_serializing_if = "Option::is_none")]
        takeback: Option<TakebackNotice>,
    },
    Rejected {
        rejection: ActionRejection,
    },
}

/// The steps after an approved takeback installed its target, the counterpart of
/// server-core's `GameSession::after_takeback_approved`. The ledger has already
/// run `rekey_after_trusted_restore`.
fn after_takeback_approved(state: &mut GameState) {
    // A fresh namespace, as every trusted restore here binds (see its doc).
    bind_interaction_session(state);
    // Keyed by deck fingerprint, which a rollback leaves equal: the cached session
    // holds the discarded branch's caches.
    clear_ai_session_cache();
    // The recording contains the actions the table agreed to undo.
    REPLAY_LOG.with(|cell| cell.set(None));
    // The target's `state_revision` could match a token minted before the rollback.
    invalidate_ai_proposals();
}

/// The notice for a vote that ended, after the post-install steps an approval needs.
fn conclude_takeback(
    state: &mut GameState,
    resolution: TakebackResolution,
    resolved_by: Option<PlayerId>,
) -> TakebackNotice {
    match resolution {
        TakebackResolution::Approved => after_takeback_approved(state),
        TakebackResolution::Declined
        | TakebackResolution::Cancelled
        | TakebackResolution::Withdrawn => {}
    }
    TakebackNotice {
        resolution,
        resolved_by,
    }
}

/// Before a human mutation of a hosted game: refuse it while a vote is open
/// (`action: None` admits no concession), then capture the takeback point.
/// Unhosted engines pay nothing.
fn hosted_capture(
    state: &GameState,
    action: Option<&GameAction>,
) -> Result<Option<TakebackCapture>, ActionRejection> {
    let Some(admitted) = with_hosted_takeback(|hosted| match action {
        Some(action) => hosted.ledger.admit_action(action),
        None => hosted.ledger.refuse_while_pending(),
    }) else {
        return Ok(None);
    };
    admitted?;
    Ok(Some(TakebackLedger::capture(state, action)))
}

/// After a human mutation that `hosted_capture` captured: record it with the
/// ledger, and report the mutation's result with the vote it ended, if any.
fn hosted_record(
    state: &mut GameState,
    actor: PlayerId,
    capture: Option<TakebackCapture>,
    action: &GameAction,
    result: ActionResult,
) -> (ActionResult, Option<TakebackNotice>) {
    let Some(capture) = capture else {
        return (result, None);
    };
    let Some(Some(resolution)) = with_hosted_takeback(|hosted| {
        hosted
            .ledger
            .record_human_action(state, actor, capture, action, &result, &hosted.ai_seats)
    }) else {
        return (result, None);
    };
    let notice = conclude_takeback(state, resolution, Some(actor));
    // An approval restored the target state, which the action's own result does not describe.
    let result = match notice.resolution {
        TakebackResolution::Approved => {
            ActionResult::applied(Vec::new(), state.waiting_for.clone())
        }
        TakebackResolution::Declined
        | TakebackResolution::Cancelled
        | TakebackResolution::Withdrawn => result,
    };
    (result, Some(notice))
}

thread_local! {
    /// Last panic message + location, captured by our panic hook below.
    /// JS reads this via `take_last_panic_message` after a WASM trap so the
    /// "Engine connection lost" modal can show the real cause + offer a
    /// pre-filled bug report instead of asking the user to reload blind.
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Initialize panic hook for better error messages in WASM.
/// Called automatically on first use — safe to call multiple times.
///
/// We install our own hook (composing with `console_error_panic_hook`'s
/// console output) so panics are *both* logged to devtools and captured
/// for later retrieval. With `panic = 'abort'`, the hook runs before the
/// WASM trap, so a thread-local written here is readable from the next JS
/// call into the module.
#[wasm_bindgen(start)]
pub fn init_panic_hook() {
    use std::sync::Once;
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let payload = info.payload();
            let msg = if let Some(s) = payload.downcast_ref::<&'static str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Box<dyn Any> panic payload".to_string()
            };
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown location>".to_string());
            let formatted = format!("panicked at {location}: {msg}");
            // Capture FIRST so the message lands even if the console mirror
            // re-panics (its formatter allocates; an OOM panic could trip it).
            // `try_borrow_mut` keeps a re-entrant write from blowing up — at
            // worst we lose the second panic's text, never the first.
            LAST_PANIC.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    *slot = Some(formatted);
                }
            });
            // Mirror to the browser console with full backtrace + symbol names.
            console_error_panic_hook::hook(info);
        }));
    });
}

/// Drain the last captured panic message (consuming it). Returns `null` when
/// no panic has been observed since the last drain. JS calls this after a
/// thrown `RuntimeError` to decide whether to surface the modal as a real
/// engine crash (with the panic text + report link) or a transient
/// state-loss (the legacy reload prompt).
#[wasm_bindgen]
pub fn take_last_panic_message() -> Option<String> {
    LAST_PANIC.with(|cell| cell.borrow_mut().take())
}

/// Clear the game state without dropping the WASM instance or card database.
///
/// Used by the singleton adapter to reset between game sessions. Any in-flight
/// AI computation that calls `with_state()` after this will return an error
/// immediately rather than running a full search on stale state.
#[wasm_bindgen]
pub fn clear_game_state() {
    install_game_state(None);
    clear_ai_session_cache();
    REPLAY_LOG.with(|cell| cell.set(None));
    invalidate_ai_proposals();
    reset_hand_disclosure();
}

/// Verify WASM integration works.
#[wasm_bindgen]
pub fn ping() -> String {
    "phase-rs engine ready".to_string()
}

/// Create a default 2-player game state.
#[wasm_bindgen]
pub fn create_initial_state() -> JsValue {
    let state = GameState::default();
    to_js(&state)
}

/// Load the card database from the bytes of card-data.json.
/// Must be called before initialize_game to enable name-based deck resolution.
/// The bytes become the database's backing text without a further copy, and each face is
/// typed on its first read. A malformed export throws `Failed to parse card database: …`,
/// naming the offending record's key; the previously loaded database stays installed.
#[wasm_bindgen]
pub fn load_card_database(card_data: Vec<u8>) -> Result<u32, JsValue> {
    install_card_database(card_data).map_err(|message| JsValue::from_str(&message))
}

/// Load `card_data` through the production loader and install it; on failure, return the
/// message the export throws and leave the installed database unchanged.
fn install_card_database(card_data: Vec<u8>) -> Result<u32, String> {
    let db = CardDatabase::from_export_bytes(card_data)
        .map_err(|error| format!("Failed to parse card database: {error}"))?;
    let count = db.card_count() as u32;
    CARD_DB.with(|cell| {
        *cell.borrow_mut() = Some(std::sync::Arc::new(db));
    });
    Ok(count)
}

#[cfg(test)]
mod card_database_bridge_tests {
    use super::*;
    use engine::types::card::CardFace;
    use serde_json::json;

    /// A card-data export: one JSON object of `(key, record)` pairs.
    fn export(records: &[(&str, serde_json::Value)]) -> Vec<u8> {
        let object: serde_json::Map<String, serde_json::Value> = records
            .iter()
            .map(|(key, record)| ((*key).to_string(), record.clone()))
            .collect();
        serde_json::to_vec(&object).unwrap()
    }

    fn face(name: &str) -> serde_json::Value {
        serde_json::to_value(CardFace {
            name: name.to_string(),
            ..CardFace::default()
        })
        .unwrap()
    }

    fn installed_card_count() -> Option<usize> {
        CARD_DB.with(|cell| cell.borrow().as_ref().map(|db| db.card_count()))
    }

    #[test]
    fn the_bridge_installs_a_lazily_typed_database() {
        let count = load_card_database(export(&[("alpha", face("Alpha")), ("beta", face("Beta"))]))
            .expect("a well-formed export loads");

        assert_eq!(count, 2);
        CARD_DB.with(|cell| {
            let installed = cell.borrow();
            let db = installed
                .as_ref()
                .expect("the bridge installs the database");
            assert_eq!(db.card_count(), 2);
            assert_eq!(db.typed_face_count(), 0);
            let alpha = db
                .get_face_by_name("Alpha")
                .expect("Alpha is in the database");
            assert_eq!(alpha.name, "Alpha");
            assert_eq!(db.typed_face_count(), 1);
        });
    }

    #[test]
    fn a_malformed_export_fails_naming_its_key_and_keeps_the_installed_database() {
        assert_eq!(
            install_card_database(export(&[("alpha", face("Alpha"))])),
            Ok(1)
        );

        let message = install_card_database(export(&[
            ("alpha", face("Alpha")),
            ("lightning bolt", json!(5)),
        ]))
        .expect_err("a record that is not a card fails the load");
        assert!(
            message.starts_with(
                "Failed to parse card database: card-data record `lightning bolt` does not deserialize: "
            ),
            "{message}"
        );
        assert_eq!(installed_card_count(), Some(1));

        let message = install_card_database(b"[]".to_vec())
            .expect_err("an export that is not an object of records fails the load");
        assert!(
            message.starts_with(
                "Failed to parse card database: card data is not a JSON object of card records"
            ),
            "{message}"
        );
        assert_eq!(installed_card_count(), Some(1));

        // A byte sequence a `&str` parameter could never carry.
        let mut not_utf8 = export(&[("alpha", face("Alpha"))]);
        let name_at = not_utf8
            .windows(b"Alpha".len())
            .position(|window| window == b"Alpha")
            .expect("the export carries the face name");
        not_utf8.insert(name_at + 1, 0xFF);
        let message =
            install_card_database(not_utf8).expect_err("bytes that are not UTF-8 fail the load");
        assert!(
            message.starts_with("Failed to parse card database: card data is not UTF-8"),
            "{message}"
        );
        assert_eq!(installed_card_count(), Some(1));
    }
}

/// Load the combo table (combo-table.json). Optional: with no table loaded the
/// estimator reports `ComboCoverage::Unmeasured` and no combo floor can fire.
#[wasm_bindgen]
pub fn load_combo_table(json_str: &str) -> Result<u32, JsValue> {
    let table = ComboTable::from_json_str(json_str)
        .map_err(|e| JsValue::from_str(&format!("Failed to parse combo table: {e}")))?;
    let count = u32::try_from(table.len())
        .map_err(|_| JsValue::from_str("Combo table contains more than u32::MAX entries"))?;
    COMBO_TABLE.with(|cell| {
        *cell.borrow_mut() = Some(std::sync::Arc::new(table));
    });
    Ok(count)
}

/// Build the bounded card corpus for parallel AI scoring workers. The live
/// main engine remains the only authority that owns the full card database.
#[wasm_bindgen]
pub fn build_ai_card_subset() -> Result<String, JsValue> {
    let result = CARD_DB.with(|db_cell| {
        let db = db_cell.borrow();
        GAME_STATE.with(|state_cell| {
            let state = state_cell.take();
            // `Option<&Arc<T>>` does not coerce to `Option<&T>` — deref
            // coercion does not reach inside a generic type constructor.
            let result = engine::game::card_subset::build_ai_card_subset_or_full(
                state.as_ref(),
                db.as_deref(),
            );
            state_cell.set(state);
            result
        })
    });
    serde_json::to_string(&result).map_err(|error| JsValue::from_str(&error.to_string()))
}

/// Look up a card face by name from the loaded card database.
/// Returns the serialized `CardFace` (keywords, abilities, triggers, static_abilities,
/// replacements, card_type, oracle_text, etc.) or null if not found.
/// Used by the deck builder to display engine-parsed ability data.
#[wasm_bindgen]
pub fn get_card_face_data(name: &str) -> JsValue {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return JsValue::NULL;
        };
        #[derive(Serialize)]
        struct FaceData<'a> {
            #[serde(flatten)]
            face: &'a engine::types::CardFace,
            round_trip_name: String,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            other_faces: Vec<&'a engine::types::CardFace>,
        }

        match db.get_face_by_name(name) {
            Some(face) => to_js(&FaceData {
                face,
                round_trip_name: engine::game::deck_loading::round_trip_name(db, face),
                other_faces: db.other_faces_of_card(face),
            }),
            None => JsValue::NULL,
        }
    })
}

/// The canonical printed name of each of `names`, index-aligned, `null` where
/// `CardDatabase::canonical_name` has none. Errors if the card database is
/// not loaded.
#[wasm_bindgen(js_name = canonicalCardNames)]
pub fn canonical_card_names(names: JsValue) -> Result<JsValue, JsValue> {
    let names: Vec<String> = serde_wasm_bindgen::from_value(names)
        .map_err(|e| JsValue::from_str(&format!("Invalid card name list: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        let canonical: Vec<Option<String>> =
            names.iter().map(|name| db.canonical_name(name)).collect();
        Ok(to_js(&canonical))
    })
}

/// Search the loaded card database. The engine is the single authority for the
/// rules data search filters on — format legality, set membership, card types,
/// mana value, and colors — so deck-builder search runs here, never as a
/// third-party API call. Returns `{ results, total }` (see `CardSearchResults`),
/// or an error if the database is not loaded or the query is malformed.
#[wasm_bindgen]
pub fn search_cards_js(query: JsValue) -> Result<JsValue, JsValue> {
    let query: CardSearchQuery = serde_wasm_bindgen::from_value(query)
        .map_err(|e| JsValue::from_str(&format!("Invalid search query: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&db.search(&query)))
    })
}

/// Returns the official WotC rulings for a card as a JS array of `{date, text}`
/// objects. Returns an empty array if the card is not found, the database is
/// not loaded, or the card has no rulings (back faces of multi-face cards
/// inherit empty rulings — they're deduped at export time to the front face).
#[wasm_bindgen]
pub fn get_card_rulings(name: &str) -> JsValue {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return to_js(&Vec::<engine::database::mtgjson::Ruling>::new());
        };
        to_js(db.rulings_for(name))
    })
}

/// CR 903.3: Whether the named card can serve as a commander
/// (legendary creature, legendary background, or "can be your commander").
/// Returns false if the card database isn't loaded or the card isn't found.
#[wasm_bindgen]
pub fn is_card_commander_eligible(name: &str) -> bool {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return false;
        };
        db.get_face_by_name(name).is_some_and(is_commander_eligible)
    })
}

/// CR 702.139a: Whether the named card has the Companion keyword ability.
#[wasm_bindgen(js_name = isCardCompanion)]
pub fn is_card_companion(name: &str) -> bool {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return false;
        };
        db.get_face_by_name(name).is_some_and(|face| {
            face.keywords
                .iter()
                .any(|k| matches!(k, engine::types::keywords::Keyword::Companion(_)))
        })
    })
}

/// CR 100.2a / CR 903.5b: The named card's per-card deck-construction copy-limit
/// override, or `null` when the default four-of / singleton limit applies.
/// Serialized as the `DeckCopyLimit` tagged union (`{"type":"Unlimited"}` or
/// `{"type":"UpTo","data":N}`); the frontend must switch on `.type`. The engine
/// is the single authority — the frontend never re-parses Oracle text.
#[wasm_bindgen(js_name = deckCopyLimit)]
pub fn deck_copy_limit(name: &str) -> JsValue {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return JsValue::NULL;
        };
        to_js(&deck_copy_limit_for(db, name))
    })
}

/// CR 100.2a / CR 903.5b: How many copies of the named card a deck built under
/// `format_config` may legally contain across main deck, sideboard, and command
/// zone combined (CR 100.4a). Unlike `deckCopyLimit`, this is the *resolved*
/// ceiling — it already applies the basic-land exemption, the card's printed
/// override, and the format default, so the caller compares a count against it
/// directly.
///
/// `format_config` is a full `FormatConfig` JSON object (as published by
/// `getFormatRegistry`'s `default_config`), not a bare `GameFormat` string: only
/// the config carries the resolved `default_deck_copy_limit` a custom format
/// declares.
///
/// Serialized as the `DeckCopyLimit` tagged union (`{"type":"Unlimited"}` or
/// `{"type":"UpTo","data":N}`); switch on `.type`. Returns `{"type":"Unlimited"}`
/// when the card database isn't loaded, so a not-yet-hydrated frontend never
/// blocks a legal add.
#[wasm_bindgen(js_name = maxDeckCopies)]
pub fn max_deck_copies_for_format(name: &str, format_config: JsValue) -> JsValue {
    let Ok(format_config) = serde_wasm_bindgen::from_value::<FormatConfig>(format_config) else {
        return to_js(&DeckCopyLimit::Unlimited);
    };
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return to_js(&DeckCopyLimit::Unlimited);
        };
        to_js(&max_deck_copies(db, name, &format_config))
    })
}

/// The longest match structure `format` may be played as; the lobby offers Bo3 only when this is Bo3.
#[wasm_bindgen(js_name = bestOfThreeCeilingForFormat)]
pub fn best_of_three_ceiling_for_format(format: JsValue) -> JsValue {
    to_js(&best_of_three_ceiling_or_bo1(
        serde_wasm_bindgen::from_value::<GameFormat>(format).ok(),
    ))
}

/// An undecodable format identifies no format whose ceiling admits Bo3, so it answers Bo1.
fn best_of_three_ceiling_or_bo1(format: Option<GameFormat>) -> MatchType {
    format.map_or(MatchType::Bo1, GameFormat::best_of_three_ceiling)
}

/// Project controls from a counter removal prompt's public bounds and draft amounts.
/// An omitted `min_total` is zero.
#[wasm_bindgen(js_name = amountAssignmentControls)]
pub fn amount_assignment_controls(
    rows: JsValue,
    max_total: Option<u32>,
    min_total: Option<u32>,
) -> Result<JsValue, JsValue> {
    let rows: Vec<(u32, u32)> = serde_wasm_bindgen::from_value(rows)
        .map_err(|error| JsValue::from_str(&error.to_string()))?;
    Ok(to_js(
        &engine::game::interaction::project_amount_assignment_controls(
            &rows,
            min_total.unwrap_or(0),
            max_total,
        ),
    ))
}

/// Who supplies `format`'s deck; the lobby offers a pile choice only for `HostPile`.
#[wasm_bindgen(js_name = deckSupplyForFormat)]
pub fn deck_supply_for_format(format: JsValue) -> JsValue {
    to_js(&deck_supply_or_player_built(
        serde_wasm_bindgen::from_value::<GameFormat>(format).ok(),
    ))
}

/// An undecodable format answers `PlayerBuilt`, so the client asks for a deck.
fn deck_supply_or_player_built(format: Option<GameFormat>) -> DeckSupply {
    format.map_or(DeckSupply::PlayerBuilt, GameFormat::deck_supply)
}

/// Whether the named card can serve as this format's command-zone leader.
/// Reads the engine's MTGJSON-derived `CardFace` leadership fields and
/// format-specific deck-validation predicates.
#[wasm_bindgen(js_name = isCardCommanderEligibleForFormat)]
pub fn is_card_commander_eligible_for_format(name: &str, format: JsValue) -> bool {
    let Ok(format) = serde_wasm_bindgen::from_value::<GameFormat>(format) else {
        return false;
    };
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return false;
        };
        let Some(face) = db.get_face_by_name(name) else {
            return false;
        };
        engine_is_card_commander_eligible_for_format(face, format)
    })
}

/// CR 702.124: Of `candidates`, which can legally pair with `first_commander`
/// as a co-commander? Applies the full partner family (generic Partner, Partner
/// with [Name], Friends Forever, Character Select, Doctor's Companion, Choose a
/// Background) via the engine's single-authority `can_pair_commanders`. The
/// frontend must not re-derive partner-pairing rules — it filters its candidate
/// list through this. Returns an empty array if the database isn't loaded.
///
/// `draft_set_codes` is every set whose draft boosters this deck's draft
/// CONTAINED, as an array — or `null`/`undefined`, which is read as the empty
/// array, i.e. constructed play. CR 903.13f(3)
/// conditions its partner grant on what the DRAFT contained, which is a session
/// property no pair of card names can express — so the caller supplies the set
/// codes and the ENGINE maps them to a grant. The client never learns which
/// sets grant what.
///
/// A LIST rather than one code, because CR 903.13f(3) asks about containment: a
/// mixed draft that opened Commander Masters and other boosters contained
/// Commander Masters, and the grant is in force. The engine takes the union.
///
/// It is a REQUIRED third parameter, and `JsValue` rather than
/// `Vec<String>`, on purpose: that matches this file's existing convention
/// for engine-typed arguments and makes a stale caller a compile error rather
/// than a silent `undefined`.
#[wasm_bindgen(js_name = commanderPartnerCandidates)]
pub fn commander_partner_candidates(
    first_commander: String,
    candidates: JsValue,
    draft_set_codes: JsValue,
) -> Result<JsValue, JsValue> {
    let candidates: Vec<String> = serde_wasm_bindgen::from_value(candidates)
        .map_err(|e| JsValue::from_str(&format!("Invalid candidate list: {e}")))?;
    // `Option`, not a bare `Vec`, so a caller with no draft behind the deck can
    // say so as `null` rather than having to construct an empty array — and so
    // a JS `undefined` degrades to constructed play instead of throwing. This
    // boundary is an in-process call with one typed TS caller, so it does not
    // need `deck_loading::deserialize_draft_set_codes`' legacy single-string
    // arm: no stored or wire payload reaches it.
    let draft_set_codes: Option<Vec<String>> = serde_wasm_bindgen::from_value(draft_set_codes)
        .map_err(|e| JsValue::from_str(&format!("Invalid draft set codes: {e}")))?;
    let draft_set_codes = draft_set_codes.unwrap_or_default();
    // CR 903.13f(3): an empty list means constructed play, which grants nothing.
    let grant = draft_set_concessions_for(draft_set_codes.iter().map(String::as_str)).partner_grant;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Ok(to_js(&Vec::<String>::new()));
        };
        let eligible: Vec<String> = candidates
            .into_iter()
            .filter(|name| can_pair_commanders(db, &first_commander, name, grant))
            .collect();
        Ok(to_js(&eligible))
    })
}

/// Returns the hierarchical parse tree for a card face, with per-item support status.
/// Each `ParsedItem` contains category, label, source_text, supported (bool), details
/// (key-value pairs), and recursive children (sub-abilities, modal modes, costs).
/// Returns null if the card database is not loaded or the card is not found.
#[wasm_bindgen]
pub fn get_card_parse_details(name: &str) -> JsValue {
    use engine::game::coverage::build_parse_details_for_face;

    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return JsValue::NULL;
        };
        match db.get_face_by_name(name) {
            Some(face) => to_js(&build_parse_details_for_face(face)),
            None => JsValue::NULL,
        }
    })
}

/// Classify a deck's archetype (Aggro / Midrange / Control / Combo / Ramp) using
/// `phase_ai::DeckProfile::analyze`. The engine is the single authority for archetype
/// classification — the frontend must not compute this from card lists itself.
///
/// Input: a flat list of card names (duplicates allowed — `resolve_player_deck_list`
/// groups them into DeckEntry counts). Unresolvable names are silently skipped.
/// Output: `{ archetype, confidence: "Pure" | "Hybrid", secondary? }`.
#[wasm_bindgen]
pub fn classify_deck_js(names_js: JsValue) -> Result<JsValue, JsValue> {
    let names: Vec<String> = serde_wasm_bindgen::from_value(names_js)
        .map_err(|e| JsValue::from_str(&format!("Invalid card name list: {e}")))?;

    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        let list = PlayerDeckList {
            main_deck: names,
            sideboard: Vec::new(),
            commander: Vec::new(),
            ..Default::default()
        };
        let payload = with_combo_table(|combos| resolve_player_deck_list(db, combos, &list));
        let profile = DeckProfile::analyze(&payload.main_deck);
        Ok(to_js(&DeckProfileResult::from(&profile)))
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckProfileResult {
    archetype: &'static str,
    confidence: &'static str,
    /// Present only when `confidence == "Hybrid"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    secondary: Option<&'static str>,
}

impl DeckProfileResult {
    fn from(profile: &DeckProfile) -> Self {
        let archetype = archetype_name(profile.archetype);
        match &profile.classification {
            ArchetypeClassification::Pure(_) => Self {
                archetype,
                confidence: "Pure",
                secondary: None,
            },
            ArchetypeClassification::Hybrid { secondary, .. } => Self {
                archetype,
                confidence: "Hybrid",
                secondary: Some(archetype_name(*secondary)),
            },
        }
    }
}

fn archetype_name(a: DeckArchetype) -> &'static str {
    match a {
        DeckArchetype::Aggro => "Aggro",
        DeckArchetype::Midrange => "Midrange",
        DeckArchetype::Control => "Control",
        DeckArchetype::Combo => "Combo",
        DeckArchetype::Ramp => "Ramp",
    }
}

/// CR 100.4a: Returns the sideboard policy stored on a `FormatConfig` as a
/// tagged union: `{"type": "Forbidden"}`, `{"type": "Limited", "data": 15}`,
/// or `{"type": "Unlimited"}`.
///
/// `format_config` is a full `FormatConfig` JSON object (as published by
/// `getFormatRegistry`'s `default_config`), not a bare `GameFormat` string: only
/// the config carries the resolved policy a custom format declares.
///
/// The frontend must exhaustive-switch on `.type` — unit variants (`Forbidden`,
/// `Unlimited`) emit no `data` field under `#[serde(tag, content)]`.
///
/// The engine is the single authority for format sideboard rules; the frontend
/// never hardcodes 15 or any other cap.
#[wasm_bindgen(js_name = sideboardPolicyForFormat)]
pub fn sideboard_policy_for_format(format_config: JsValue) -> Result<JsValue, JsValue> {
    let format_config: FormatConfig = serde_wasm_bindgen::from_value(format_config)
        .map_err(|e| JsValue::from_str(&format!("Invalid FormatConfig: {e}")))?;
    Ok(to_js(&format_config.sideboard_policy))
}

/// Horde Magic pregame seating for a lobby: the roster size, its survivor
/// floor, the seats a hosted lobby reserves as AI, and — given the current
/// layout (`is_ai[i]` is true iff seat `i` is AI-piloted) — the seats the
/// start path would designate as the Horde. `null` for non-Horde formats.
///
/// Stateless: the lobby asks before any game exists. The engine is the
/// single authority for the Horde seating rule; the frontend only renders
/// what this reports.
#[wasm_bindgen(js_name = hordeSeatingForFormat)]
pub fn horde_seating_for_format(
    format_config: JsValue,
    is_ai: JsValue,
) -> Result<JsValue, JsValue> {
    let format_config: FormatConfig = serde_wasm_bindgen::from_value(format_config)
        .map_err(|e| JsValue::from_str(&format!("Invalid FormatConfig: {e}")))?;
    let is_ai: Vec<bool> = serde_wasm_bindgen::from_value(is_ai)
        .map_err(|e| JsValue::from_str(&format!("Invalid AI-seat layout: {e}")))?;
    Ok(to_js(&format_config.horde_seating(&is_ai)))
}

/// Return the authoritative list of user-selectable formats as a typed array.
/// The frontend treats this as the single source of truth for rendering
/// format pickers, badges, and default configs — no hand-maintained mirrors.
#[wasm_bindgen(js_name = getFormatRegistry)]
pub fn get_format_registry() -> JsValue {
    to_js(&GameFormat::registry())
}

/// Return the authoritative list of selectable Horde challenge decks as a typed
/// array. The Horde deck picker renders this directly, so adding a new challenge
/// deck is a single engine-side change — the client never maintains a mirrored
/// deck list. Each entry bundles the deck's `HordeRuleset`, so the client can
/// build the complete `FormatConfig` for the picked deck without a second call.
#[wasm_bindgen(js_name = getChallengeDeckRegistry)]
pub fn get_challenge_deck_registry() -> JsValue {
    to_js(&engine::types::format::ChallengeDeck::registry())
}

/// Evaluate deck compatibility and format legality using the loaded card database.
/// Returns strict Standard/Commander checks, BO3 readiness, and selected-format compatibility.
#[wasm_bindgen]
pub fn evaluate_deck_compatibility_js(request: JsValue) -> Result<JsValue, JsValue> {
    let request: DeckCompatibilityRequest = serde_wasm_bindgen::from_value(request)
        .map_err(|e| JsValue::from_str(&format!("Invalid compatibility request: {e}")))?;

    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        let result = evaluate_deck_compatibility(db, &request);
        Ok(to_js(&result))
    })
}

/// Always-definite deck/format gate for callers that ENFORCE rather than hint.
///
/// Returns `{ compatible: boolean, reasons: string[] }` — never a tri-state.
/// Backed by `evaluate_deck_format_gate`, a thin wrapper over the same
/// authoritative `validate_deck_for_format` the real game-creation boundary
/// runs, so a host's admission decision cannot disagree with the engine's own.
///
/// Its callers are the P2P host's per-guest deck check (`validateGuestDeck` in
/// `client/src/adapter/p2p-adapter.ts`), which kicks a guest whose deck is
/// illegal for the room's format, the draft match deck check (`evaluateLimitedDeck`
/// in `client/src/stores/draftStore.ts`), and the imported-deck launch format
/// choice (`chooseLaunchFormat` in `client/src/services/deckImport.ts`).
/// UI-hint callers must keep using `evaluate_deck_compatibility_js`: that one
/// deliberately answers "no opinion" (`selected_format_compatible: null`) for
/// a Custom format — every request crossing this WASM boundary carries only a
/// bare `GameFormat` tag (Wire-Inertness Invariant,
/// `types::format::SelectedFormat`), which can never resolve real rules even
/// though Phase 1d wired a real evaluator
/// (`evaluate_custom_format`) for a trusted, already-`Resolved` config — which
/// is the honest answer for a legality chip and an unacceptable one for a kick.
#[wasm_bindgen(js_name = evaluateDeckFormatGate)]
pub fn evaluate_deck_format_gate_js(request: JsValue) -> Result<JsValue, JsValue> {
    let request: DeckCompatibilityRequest = serde_wasm_bindgen::from_value(request)
        .map_err(|e| JsValue::from_str(&format!("Invalid compatibility request: {e}")))?;

    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&evaluate_deck_format_gate(db, &request)))
    })
}

/// Decode a guest seat's pattern and color using the shared deck codec.
/// Unsupported or malformed cosmetic payloads decode to null.
#[wasm_bindgen(js_name = decodeDeckSleeve)]
pub fn decode_deck_sleeve_js(sleeve: JsValue) -> Result<JsValue, JsValue> {
    let sleeve = engine::types::sleeve::deserialize_optional(
        serde_wasm_bindgen::Deserializer::from(sleeve),
    )?;
    Ok(to_js(&sleeve))
}

/// Resource bounds on one deck list's printings sidecar, for the P2P host's guest
/// admission (`handleNewGuest` in `client/src/adapter/p2p-adapter.ts`). Takes the
/// guest deck's `printings` value as received. Decodes it with the one sidecar decoder
/// (which refuses more than `MAX_DECK_PRINTING_ENTRIES` elements of any shape) and applies
/// `validate_deck_printings_bounds`; throws the reason on abuse. Needs no card database.
#[wasm_bindgen(js_name = checkDeckPrintingsBounds)]
pub fn check_deck_printings_bounds_js(printings: JsValue) -> Result<(), JsValue> {
    check_printings_bounds(serde_wasm_bindgen::Deserializer::from(printings)).map_err(|e| match e {
        // The decoder's own error is already a JS `Error` whose `.message` is the bare
        // reason; its `Display` would prefix "Error: " (`String(error)`).
        PrintingsRefusal::Decode(e) => JsValue::from(e),
        PrintingsRefusal::Bounds(reason) => JsValue::from_str(&reason),
    })
}

#[wasm_bindgen(js_name = resolveDeckPrintingFinishes)]
pub fn resolve_deck_printing_finishes_js(inputs: JsValue) -> Result<JsValue, JsValue> {
    let inputs: Vec<FinishResolutionInput> = serde_wasm_bindgen::from_value(inputs)?;
    Ok(to_js(
        &inputs
            .iter()
            .map(FinishResolutionInput::resolve)
            .collect::<Vec<_>>(),
    ))
}

#[wasm_bindgen(js_name = admitDeckPrintings)]
pub fn admit_deck_printings_js(printings: JsValue) -> Result<JsValue, JsValue> {
    let mut rows = deserialize_deck_printings(serde_wasm_bindgen::Deserializer::from(printings))?;
    validate_deck_printings_bounds("printings", &rows)
        .map_err(|reason| JsValue::from_str(&reason))?;
    admit_validated_deck_printings(&mut rows);
    Ok(to_js(&rows))
}

/// Why `check_printings_bounds` refused a guest deck's `printings` value.
#[derive(Debug)]
enum PrintingsRefusal<E> {
    /// The sidecar decoder refused it (the entry cap).
    Decode(E),
    /// `validate_deck_printings_bounds` refused it (the byte caps).
    Bounds(String),
}

impl<E: std::fmt::Display> std::fmt::Display for PrintingsRefusal<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(e) => e.fmt(f),
            Self::Bounds(reason) => f.write_str(reason),
        }
    }
}

/// The P2P admission half of D8: decodes a guest deck's `printings` value with the one
/// sidecar decoder (the entry cap) and applies `validate_deck_printings_bounds` (the byte
/// caps). Native-testable body of `checkDeckPrintingsBounds`; the two refusal sources stay
/// distinct so the export can surface each in its native JS form.
fn check_printings_bounds<'de, D: serde::Deserializer<'de>>(
    printings: D,
) -> Result<(), PrintingsRefusal<D::Error>> {
    let printings = deserialize_deck_printings(printings).map_err(PrintingsRefusal::Decode)?;
    validate_deck_printings_bounds("printings", &printings).map_err(PrintingsRefusal::Bounds)
}

/// Axis A: capture a lobby's live, fully-resolved `FormatConfig` as a saved
/// custom-format DEFINITION (`CustomFormatDef`), which the client persists
/// locally. Never produces an active config — `formatConfigForCustomRules`
/// below is the reverse direction, applied when a player later selects a saved
/// definition.
///
/// Fallible, and the engine's own rejection message is surfaced verbatim: a
/// format whose `deck_loading.rs` behavior grants an auxiliary deck or
/// component keyed on the literal format (Planechase's shared planar deck,
/// Archenemy's scheme deck, Momir's game-start emblem) has no representation in
/// `StructuralRules` and would be silently lost, as would an already-`Custom`
/// source's own legality rules. An empty name is rejected too. The frontend
/// must not re-derive any of these conditions — it displays what the engine
/// says.
#[wasm_bindgen(js_name = customFormatFromLobbyConfig)]
pub fn custom_format_from_lobby_config(
    name: String,
    format_config: JsValue,
) -> Result<JsValue, JsValue> {
    let format_config: FormatConfig = serde_wasm_bindgen::from_value(format_config)
        .map_err(|e| JsValue::from_str(&format!("Invalid FormatConfig: {e}")))?;
    let def = CustomFormatDef::from_lobby_config(name, &format_config)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(to_js(&def))
}

/// The single authoritative `CustomFormatRules -> FormatConfig` resolver,
/// exposed for the lobby's "select a saved custom format" action.
/// `FormatConfig::for_custom_rules` itself is total and infallible: a
/// `CustomFormatRules` carries every structural field the config needs, so
/// there is no unresolvable input. This wrapper is fallible anyway — beyond
/// deserializing the JS payload, it also bounds the resolved config's
/// `starting_life` (CR 704.5a / CR 810.8c playability floor, and the engine's
/// `MAX_STARTING_LIFE` overflow-safety ceiling) via
/// `validate_starting_life_bounds`. `custom_rules` is user-editable
/// localStorage data, so this bound fails early with a readable lobby-level
/// message rather than a raw `FormatConfig::deserialize` error at game
/// start. It is defense in depth, not the sole check: `FormatConfig`'s own
/// `Deserialize` (see below) remains the closing gate regardless.
///
/// The frontend must call this rather than assembling a `FormatConfig` from the
/// saved rules itself. `FormatConfig`'s own `Deserialize` re-derives the config
/// with this exact function and demands equality, so any hand-built config
/// would be rejected at the next boundary it crossed.
#[wasm_bindgen(js_name = formatConfigForCustomRules)]
pub fn format_config_for_custom_rules(custom_rules: JsValue) -> Result<JsValue, JsValue> {
    let rules: CustomFormatRules = serde_wasm_bindgen::from_value(custom_rules)
        .map_err(|e| JsValue::from_str(&format!("Invalid CustomFormatRules: {e}")))?;
    let config =
        resolve_and_validate_custom_format_config(&rules).map_err(|e| JsValue::from_str(&e))?;
    Ok(to_js(&config))
}

/// The fallible resolve step behind [`format_config_for_custom_rules`],
/// extracted so it is reachable from a native `#[cfg(test)]` module: the
/// `#[wasm_bindgen]` shell above serializes through `to_js`, which panics
/// outside a wasm32 runtime (see `validate_deck_list_seats`'s own note on the
/// same constraint).
fn resolve_and_validate_custom_format_config(
    rules: &CustomFormatRules,
) -> Result<FormatConfig, String> {
    let config = FormatConfig::for_custom_rules(rules);
    validate_starting_life_bounds(&config)?;
    Ok(config)
}

/// Returns the engine-authored Oathbreaker signature-spell selection policy.
#[wasm_bindgen(js_name = signatureSpellSelectionPolicy)]
pub fn signature_spell_selection_policy_js(request: JsValue) -> Result<JsValue, JsValue> {
    let request: DeckCompatibilityRequest = serde_wasm_bindgen::from_value(request)
        .map_err(|e| JsValue::from_str(&format!("Invalid compatibility request: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&signature_spell_selection_policy(db, &request)))
    })
}

/// Returns available commander candidates in deck order.
#[wasm_bindgen(js_name = commanderCandidates)]
pub fn commander_candidates_js(request: JsValue, composition: JsValue) -> Result<JsValue, JsValue> {
    let request: DeckCompatibilityRequest = serde_wasm_bindgen::from_value(request)
        .map_err(|e| JsValue::from_str(&format!("Invalid compatibility request: {e}")))?;
    let composition: CommanderDeckComposition = serde_wasm_bindgen::from_value(composition)
        .map_err(|e| JsValue::from_str(&format!("Invalid commander deck composition: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&commander_candidates(db, &request, composition)))
    })
}

/// Infers a commander from counted main-deck rows.
#[wasm_bindgen(js_name = inferCommander)]
pub fn infer_commander_js(
    main: JsValue,
    selected_format: Option<String>,
) -> Result<JsValue, JsValue> {
    let main: Vec<CommanderInferenceRow> = serde_wasm_bindgen::from_value(main)
        .map_err(|e| JsValue::from_str(&format!("Invalid commander inference request: {e}")))?;
    let selected_format = selected_format
        .map(|tag| tag.parse::<GameFormat>())
        .transpose()
        .map_err(|e| JsValue::from_str(&format!("Invalid commander inference request: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&infer_commander(db, &main, selected_format)))
    })
}

/// Returns legal Commander-family companion candidates from the main deck.
#[wasm_bindgen(js_name = companionCandidates)]
pub fn companion_candidates_js(request: JsValue) -> Result<JsValue, JsValue> {
    let request: DeckCompatibilityRequest = serde_wasm_bindgen::from_value(request)
        .map_err(|e| JsValue::from_str(&format!("Invalid compatibility request: {e}")))?;
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err(JsValue::from_str(
                "Card database not loaded. Call load_card_database first.",
            ));
        };
        Ok(to_js(&companion_candidates(db, &request)))
    })
}

/// Estimates a Commander deck's bracket and reconciles an optional declared
/// tier without touching `GAME_STATE`. Reads `CARD_DB` for bracket signals.
/// Returns `null` (via serde) when the deck has no commander or the card
/// database is not loaded.
#[wasm_bindgen]
pub fn estimate_bracket_for_deck(request_js: JsValue) -> Result<JsValue, JsError> {
    let request: BracketEstimateRequest = serde_wasm_bindgen::from_value(request_js)
        .map_err(|e| JsError::new(&format!("invalid bracket estimate request: {e}")))?;
    let result = estimate_bracket_inner(&request);
    Ok(to_js(&result))
}

/// Pure helper, exposed for native-side tests. Reads the card and combo table
/// thread-locals.
fn estimate_bracket_inner(request: &BracketEstimateRequest) -> Option<BracketEstimate> {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let db = db.as_ref()?;
        with_combo_table(|combos| estimate_bracket_for_request(request, db, combos))
    })
}

const COMMANDER_BRACKET_TIERS: [engine::game::bracket_estimate::CommanderBracketTier; 5] = [
    engine::game::bracket_estimate::CommanderBracketTier::Exhibition,
    engine::game::bracket_estimate::CommanderBracketTier::Core,
    engine::game::bracket_estimate::CommanderBracketTier::Upgraded,
    engine::game::bracket_estimate::CommanderBracketTier::Optimized,
    engine::game::bracket_estimate::CommanderBracketTier::Cedh,
];

fn commander_bracket_tier_key(
    tier: engine::game::bracket_estimate::CommanderBracketTier,
) -> &'static str {
    use engine::game::bracket_estimate::CommanderBracketTier;

    match tier {
        CommanderBracketTier::Exhibition => "exhibition",
        CommanderBracketTier::Core => "core",
        CommanderBracketTier::Upgraded => "upgraded",
        CommanderBracketTier::Optimized => "optimized",
        CommanderBracketTier::Cedh => "cedh",
    }
}

fn bracket_difficulty_table() -> BTreeMap<&'static str, AiDifficulty> {
    COMMANDER_BRACKET_TIERS
        .into_iter()
        .map(|tier| {
            (
                commander_bracket_tier_key(tier),
                AiDifficulty::for_bracket(tier),
            )
        })
        .collect()
}

/// Returns the engine-authored default AI rung for every Commander bracket.
#[wasm_bindgen(js_name = getBracketDifficultyTable)]
pub fn get_bracket_difficulty_table() -> Result<JsValue, JsError> {
    Ok(to_js(&bracket_difficulty_table()))
}

/// WASM request DTO. JavaScript numbers exactly represent integers only through
/// 2^53 - 1; callers must keep `seed` in that exact-integer range. The bridge
/// follows the existing game-initialization convention and converts with
/// `as u64` at the transport boundary.
#[derive(Debug, Deserialize)]
struct PodSelectionRequestDto {
    allowed: TierSet,
    prefer: Option<engine::game::bracket_estimate::CommanderBracketTier>,
    enforcement: TierEnforcement,
    seats: u8,
    constraints: Vec<PodConstraint>,
    coverage_floor_pct: u8,
    archetype: Option<DeckArchetype>,
    seed: f64,
    #[serde(default)]
    occupied: Vec<PodSeatOccupant>,
}

impl From<PodSelectionRequestDto> for PodSelectionRequest {
    fn from(request: PodSelectionRequestDto) -> Self {
        PodSelectionRequest::new(
            request.allowed,
            request.prefer,
            request.enforcement,
            request.seats,
            request.constraints,
            request.coverage_floor_pct,
            request.archetype,
            request.seed as u64,
        )
        .with_occupied(request.occupied)
    }
}

/// Typed result sum returned by `selectAiPod`: success serializes as
/// `{ "ok": PodAssignment }`, while selection failures serialize as
/// `{ "err": PodSelectionError }`. A missing card database returns `null`.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SelectAiPodResult {
    Ok(PodAssignment),
    Err(PodSelectionError),
}

#[wasm_bindgen(js_name = selectAiPod)]
pub fn select_ai_pod(candidates_js: JsValue, request_js: JsValue) -> Result<JsValue, JsError> {
    let candidates: Vec<AiDeckCandidate> = serde_wasm_bindgen::from_value(candidates_js)
        .map_err(|error| JsError::new(&format!("invalid AI pod candidates: {error}")))?;
    let request: PodSelectionRequestDto = serde_wasm_bindgen::from_value(request_js)
        .map_err(|error| JsError::new(&format!("invalid AI pod request: {error}")))?;
    Ok(to_js(&select_ai_pod_inner(&candidates, &request.into())))
}

fn select_ai_pod_inner(
    candidates: &[AiDeckCandidate],
    request: &PodSelectionRequest,
) -> Option<SelectAiPodResult> {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let db = db.as_ref()?;
        Some(match select_pod(candidates, request, db) {
            Ok(assignment) => SelectAiPodResult::Ok(assignment),
            Err(error) => SelectAiPodResult::Err(error),
        })
    })
}

/// Structural deck signals. Pure and stateless; reads `CARD_DB` without
/// touching `GAME_STATE`. Returns `null` (via serde) when the deck has no
/// commander or the card database is not loaded.
#[wasm_bindgen]
pub fn deck_signals_for_deck(deck_js: JsValue) -> Result<JsValue, JsError> {
    let deck: PlayerDeckList = serde_wasm_bindgen::from_value(deck_js)
        .map_err(|e| JsError::new(&format!("invalid deck: {e}")))?;
    let result = deck_signals_inner(&deck);
    Ok(to_js(&result))
}

/// Pure helper for native-side tests. Reads the `CARD_DB` thread-local.
fn deck_signals_inner(deck: &PlayerDeckList) -> Option<DeckSignals> {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let db = db.as_ref()?;
        deck_signals(deck, db)
    })
}

#[cfg(test)]
mod ai_pod_export_tests {
    use super::*;
    use engine::game::bracket_estimate::CommanderBracketTier;
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType, Supertype};
    use engine::types::mana::ManaColor;
    use phase_ai::pod_selection::{PodConstraint, SeatAttribute};

    fn synthetic_db() -> CardDatabase {
        let faces = [
            ("White Commander", ManaColor::White),
            ("Blue Commander", ManaColor::Blue),
            ("Black Commander", ManaColor::Black),
        ];
        let entries = faces
            .into_iter()
            .map(|(name, color)| {
                let face = CardFace {
                    name: name.to_string(),
                    card_type: CardType {
                        supertypes: vec![Supertype::Legendary],
                        core_types: vec![CoreType::Creature],
                        subtypes: Vec::new(),
                    },
                    color_identity: vec![color],
                    ..CardFace::default()
                };
                (name.to_lowercase(), serde_json::to_value(face).unwrap())
            })
            .collect::<BTreeMap<_, _>>();
        CardDatabase::from_json_str(&serde_json::to_string(&entries).unwrap()).unwrap()
    }

    #[test]
    fn get_bracket_difficulty_table_lists_every_tier() {
        let table = bracket_difficulty_table();
        assert_eq!(COMMANDER_BRACKET_TIERS.len(), 5);
        assert_eq!(table.len(), COMMANDER_BRACKET_TIERS.len());
        assert_eq!(table["exhibition"], AiDifficulty::Easy);
        assert_eq!(table["core"], AiDifficulty::Medium);
        assert_eq!(table["upgraded"], AiDifficulty::Hard);
        assert_eq!(table["optimized"], AiDifficulty::VeryHard);
        assert_eq!(table["cedh"], AiDifficulty::CEDH);
        for tier in COMMANDER_BRACKET_TIERS {
            let key = match tier {
                CommanderBracketTier::Exhibition => "exhibition",
                CommanderBracketTier::Core => "core",
                CommanderBracketTier::Upgraded => "upgraded",
                CommanderBracketTier::Optimized => "optimized",
                CommanderBracketTier::Cedh => "cedh",
            };
            assert!(table.contains_key(key));
        }
    }

    #[test]
    fn select_ai_pod_inner_returns_a_pod_over_a_synthetic_db() {
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(synthetic_db())));
        let candidates = ["White Commander", "Blue Commander", "Black Commander"]
            .into_iter()
            .enumerate()
            .map(|(index, commander)| AiDeckCandidate {
                id: format!("deck-{index}"),
                commander: vec![commander.to_string()],
                label: None,
                coverage_pct: None,
                archetype: None,
            })
            .collect::<Vec<_>>();
        let request = PodSelectionRequest::new(
            TierSet::default(),
            None,
            TierEnforcement::Advisory,
            2,
            vec![
                PodConstraint::Distinct(SeatAttribute::Deck),
                PodConstraint::Distinct(SeatAttribute::Commander),
                PodConstraint::Distinct(SeatAttribute::ColorIdentity),
            ],
            0,
            None,
            61_11,
        );

        let Some(SelectAiPodResult::Ok(assignment)) = select_ai_pod_inner(&candidates, &request)
        else {
            panic!("synthetic candidates should produce a pod")
        };
        assert_eq!(assignment.seats.len(), 2);
        assert_ne!(
            assignment.seats[0].candidate_id,
            assignment.seats[1].candidate_id
        );

        CARD_DB.with(|cell| *cell.borrow_mut() = None);
    }
}

/// Which client-side session is installing this game. Selects the
/// debug-permission posture and whether the multiplayer flag is claimed in the
/// same call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InitSessionKind {
    Local,
    MultiplayerHost,
}

impl InitSessionKind {
    fn is_host(self) -> bool {
        matches!(self, Self::MultiplayerHost)
    }
}

/// Is a game installed in this engine right now?
///
/// `GAME_STATE` is a `Cell<Option<GameState>>` for panic-resilience (see the
/// thread-local's own doc) and `GameState` is not `Copy`, so take-peek-set is
/// the only way to read it.
fn game_state_present() -> bool {
    GAME_STATE.with(|cell| {
        let state = cell.take();
        let present = state.is_some();
        cell.set(state);
        present
    })
}

/// May a session of `kind` install a game into this engine right now?
///
/// Pure over the two thread-locals and free of `JsValue`, so it runs in the
/// native test suite.
fn init_guard(kind: InitSessionKind) -> Result<(), &'static str> {
    match kind {
        // On a memory-constrained device the P2P host shares the tab's single
        // engine worker with local play, so an unguarded local initialize would
        // silently destroy the hosted game. Mirrors `restore_game_state`'s
        // refusal on the same flag.
        InitSessionKind::Local if is_multiplayer_mode() => {
            Err("a multiplayer host session owns this engine")
        }
        // The other direction: refuse rather than overwrite a resident local
        // game.
        kind if kind.is_host() && game_state_present() => Err("engine already holds a game"),
        // A local game may always replace another local game — that is how a
        // rematch starts, and nothing clears `GAME_STATE` in between.
        _ => Ok(()),
    }
}

/// Claim the engine for `kind`. Called immediately after the state install so
/// the flag and the game it describes are set in one uninterruptible step.
fn claim_engine_for(kind: InitSessionKind) {
    if kind.is_host() {
        MULTIPLAYER_MODE.with(|cell| cell.set(true));
    }
}

/// Envelope for an `init_guard` refusal. Carries the typed `engine_occupied`
/// discriminator — like `cedh_bracket_violation` below — so the adapter raises
/// a dedicated error instead of matching on a raw string substring.
fn occupied_refusal(reason: &str) -> JsValue {
    to_js(&serde_json::json!({
        "error": true,
        "engine_occupied": true,
        "reasons": [reason],
    }))
}

/// Initialize a new game for local (single-player / AI) play.
/// Accepts deck_data as a DeckList (name-only) or null/undefined for empty libraries.
/// format_config_js: optional FormatConfig JSON — defaults to Standard if null/undefined.
/// match_config_js: optional MatchConfig JSON — defaults to BO1 if null/undefined; an
/// undecodable one is refused with `{error, reasons}`.
/// player_count: number of players — defaults to 2 if not provided.
/// first_player: 0 = human plays first (CR 103.1), 1 = opponent plays first, None = random.
/// Names are resolved against the card database loaded via load_card_database().
/// Returns the initial ActionResult (events + waiting_for).
///
/// Refuses with an `engine_occupied` envelope when a multiplayer host session
/// holds this engine — on a memory-constrained device that host shares this
/// very worker, and overwriting its game would destroy the authoritative state
/// its guests are playing against.
#[wasm_bindgen]
pub fn initialize_game(
    deck_data: JsValue,
    seed: Option<f64>,
    format_config_js: JsValue,
    match_config_js: JsValue,
    player_count: Option<u8>,
    first_player: Option<u8>,
) -> JsValue {
    if let Err(reason) = init_guard(InitSessionKind::Local) {
        return occupied_refusal(reason);
    }
    initialize_game_impl(
        deck_data,
        seed,
        format_config_js,
        match_config_js,
        player_count,
        first_player,
        None,
        InitSessionKind::Local,
    )
}

#[derive(Deserialize)]
struct DraftMatchOptions {
    session_min_deck_size: Option<u32>,
    accepted_registrations: Option<Vec<Option<AcceptedLimitedRegistration>>>,
}

#[wasm_bindgen(typescript_custom_section)]
const DRAFT_MATCH_OPTIONS_TS: &str = r#"
export interface DraftMatchOptions {
    session_min_deck_size?: number;
    accepted_registrations?: ReadonlyArray<unknown> | null;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DraftMatchOptions")]
    pub type DraftMatchOptionsJs;
}

/// Initialize the match of an ACCEPTED draft (CR 100.2b): the only entry that
/// confers a draft session's minimum deck size on a Limited or Commander Draft game. The generic
/// initializers take no minimum at all, so an ordinary launch cannot grant
/// itself the session's deck-size authority; the declared format config must
/// still validate as an ordinary game, and `FormatConfig::
/// with_draft_session_minimum` admits Limited and Commander Draft only.
#[wasm_bindgen]
pub fn initialize_draft_match_game(
    deck_data: JsValue,
    seed: Option<f64>,
    format_config_js: JsValue,
    match_config_js: JsValue,
    player_count: Option<u8>,
    first_player: Option<u8>,
    options: DraftMatchOptionsJs,
) -> JsValue {
    if let Err(reason) = init_guard(InitSessionKind::Local) {
        return occupied_refusal(reason);
    }
    initialize_game_impl(
        deck_data,
        seed,
        format_config_js,
        match_config_js,
        player_count,
        first_player,
        Some(options),
        InitSessionKind::Local,
    )
}

/// Initialize a new game *and* claim this engine for a multiplayer host
/// session, in one call.
///
/// Same parameters and same return envelope as `initialize_game`. The P2P host
/// uses this instead, for two reasons that only a single call can satisfy:
///
/// 1. **Refuses an occupied engine.** A hosted game must never start on top of
///    a live local game. A client-side probe followed by an install is two
///    round-trips with a window between them; this guard runs inside the same
///    synchronous worker task as the install, so nothing can interleave.
/// 2. **Atomic multiplayer-flag claim.** The flag is set on the line after the
///    state install (see `claim_engine_for`), so there is no window where a
///    stray `restore_game_state` (undo) would be accepted, and no window where
///    a failed init leaves the flag set on an engine it never took. Mirrors
///    `resume_multiplayer_host_state`, the resume-side sibling of this call.
///
/// The last argument remains positional for older clients. All ordinary host
/// starts admit fresh deck printings regardless of its value.
#[wasm_bindgen]
pub fn initialize_multiplayer_host_game(
    deck_data: JsValue,
    seed: Option<f64>,
    format_config_js: JsValue,
    match_config_js: JsValue,
    player_count: Option<u8>,
    first_player: Option<u8>,
    _retained_deck_printings: Option<bool>,
) -> JsValue {
    if let Err(reason) = init_guard(InitSessionKind::MultiplayerHost) {
        return occupied_refusal(reason);
    }
    initialize_game_impl(
        deck_data,
        seed,
        format_config_js,
        match_config_js,
        player_count,
        first_player,
        None,
        InitSessionKind::MultiplayerHost,
    )
}

/// The multiplayer-host sibling of [`initialize_draft_match_game`]: starts an
/// accepted draft's P2P match and claims the engine for the host session in the
/// same call.
#[wasm_bindgen]
pub fn initialize_draft_match_host_game(
    deck_data: JsValue,
    seed: Option<f64>,
    format_config_js: JsValue,
    match_config_js: JsValue,
    player_count: Option<u8>,
    first_player: Option<u8>,
    options: DraftMatchOptionsJs,
) -> JsValue {
    if let Err(reason) = init_guard(InitSessionKind::MultiplayerHost) {
        return occupied_refusal(reason);
    }
    initialize_game_impl(
        deck_data,
        seed,
        format_config_js,
        match_config_js,
        player_count,
        first_player,
        Some(options),
        InitSessionKind::MultiplayerHost,
    )
}

/// Every seat of a `DeckList` with the label its refusal reasons carry: the local
/// player, the AI opponent, then each further AI player.
fn labelled_seats(deck_list: &DeckList) -> impl Iterator<Item = (String, &PlayerDeckList)> {
    [
        ("Player".to_string(), &deck_list.player),
        ("AI opponent".to_string(), &deck_list.opponent),
    ]
    .into_iter()
    .chain(
        deck_list
            .ai_decks
            .iter()
            .enumerate()
            .map(|(idx, deck)| (format!("AI player {}", idx + 2), deck)),
    )
}

/// The WASM initialize half of the printings sidecar's resource bound (A3/D8):
/// applies the engine's single `validate_deck_printings_bounds` to every seat's
/// sidecar, returning `Some(reasons)` at the first refusal and `None` when every
/// seat is in bounds. Native-testable for the same reason as `validate_deck_list_seats`.
fn deck_list_printings_violations(deck_list: &DeckList) -> Option<Vec<String>> {
    labelled_seats(deck_list).find_map(|(seat, deck)| {
        validate_deck_printings_bounds("printings", &deck.printings)
            .err()
            .map(|reason| vec![format!("{seat} deck: {reason}")])
    })
}

/// Validate every seat's deck in a `DeckList` against the selected format,
/// returning `Some(reasons)` at the first refusal and `None` when every seat
/// passes. Each reason is labelled with the seat it came from, because the
/// caller returns them in a JS error envelope.
///
/// Extracted out of `initialize_game_impl`'s `CARD_DB` closure so it can be
/// driven from a native `#[cfg(test)]` module — the shells around it take
/// `JsValue`s and return through `to_js`, which calls the real `JSON.parse`
/// binding and panics outside a wasm32 runtime (see the note at the
/// `ai_scoring_rng_bridge_tests` module).
fn validate_deck_list_seats(
    db: &CardDatabase,
    deck_list: &DeckList,
    format_config: &FormatConfig,
    match_type: Option<MatchType>,
    player_count: usize,
) -> Option<Vec<String>> {
    // Horde seats receive the engine-supplied challenge library and only
    // check submitted supplementary decks. Survivors use the regular format gate.
    let horde_seats = format_config.horde_designated_seats();
    for (seat_idx, (seat, deck)) in labelled_seats(deck_list).enumerate() {
        let validation = if horde_seats.contains(&PlayerId(seat_idx as u8)) {
            validate_supplied_horde_seat_supplementary_decks(
                &deck.attraction_deck,
                &deck.contraption_deck,
                &deck.sticker_sheets,
            )
        } else {
            validate_player_deck_for_format(
                db,
                deck.clone(),
                &deck_list.draft_set_codes,
                format_config,
                match_type,
                player_count,
            )
        };
        if let Err(reasons) = validation {
            return Some(
                reasons
                    .into_iter()
                    .map(|reason| format!("{seat} deck: {reason}"))
                    .collect(),
            );
        }
    }
    None
}

/// Shared body of both initialize entry points. The guard lives in the shells
/// (they are where `JsValue` envelopes are produced); this function assumes it
/// has already passed and installs unconditionally.
// The wasm-bindgen shells pass their JS parameters through unchanged.
#[allow(clippy::too_many_arguments)]
fn initialize_game_impl(
    deck_data: JsValue,
    seed: Option<f64>,
    format_config_js: JsValue,
    match_config_js: JsValue,
    player_count: Option<u8>,
    first_player: Option<u8>,
    draft_options: Option<DraftMatchOptionsJs>,
    kind: InitSessionKind,
) -> JsValue {
    let deck_data = (!deck_data.is_null() && !deck_data.is_undefined()).then(|| {
        serde_wasm_bindgen::from_value::<DeckList>(deck_data).map_err(|error| error.to_string())
    });
    let format_config =
        (!format_config_js.is_null() && !format_config_js.is_undefined()).then(|| {
            serde_wasm_bindgen::from_value::<serde_json::Value>(format_config_js)
                .map_err(|error| error.to_string())
        });
    let match_config = match initialize_match_config(
        (!match_config_js.is_null() && !match_config_js.is_undefined()).then(|| {
            serde_wasm_bindgen::from_value::<MatchConfig>(match_config_js)
                .map_err(|error| error.to_string())
        }),
    ) {
        Ok(config) => config,
        Err(error) => return to_js(&error),
    };
    let (draft_session_min_deck_size, accepted_registrations) = match draft_options {
        Some(options) => {
            let decoded = serde_wasm_bindgen::from_value::<DraftMatchOptions>(options.into())
                .map_err(|error| error.to_string());
            let options = match parse_initialize_config(decoded, "Draft match options") {
                Ok(options) => options,
                Err(error) => return to_js(&error),
            };
            (
                options.session_min_deck_size,
                options.accepted_registrations.map(Ok),
            )
        }
        None => (None, None),
    };
    match initialize_game_inner(
        deck_data,
        seed.map(|s| s as u64).unwrap_or(42),
        format_config,
        match_config,
        player_count.unwrap_or(2),
        first_player,
        draft_session_min_deck_size,
        accepted_registrations,
        kind,
    ) {
        Ok(result) => to_js(&result),
        Err(error) => to_js(&error),
    }
}

/// Natively callable body of `initialize_game_impl`, after the
/// `restore_game_state_inner` precedent.
// Receives the draft session minimum and accepted registrations separately after WASM option decoding.
#[allow(clippy::too_many_arguments)]
fn initialize_game_inner(
    deck_data: Option<Result<DeckList, String>>,
    seed: u64,
    format_config: Option<Result<serde_json::Value, String>>,
    match_config: MatchConfig,
    count: u8,
    first_player: Option<u8>,
    draft_session_min_deck_size: Option<u32>,
    accepted_registrations: Option<Result<Vec<Option<AcceptedLimitedRegistration>>, String>>,
    kind: InitSessionKind,
) -> Result<ActionResult, serde_json::Value> {
    // `count` is resolved before the format config: an undeclared config's
    // default must be chosen FOR this seat count (see
    // `resolve_and_validate_initialize_format_config`).
    let decoded_format_config = match format_config {
        Some(config) => Some(parse_initialize_config(
            config.and_then(decode_initialize_format_config),
            "Format config",
        )?),
        None => None,
    };
    let accepted_registrations = accepted_registrations
        .map(|rows| parse_initialize_config(rows, "Accepted Limited registrations"))
        .transpose()?;
    let format_config = match resolve_initialize_format_config(
        decoded_format_config,
        count,
        draft_session_min_deck_size,
    ) {
        Ok(config) => config,
        Err(reason) => {
            return Err(serde_json::json!({
                "error": true,
                "reasons": [reason],
            }));
        }
    };

    if accepted_registrations.is_some()
        && (deck_data.is_none() || format_config.format != GameFormat::Limited)
    {
        return Err(serde_json::json!({
            "error": true,
            "reasons": ["Accepted Limited registrations require a Limited draft deck"],
        }));
    }
    let (format_config, draft_session_min_deck_size) = if accepted_registrations.is_some()
        && draft_session_min_deck_size.is_none()
    {
        let engine::types::format::DeckSizeRule::Minimum(minimum) = format_config.deck_size else {
            return Err(serde_json::json!({
                "error": true,
                "reasons": ["Limited draft requires a minimum deck size"],
            }));
        };
        let config = format_config
            .with_draft_session_minimum(minimum)
            .map_err(|reason| serde_json::json!({ "error": true, "reasons": [reason] }))?;
        (config, Some(u32::from(minimum)))
    } else {
        (format_config, draft_session_min_deck_size)
    };
    if accepted_registrations
        .as_ref()
        .is_some_and(|registrations| registrations.len() != usize::from(count))
    {
        return Err(serde_json::json!({
            "error": true,
            "reasons": ["Accepted registrations do not match the game seats"],
        }));
    }

    let mut state = GameState::new(format_config.clone(), count, seed);
    // Read the posture from `kind`, not from `is_multiplayer_mode()`: the flag
    // is claimed *after* this install (see `claim_engine_for`), so the
    // thread-local is still clear here and a host game would otherwise be given
    // local debug permissions.
    initialize_debug_permissions(&mut state, kind.is_host());
    // CR 733.2a: project the immutable match config (incl. the combo-detector opt-in)
    // onto the runtime `loop_detection` gate via the single engine authority shared
    // with the server path. The detector is player-count-agnostic, so it carries
    // through for local 3-/4-player tables too.
    state.set_match_config(match_config);

    // Captured for the Replay system's `ReplayHeader` once the game actually
    // starts (below) — `None` mirrors the empty-libraries `deck_data: null`
    // path. Cloned at parse time rather than read back from `state` because
    // the engine's resolved/hydrated deck shape (`DeckPayload`) is lossy
    // relative to the name-only `DeckList` a replay needs to re-resolve from
    // scratch on reconstruction.
    let mut recorded_deck_list: Option<DeckList> = None;

    // Load deck data if provided — resolve names via the loaded card database.
    //
    // Each failure mode below MUST surface as a hard error: a game that enters
    // MatchPhase::InGame with empty libraries triggers CR 704.5b on the first
    // draw step and eliminates every player in turn order. The frontend
    // (wasm-adapter.ts:701) already throws on `{ error: true, reasons }`, so
    // returning that envelope here gives the user a real failure message
    // instead of a silently-broken match.
    if let Some(deck_data) = deck_data {
        let mut deck_list = match deck_data {
            Ok(d) => d,
            Err(e) => {
                return Err(serde_json::json!({
                    "error": true,
                    "reasons": [format!("Deck payload deserialization failed: {e}")],
                }));
            }
        };
        // Resource bound on every seat's printings sidecar (the decoder has already
        // refused more than the entry cap): refused before the list is recorded.
        if let Some(reasons) = deck_list_printings_violations(&deck_list) {
            return Err(serde_json::json!({
                "error": true,
                "reasons": reasons,
            }));
        }
        if draft_session_min_deck_size.is_none() {
            for deck in std::iter::once(&mut deck_list.player)
                .chain(std::iter::once(&mut deck_list.opponent))
                .chain(deck_list.ai_decks.iter_mut())
            {
                admit_validated_deck_printings(&mut deck.printings);
            }
        }
        let card_db_missing = CARD_DB.with(|cell| cell.borrow().is_none());
        if card_db_missing {
            return Err(serde_json::json!({
                "error": true,
                "reasons": [
                    "Card database not loaded in engine worker. \
                     Call load_card_database before initialize_game.".to_string(),
                ],
            }));
        }

        CARD_DB.with(|cell| {
            let borrow = cell.borrow();
            let db = borrow.as_ref().expect("CARD_DB presence checked above");

            let accepted_payload = accepted_registrations
                .as_ref()
                .map(|registrations| {
                    with_combo_table(|combos| {
                        resolve_deck_list_with_accepted_registrations(
                            db,
                            combos,
                            &mut deck_list,
                            &format_config,
                            registrations,
                        )
                    })
                })
                .transpose()
                .map_err(|reason| {
                    serde_json::json!({
                        "error": true, "reasons": [reason],
                    })
                })?;

            if let Some(reasons) = validate_deck_list_seats(
                db,
                &deck_list,
                &format_config,
                Some(state.match_config.match_type),
                count as usize,
            ) {
                return Err(serde_json::json!({ "error": true, "reasons": reasons }));
            }

            // Resolve the JS-supplied deck list against the card database.
            // We deliberately do NOT synthesize missing AI decks here: the
            // engine has no view of which decks are format-legal for the
            // host's catalog (that's `useAiDeckCatalog` on the frontend,
            // which already filters by `selectedFormat`). If the caller
            // passes fewer ai_decks than player_count expects, the
            // `deck_pools.is_empty()`-style invariants below — and the
            // per-player library check at game start — will surface it as
            // a hard error instead of a silently-wrong-format game.
            let payload = accepted_payload.unwrap_or_else(|| {
                with_combo_table(|combos| resolve_deck_list(db, combos, &deck_list))
            });
            if any_ai_difficulty_is_cedh(&deck_list.ai_difficulties) {
                let all_decks: Vec<_> = std::iter::once(&payload.player)
                    .chain(std::iter::once(&payload.opponent))
                    .chain(payload.ai_decks.iter())
                    .collect();
                if let Err(error) = validate_cedh_bracket(&all_decks) {
                    return Err(serde_json::json!({
                        "error": true,
                        "cedh_bracket_violation": true,
                        "reasons": [error.to_string()],
                    }));
                }
            }
            load_and_hydrate_decks(&mut state, &payload, Some(&**db));
            state.all_card_names = db.card_names();
            // Corpus-wide effects access the database through this handle.
            engine::game::install_card_db(&mut state, std::sync::Arc::clone(db));
            Ok(())
        })?;
        recorded_deck_list = Some(deck_list);

        // Defense-in-depth: every seat must have at least one library card
        // before start_game runs. CR 704.5b eliminates a player whose
        // library is empty when they'd draw, so a seat that loads with zero
        // cards is unconditionally a broken game. The most common cause is
        // a JS caller supplying fewer `ai_decks` than the player_count
        // implies (e.g., 3 players but only one AI deck for seat 2 — seat 2
        // ends up with a deck while a missing seat would silently have an
        // empty library). Surface it as a hard error instead of starting.
        let empty_seats: Vec<u8> = state
            .seats_with_empty_library()
            .into_iter()
            .map(|seat| seat.0)
            .collect();
        if !empty_seats.is_empty() {
            return Err(serde_json::json!({
                "error": true,
                "reasons": [format!(
                    "Empty library after deck load for seat(s): {empty_seats:?}. \
                     The JS caller must supply main_deck entries for every seat \
                     (player, opponent, and one ai_decks entry per additional seat).",
                )],
            }));
        }
    }

    // CR 103.1: Start the game with the chosen starting player.
    let result = match first_player {
        Some(0) => start_game_with_starting_player(&mut state, PlayerId(0)),
        Some(1) => start_game_with_starting_player(&mut state, PlayerId(1)),
        _ => start_game(&mut state),
    };

    let replay_header = ReplayHeader {
        accepted_registrations,
        format_config,
        match_config,
        player_count: count,
        first_player,
        seed,
        deck_data: recorded_deck_list,
    };
    REPLAY_LOG.with(|cell| cell.set(Some(ReplayLog::new(replay_header))));

    // After `start_game`, so the slots bound here match the pause the caller is
    // about to be handed — `bind_all_current_slots` binds for the *current*
    // `waiting_for`, and nothing re-derives it until the first action boundary.
    bind_interaction_session(&mut state);

    install_game_state(Some(state));
    // Adjacent to the install, exactly as `resume_multiplayer_host_state` does:
    // the flag and the game it describes are set in one uninterruptible step.
    claim_engine_for(kind);
    clear_ai_session_cache();
    invalidate_ai_proposals();
    reset_hand_disclosure();

    Ok(result)
}

/// Submit a game action on behalf of `actor` and return the ActionResult
/// (events + waiting_for).
///
/// **Security contract:** `actor` must be the transport-authenticated
/// `PlayerId` of the caller — either the local human's seat (in local/AI
/// games) or the connection-authenticated seat (in P2P/WebSocket games).
/// It must *never* come from UI or wire payload data. The engine rejects any
/// action whose `actor` does not match `authorized_submitter(state)`, so
/// passing a spoofed value here will fail cleanly rather than silently
/// applying the action as another player.
#[wasm_bindgen]
pub fn submit_action(actor: u8, action: JsValue) -> JsValue {
    // Deserialize outside `with_state_mut` and use a recoverable error, not
    // `.expect()`. In WASM, panics do not unwind — a panic *inside*
    // `with_state_mut` would leave `GAME_STATE` taken-but-not-returned,
    // permanently bricking the game with "Game not initialized" for every
    // subsequent call. Callers passing malformed `action` (including stale JS
    // bindings post-signature-change) now get a clean error instead.
    let action: GameAction = match serde_wasm_bindgen::from_value(action) {
        Ok(a) => a,
        Err(_) => {
            return rejected_action_outcome(ActionRejection::new(
                ActionRejectionCode::InvalidAction,
            ))
        }
    };
    match submit_action_inner(PlayerId(actor), action) {
        Ok(submitted) => to_js(&submitted),
        Err(error) => JsValue::from_str(&error),
    }
}

/// The natively-callable body of [`submit_action`]. In a hosted game a takeback
/// vote freezes every action but a concession, and an applied action is
/// recorded with the ledger (server-core's `handle_action_with_card_db_outcome`
/// order).
fn submit_action_inner(actor: PlayerId, action: GameAction) -> Result<SubmittedAction, String> {
    let capture = match with_installed_state(|state| hosted_capture(state, Some(&action)))? {
        Ok(capture) => capture,
        Err(rejection) => return Ok(SubmittedAction::Rejected { rejection }),
    };

    if let GameAction::Debug(debug_action) = &action {
        if debug_action.is_zero_count_create() {
            // Records nothing: the server returns before its capture.
            return with_installed_state(|state| {
                match preflight_debug_action_with_rejection(state, actor, debug_action) {
                    Ok(()) => SubmittedAction::Applied {
                        result: Box::new(ActionResult::applied(vec![], state.waiting_for.clone())),
                        takeback: None,
                    },
                    Err(rejection) => SubmittedAction::Rejected { rejection },
                }
            });
        }
    }

    if let GameAction::Debug(DebugAction::CreateCard {
        card_name,
        owner,
        zone,
        count,
        attach_to,
        run_etb,
        nonlegendary,
        creation_kind,
    }) = &action
    {
        let result = match handle_debug_create_card(DebugCreateCardRequest {
            actor,
            card_name,
            owner: *owner,
            zone: *zone,
            count: *count,
            attach_to: *attach_to,
            run_etb: *run_etb,
            nonlegendary: *nonlegendary,
            creation_kind: *creation_kind,
        })? {
            Ok(result) => result,
            Err(rejection) => return Ok(SubmittedAction::Rejected { rejection }),
        };
        let (result, takeback) = with_installed_state_mut(|state| {
            hosted_record(state, actor, capture, &action, result)
        })?;
        return Ok(SubmittedAction::Applied {
            result: Box::new(result),
            takeback,
        });
    }

    // CreateCard is handled above and never reaches here.
    let is_debug_action = matches!(action, GameAction::Debug(_));
    with_installed_state_mut(|state| {
        let result = match apply_with_rejection(state, actor, action.clone()) {
            Ok(result) => result,
            Err(rejection) => return SubmittedAction::Rejected { rejection },
        };
        record_replay_action(is_debug_action, actor, action.clone(), &result.events);
        invalidate_ai_proposals();
        let (result, takeback) = hosted_record(state, actor, capture, &action, result);
        SubmittedAction::Applied {
            result: Box::new(result),
            takeback,
        }
    })
}

thread_local! {
    /// AI seats' click schedules for the contest in progress (Eye to Eye / Mouth to
    /// Mouth). Per-thread like the game state; cleared whenever no contest runs.
    static AI_CONTESTANTS: RefCell<phase_ai::contest::AiContestants> =
        RefCell::new(phase_ai::contest::AiContestants::default());
}

/// One click the local host collected, stamped with its own clock and addressed to
/// the contest it was made in.
#[derive(serde::Deserialize)]
struct ContestClickInput {
    contest: u64,
    player: u8,
    seq: u32,
    at_ms: f64,
}

/// Most clicks one drive call will consider. The JS host drains its buffer every
/// ~50ms, so a legitimate batch is a handful; the bound keeps a flooding peer from
/// turning one tick into unbounded work.
const MAX_CONTEST_CLICKS_PER_DRIVE: usize = 256;

/// Decode the host's click batch entry by entry. A malformed entry (a negative,
/// fractional or oversized sequence, an unknown seat, a non-finite stamp) is dropped
/// on its own — it must never abort the batch, because the same call also advances
/// the contest clock and a batch that fails to decode would freeze the contest.
/// Valid entries are returned oldest stamp first, so earlier input is applied before
/// later input regardless of delivery order.
fn decode_contest_clicks(clicks: JsValue) -> Vec<ContestClickInput> {
    if clicks.is_undefined() || clicks.is_null() {
        return Vec::new();
    }
    let mut decoded: Vec<ContestClickInput> = js_sys::Array::from(&clicks)
        .iter()
        .take(MAX_CONTEST_CLICKS_PER_DRIVE)
        .filter_map(|entry| serde_wasm_bindgen::from_value::<ContestClickInput>(entry).ok())
        .filter(|click| click.at_ms.is_finite())
        .collect();
    decoded.sort_by(|a, b| a.at_ms.total_cmp(&b.at_ms));
    decoded
}

/// What a `drive_contest_js` call did, for the JS driver to decide whether to
/// refresh the store. `step` mirrors `engine::game::contest::ContestStep`.
#[derive(serde::Serialize)]
struct ContestDriveOutcome {
    step: &'static str,
    events: Vec<engine::types::events::GameEvent>,
    log_entries: Vec<engine::types::log::GameLogEntry>,
    /// The contest still running after this call (identity and seats), if any.
    contest: Option<RunningContest>,
}

#[derive(serde::Serialize)]
struct RunningContest {
    id: u64,
    players: [PlayerId; 2],
}

fn contest_step_label(step: engine::game::contest::ContestStep) -> &'static str {
    use engine::game::contest::ContestStep;
    match step {
        ContestStep::NotInContest => "NotInContest",
        ContestStep::Unchanged => "Unchanged",
        ContestStep::Updated => "Updated",
        ContestStep::Settled => "Settled",
    }
}

/// Host the running Eye to Eye / Mouth to Mouth contest locally (single-player and
/// P2P-host engines have no server to stamp time). The JS driver passes its own
/// monotonic `now_ms` (`performance.now()`), the seats that are AI, and any clicks it
/// collected since the last call — each stamped with its own `at_ms`. Clicks are
/// applied in order, then the clock is advanced to `now_ms`, exactly as the server
/// does; the engine's state machine decides everything.
///
/// A contest's real-time result cannot be replayed from a recorded action list, so
/// the first drive call invalidates an in-progress replay recording (the same
/// treatment debug actions get).
#[wasm_bindgen]
pub fn drive_contest_js(
    now_ms: f64,
    ai_players: Vec<u8>,
    away_players: Vec<u8>,
    clicks: JsValue,
) -> JsValue {
    let clicks = decode_contest_clicks(clicks);
    let ai_players: Vec<PlayerId> = ai_players.into_iter().map(PlayerId).collect();
    let away_players: Vec<PlayerId> = away_players.into_iter().map(PlayerId).collect();
    let now = now_ms.max(0.0) as u64;
    let outcome = with_state_mut(|state| {
        if matches!(
            state.waiting_for,
            engine::types::game_state::WaitingFor::PhysicalContest { .. }
        ) {
            REPLAY_LOG.with(|cell| cell.set(None));
        }
        let outcome = AI_CONTESTANTS.with(|cell| {
            run_contest_drive(
                state,
                now,
                &ai_players,
                &away_players,
                clicks,
                &mut cell.borrow_mut(),
                &mut rand::rng(),
            )
        });
        if outcome.step != "NotInContest" && outcome.step != "Unchanged" {
            invalidate_ai_proposals();
            // Every authoritative transition is observed (server: `publish_contest_step`).
            with_hosted_takeback(|hosted| hosted.ledger.observe_transition(&outcome.events, state));
        }
        outcome
    });
    match outcome {
        Ok(outcome) => to_js(&outcome),
        Err(error) => error,
    }
}

/// One host tick of a locally hosted contest, everything `drive_contest_js` does to the
/// engine once its arguments are decoded (extracted so a native test drives the same
/// ordering production runs).
///
/// Input is processed in the order it happened: buffered clicks first, each at its own
/// stamp (the host cannot have stamped one later than its own tick); then the seats'
/// connectivity, an edge the host can only observe at `now`; then the clock itself.
/// Running the connectivity report or the clock first would judge a click against
/// deadlines that expired only because the tick was delivered late, rejecting an
/// on-time click and deciding the contest from the stale deadlines.
fn run_contest_drive(
    state: &mut GameState,
    now: u64,
    ai_players: &[PlayerId],
    away_players: &[PlayerId],
    clicks: Vec<ContestClickInput>,
    ai: &mut phase_ai::contest::AiContestants,
    rng: &mut impl rand::Rng,
) -> ContestDriveOutcome {
    use engine::game::contest::{
        advance_contest, contest_click, set_contest_connection, start_contest, ContestStep,
    };
    let mut events = Vec::new();
    let mut strongest = ContestStep::NotInContest;
    let mut note = |step: ContestStep| {
        let rank = |s: ContestStep| match s {
            ContestStep::NotInContest => 0,
            ContestStep::Unchanged => 1,
            ContestStep::Updated => 2,
            ContestStep::Settled => 3,
        };
        if rank(step) > rank(strongest) {
            strongest = step;
        }
    };
    let config = engine::types::contest::ContestConfig::default();
    // A repeated start is a no-op that does not observe `now`, so buffered clicks
    // below are still applied at their own stamps, before the tick's time.
    note(start_contest(state, config, now, &mut events));
    // Delivery order is not chronological order (the decoder sorts, but a caller may
    // not): earlier input must be applied before later input.
    let mut clicks = clicks;
    clicks.sort_by(|a, b| a.at_ms.total_cmp(&b.at_ms));
    for click in clicks {
        let (_, step) = contest_click(
            state,
            click.contest,
            PlayerId(click.player),
            click.seq,
            // The host cannot have stamped a click later than its own tick.
            (click.at_ms.max(0.0) as u64).min(now),
            &mut events,
        );
        note(step);
    }
    // The host's live seat connectivity, reported every tick (idempotent in the
    // engine): a seat that dropped pauses the contest clock and starts its
    // reconnect grace; one that returned resumes it.
    let contestants = match &state.waiting_for {
        engine::types::game_state::WaitingFor::PhysicalContest { contest, .. } => {
            Some(contest.players())
        }
        _ => None,
    };
    for player in contestants.into_iter().flatten() {
        let connected = !away_players.contains(&player);
        note(set_contest_connection(
            state,
            player,
            connected,
            now,
            &mut events,
        ));
    }
    note(advance_contest(state, now, &mut events));
    let mut ai_steps = Vec::new();
    ai.click_due(state, ai_players, now, rng, |step, step_events| {
        ai_steps.push((step, step_events))
    });
    for (step, step_events) in ai_steps {
        events.extend(step_events);
        note(step);
    }
    let log_entries = if events.is_empty() {
        Vec::new()
    } else {
        engine::game::log::resolve_log_entries(&events, state, state)
    };
    let contest = match &state.waiting_for {
        engine::types::game_state::WaitingFor::PhysicalContest { contest, .. } => {
            Some(RunningContest {
                id: contest.id,
                players: contest.players(),
            })
        }
        _ => None,
    };
    ContestDriveOutcome {
        step: contest_step_label(strongest),
        events,
        log_entries,
        contest,
    }
}

/// Submit one opaque, engine-authored interaction response. The browser never
/// materializes a `GameAction`; only a successful engine reducer result exposes
/// the exact action to the replay recorder.
#[wasm_bindgen]
pub fn submit_interaction_js(actor: u8, submission: JsValue, at_ms: Option<f64>) -> JsValue {
    let submission: InteractionSubmission = match serde_wasm_bindgen::from_value(submission) {
        Ok(submission) => submission,
        Err(_) => {
            return rejected_action_outcome(ActionRejection::new(
                ActionRejectionCode::InvalidInteractionResponse,
            ));
        }
    };
    let submitted_at_ms = at_ms.and_then(|ms| if ms >= 0.0 { Some(ms as u64) } else { None });
    match submit_interaction_inner(PlayerId(actor), submission, submitted_at_ms) {
        Ok(inner) => match inner {
            Ok((result, is_saying)) => to_js(&InteractionOutcome::Applied {
                result: Box::new(result),
                is_saying,
            }),
            Err(rejection) => to_js(&InteractionOutcome::Rejected { rejection }),
        },
        Err(error) => JsValue::from_str(&error),
    }
}

/// The natively-callable body of [`submit_interaction_js`]. In a hosted game it is
/// refused while a takeback vote is open, concessions included (server-core's
/// `handle_interaction_with_rejection`), and an applied response is recorded.
fn submit_interaction_inner(
    actor: PlayerId,
    submission: InteractionSubmission,
    submitted_at_ms: Option<u64>,
) -> Result<Result<(ActionResult, bool), ActionRejection>, String> {
    with_installed_state_mut(|state| {
        let capture = hosted_capture(state, None)?;
        let in_priority_window = priority_window_holder(state).is_some();
        // Un-card (no CR entry): this bridge is the authoritative ingress of a
        // locally hosted game, so its clock stamps a projected spoken saying
        // unless a trusted host-received ingress timestamp is provided.
        let applied = submit_interaction_with_rejection(
            state,
            actor,
            submission,
            submitted_at_ms.unwrap_or_else(engine::util::host_clock::epoch_ms),
        )?;
        let is_saying = matches!(&applied.action, GameAction::SayPhrase { .. });
        // No vote is open here (refused above), so no resolution can arise.
        let (result, _) = hosted_record(state, actor, capture, &applied.action, applied.result);
        record_owned_action(
            actor,
            in_priority_window.then_some(applied.semantic_owner),
            applied.action,
            &result.events,
        );
        invalidate_ai_proposals();
        Ok((result, is_saying))
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum InteractionOutcome {
    Applied {
        result: Box<ActionResult>,
        is_saying: bool,
    },
    Rejected {
        rejection: ActionRejection,
    },
}

/// Preview one opaque interaction response without committing. A REFUSED declaration is a
/// successful outcome carrying `status: rejected` — never a transport error — so the caller
/// branches on the answer rather than on an error code.
#[wasm_bindgen]
pub fn preview_interaction_js(actor: u8, request: JsValue) -> JsValue {
    let request: InteractionPreviewRequest = match serde_wasm_bindgen::from_value(request) {
        Ok(request) => request,
        Err(_) => {
            return rejected_action_outcome(ActionRejection::new(
                ActionRejectionCode::InvalidInteractionResponse,
            ));
        }
    };
    match preview_interaction_inner(PlayerId(actor), &request) {
        Ok(preview) => action_outcome(preview),
        Err(error) => JsValue::from_str(&error),
    }
}

/// The natively-callable body of [`preview_interaction_js`]. A hosted game refuses
/// it while a takeback vote is open (server-core's `preview_interaction_with_rejection`):
/// the preview would describe a board the vote may discard.
fn preview_interaction_inner(
    actor: PlayerId,
    request: &InteractionPreviewRequest,
) -> Result<Result<engine::types::interaction::InteractionPreview, ActionRejection>, String> {
    with_installed_state(|state| {
        with_hosted_takeback(|hosted| hosted.ledger.refuse_while_pending()).unwrap_or(Ok(()))?;
        Ok(preview_interaction(state, actor, request))
    })
}

/// Record a successfully-applied action into REPLAY_LOG, or invalidate any
/// in-progress recording if it was a (non-CreateCard) debug action.
///
/// Every successful nonzero `GameAction::Debug` variant other than
/// `CreateCard` reaches this point (unlike CreateCard, they mutate state already tracked by
/// `GameState` rather than resolving against the WASM-local `CardDatabase`,
/// so they aren't intercepted earlier in `submit_action`) — but
/// `reconstruct_initial_state` (`game/replay.rs`) never sets `debug_mode`
/// when rebuilding a replay's starting state, so a recorded debug action
/// would hit the `!state.debug_mode` gate in `apply` (`game/engine.rs`) and
/// desync playback. Rather than recording it and failing later, invalidate
/// any in-progress recording here — the same way
/// `handle_debug_create_card_inner` invalidates it for CreateCard — so
/// `export_replay_log` can't produce a log that silently can't be replayed.
///
/// Factored out of `submit_action` so it's testable under plain `cargo test`
/// without going through `to_js`, which requires a JS runtime (see
/// `handle_debug_create_card`'s doc comment for the same split).
fn record_replay_action(
    is_debug_action: bool,
    actor: PlayerId,
    action_for_replay: GameAction,
    events: &[GameEvent],
) {
    REPLAY_LOG.with(|cell| {
        if is_debug_action {
            cell.set(None);
        } else {
            let mut log = cell.take();
            if let Some(log) = log.as_mut() {
                log.push_action_with_events(actor, action_for_replay, events);
            }
            cell.set(log);
        }
    });
}

/// Record an owner only for an actual priority pass. The same action also
/// confirms payment, so the caller supplies an owner only from a pre-action
/// Priority prompt as classified by the engine before applying the action.
fn record_owned_action(
    actor: PlayerId,
    priority_owner: Option<PlayerId>,
    action: GameAction,
    events: &[GameEvent],
) {
    if let (Some(semantic_owner), GameAction::PassPriority) = (priority_owner, &action) {
        REPLAY_LOG.with(|cell| {
            let mut log = cell.take();
            if let Some(log) = log.as_mut() {
                log.push_owned_priority_pass_with_events(actor, semantic_owner, events);
            }
            cell.set(log);
        });
    } else {
        record_replay_action(false, actor, action, events);
    }
}

/// Record the AI-only verified-pass seam. This has a distinct typed replay
/// marker because replaying its visible `PassPriority` payload through the
/// ordinary reducer would omit the retained stack recheck session.
fn record_verified_ai_priority_pass(
    actor: PlayerId,
    semantic_owner: PlayerId,
    events: &[GameEvent],
) {
    REPLAY_LOG.with(|cell| {
        let mut log = cell.take();
        if let Some(log) = log.as_mut() {
            log.push_verified_ai_priority_pass_with_events(actor, semantic_owner, events);
        }
        cell.set(log);
    });
}

struct DebugCreateCardRequest<'a> {
    actor: PlayerId,
    card_name: &'a str,
    owner: PlayerId,
    zone: engine::types::zones::Zone,
    count: u32,
    attach_to: Option<engine::game::game_object::AttachTarget>,
    run_etb: bool,
    nonlegendary: bool,
    creation_kind: DebugCardCreationKind,
}

fn handle_debug_create_card(
    request: DebugCreateCardRequest<'_>,
) -> Result<Result<ActionResult, ActionRejection>, String> {
    let debug_action = DebugAction::CreateCard {
        card_name: request.card_name.to_string(),
        owner: request.owner,
        zone: request.zone,
        count: request.count,
        attach_to: request.attach_to,
        run_etb: request.run_etb,
        nonlegendary: request.nonlegendary,
        creation_kind: request.creation_kind,
    };
    if let Err(rejection) = with_installed_state(|state| {
        preflight_debug_action_with_rejection(state, request.actor, &debug_action)
    })? {
        return Ok(Err(rejection));
    }
    handle_debug_create_card_inner(request).map(Ok)
}

/// Mutation core of `handle_debug_create_card`, factored out so it can be
/// exercised by native unit tests — the `#[wasm_bindgen]`-facing wrapper's
/// success path calls `to_js`, which requires a JS runtime and panics under
/// plain `cargo test`. See `bracket_estimate_tests::estimate_bracket_inner`
/// for the same split.
fn handle_debug_create_card_inner(
    request: DebugCreateCardRequest<'_>,
) -> Result<engine::types::game_state::ActionResult, String> {
    let DebugCreateCardRequest {
        actor,
        card_name,
        owner,
        zone,
        count,
        attach_to,
        run_etb,
        nonlegendary,
        creation_kind,
    } = request;
    let debug_action = engine::types::actions::DebugAction::CreateCard {
        card_name: card_name.to_string(),
        owner,
        zone,
        count,
        attach_to,
        run_etb,
        nonlegendary,
        creation_kind,
    };
    let waiting_for = with_state(|state| {
        engine::game::preflight_debug_action(state, actor, &debug_action)
            .map_err(|error| format!("Engine error: {error}"))?;
        Ok(state.waiting_for.clone())
    })
    .unwrap_or_else(|_| Err(NOT_INITIALIZED_ERR.to_string()))?;
    if count == 0 {
        return Ok(engine::types::game_state::ActionResult::applied(
            vec![],
            waiting_for,
        ));
    }
    let source = CARD_DB.with(|cell| {
        let db = cell.borrow();
        let Some(db) = db.as_ref() else {
            return Err("Engine error: card database not loaded".to_string());
        };
        match db.get_face_by_name(card_name) {
            Some(face) => Ok(engine::game::debug_card_entry_source(db, face)),
            None => Err("Engine error: card not found in database".to_string()),
        }
    })?;
    with_state_mut(|state| {
        let result = engine::game::create_debug_cards(
            state,
            engine::game::DebugCardCreateRequest {
                actor,
                source,
                owner,
                zone,
                count,
                attach_to,
                run_etb,
                nonlegendary,
                creation_kind,
            },
        )
        .map_err(|error| format!("Engine error: {error}"))?;
        // Debug-spawned cards are resolved against the WASM-local CARD_DB and
        // never recorded into REPLAY_LOG (unlike normal actions in
        // `submit_action`), so a faithful replay can't reconstruct this
        // mutation. Invalidate any in-progress recording here, the same way
        // `restore_game_state` invalidates on a history-breaking state swap,
        // so `export_replay_log` can't produce a log that silently omits a
        // debug spawn.
        REPLAY_LOG.with(|cell| cell.set(None));

        engine::game::public_state::bump_state_revision(state);
        engine::game::public_state::mark_public_state_all_dirty(state);
        engine::game::public_state::finalize_public_state(state);
        Ok(result)
    })
    .unwrap_or_else(|_| Err(NOT_INITIALIZED_ERR.to_string()))
}

/// Get the current game state as a `ClientGameState` wire envelope
/// (`{ state, derived }`). The `derived` block holds engine-authored
/// presentation projections — commander-damage grouping, etc. — so the
/// frontend never computes game logic. Derivation happens just-in-time per
/// call and does not mutate `GameState`. See
/// `engine::game::derived_views::ClientGameStateRef`.
#[wasm_bindgen]
pub fn get_game_state() -> JsValue {
    match with_state(|state| to_js(&local_seat_client_state(state))) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// The envelope `get_game_state` exports. The local human is always
/// PlayerId(0): the projection filters the state for that seat (applying the
/// requested hand disclosure) and scopes web-slinging costs to its hand.
fn local_seat_client_state(
    state: &GameState,
) -> engine::game::derived_views::ClientGameStateRef<'_> {
    engine::game::derived_views::ClientGameStateRef::wrap_with_hand_disclosure(
        state,
        PlayerId(0),
        requested_hand_disclosure(),
    )
}

/// Request (or stop requesting) the "Show AI Hand" disclosure for the local
/// seat's `get_game_state` projection. The engine honors it only for a seat
/// with debug identity access; otherwise hands stay hidden.
#[wasm_bindgen]
pub fn set_debug_hand_reveal(enabled: bool) {
    HAND_DISCLOSURE.with(|cell| {
        cell.set(if enabled {
            HandDisclosure::DebugRevealAll
        } else {
            HandDisclosure::Rules
        })
    });
}

/// The disclosure `get_game_state` asks the engine for. A multiplayer host's
/// own view is a seat at a table of humans, never a local debug view, so it is
/// always the rules projection regardless of any stale local request.
fn requested_hand_disclosure() -> HandDisclosure {
    if MULTIPLAYER_MODE.with(Cell::get) {
        HandDisclosure::Rules
    } else {
        HAND_DISCLOSURE.with(Cell::get)
    }
}

fn reset_hand_disclosure() {
    HAND_DISCLOSURE.with(|cell| cell.set(HandDisclosure::Rules));
}

#[cfg(test)]
mod hand_disclosure_preference_tests {
    use super::*;

    #[test]
    fn toggle_requests_and_withdraws_the_reveal() {
        set_debug_hand_reveal(true);
        assert_eq!(requested_hand_disclosure(), HandDisclosure::DebugRevealAll);
        set_debug_hand_reveal(false);
        assert_eq!(requested_hand_disclosure(), HandDisclosure::Rules);
    }

    #[test]
    fn a_multiplayer_host_view_ignores_a_stale_local_request() {
        set_debug_hand_reveal(true);
        set_multiplayer_mode(true);
        assert_eq!(requested_hand_disclosure(), HandDisclosure::Rules);
        set_multiplayer_mode(false);
        reset_hand_disclosure();
    }

    /// The exported `get_game_state` envelope: a local game's AI hand card
    /// shows its identity only while the reveal is requested, and never to a
    /// multiplayer host's own view.
    #[test]
    fn exported_state_projects_ai_hand_identity_by_request() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        initialize_debug_permissions(&mut state, false);
        let card = engine::game::zones::create_object(
            &mut state,
            engine::types::identifiers::CardId(1),
            PlayerId(1),
            "AI Secret Card".to_string(),
            engine::types::zones::Zone::Hand,
        );
        let exported_card = || {
            let wire = serde_json::to_value(local_seat_client_state(&state))
                .expect("client state serializes");
            let object = &wire["state"]["objects"][card.0.to_string()];
            (
                object["name"].as_str().map(str::to_owned),
                // Omitted on the wire when false; the client reads it as false.
                object["display_visible_to_viewer"]
                    .as_bool()
                    .unwrap_or(false),
            )
        };
        let hidden = (Some("Hidden Card".to_string()), false);
        let revealed = (Some("AI Secret Card".to_string()), true);

        reset_hand_disclosure();
        assert_eq!(exported_card(), hidden);
        set_debug_hand_reveal(true);
        assert_eq!(exported_card(), revealed);
        set_multiplayer_mode(true);
        assert_eq!(exported_card(), hidden);
        set_multiplayer_mode(false);
        set_debug_hand_reveal(false);
        assert_eq!(exported_card(), hidden);
    }

    #[test]
    fn clearing_the_game_withdraws_the_reveal() {
        set_debug_hand_reveal(true);
        clear_game_state();
        assert_eq!(requested_hand_disclosure(), HandDisclosure::Rules);
    }
}

/// Variant of `get_game_state` that takes the viewer seat as an argument.
/// Runs the viewer filter first (hides opponent hand/library per standard
/// multiplayer redaction), then wraps the result in the same
/// `ClientGameStateRef` envelope `get_game_state` returns.
#[wasm_bindgen]
pub fn get_filtered_game_state(viewer: u8) -> JsValue {
    match with_state(|state| {
        let filtered = filter_state_for_viewer(state, PlayerId(viewer));
        to_js(
            &engine::game::derived_views::ClientGameStateRef::wrap_filtered(
                state,
                &filtered,
                Some(PlayerId(viewer)),
            ),
        )
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Immutable exact-JSON state owned by wasm-bindgen, not an authoritative restore.
///
/// Optional baseline arguments consume their handles. Call `clone_handle` before
/// transferring a baseline if the caller needs to retain it.
#[wasm_bindgen]
pub struct StateCodecHandle {
    state: state_codec::WireState,
}

impl StateCodecHandle {
    fn from_json_inner(bytes: &[u8]) -> Result<Self, state_codec::CodecError> {
        state_codec::WireState::from_json(bytes).map(|state| Self { state })
    }

    fn json_bytes_inner(&self) -> Vec<u8> {
        self.state.as_bytes().to_vec()
    }

    fn json_inner(&self) -> String {
        self.state.as_json().to_owned()
    }

    fn hash_inner(&self) -> String {
        state_codec::state_hash(&self.state).to_string()
    }

    fn clone_handle_inner(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }

    fn with_revision_inner(&self, revision: u64) -> Self {
        Self {
            state: self.state.clone().with_revision(revision),
        }
    }

    fn revision_inner(&self) -> Option<u64> {
        self.state.revision()
    }
}

#[wasm_bindgen]
impl StateCodecHandle {
    /// Return the exact retained JSON bytes, without parsing through JavaScript.
    pub fn json_bytes(&self) -> Vec<u8> {
        self.json_bytes_inner()
    }

    /// Return the exact retained JSON value as text, including internal whitespace.
    pub fn json(&self) -> String {
        self.json_inner()
    }

    /// Return the full SHA-256 digest of the retained JSON bytes as lowercase hex.
    pub fn hash(&self) -> String {
        self.hash_inner()
    }

    /// Cheaply share immutable state before transferring a baseline handle.
    pub fn clone_handle(&self) -> StateCodecHandle {
        self.clone_handle_inner()
    }

    /// Share immutable JSON with publication metadata, without changing its bytes or hash.
    /// Revisions are supplied by the publisher, not inferred from JSON.
    pub fn with_revision(&self, revision: u64) -> StateCodecHandle {
        self.with_revision_inner(revision)
    }

    /// Return the publication revision, if supplied, as a JavaScript bigint.
    pub fn revision(&self) -> Option<u64> {
        self.revision_inner()
    }
}

/// Validate raw JSON bytes and retain their exact value span, not outer whitespace.
///
/// This does not deserialize or validate an authoritative engine state.
#[wasm_bindgen]
pub fn state_codec_from_json(bytes: &[u8]) -> Result<StateCodecHandle, JsValue> {
    StateCodecHandle::from_json_inner(bytes).map_err(|e| JsValue::from_str(&e.to_string()))
}

fn state_codec_for_viewer_inner(
    viewer: Option<u8>,
) -> Result<Option<StateCodecHandle>, state_codec::CodecError> {
    GAME_STATE.with(|cell| {
        let Some(state) = cell.take() else {
            return Ok(None);
        };
        let filtered = match viewer {
            Some(viewer) => filter_state_for_viewer(&state, PlayerId(viewer)),
            None => engine::game::visibility::filter_state_for_unseated_viewer(&state),
        };
        let result = state_codec::WireState::from_game_state(&filtered)
            .map(|state| Some(StateCodecHandle { state }));
        cell.set(Some(state));
        result
    })
}

/// Serialize the current game's engine-filtered viewer state, without changing it.
///
/// A seat selects that player's projection; 255 selects the server's spectator
/// sentinel. An omitted viewer selects the engine's unseated public projection.
/// Returns an error when no game is initialized. No derived-view envelope is added.
#[wasm_bindgen]
pub fn state_codec_for_viewer(viewer: Option<u8>) -> Result<StateCodecHandle, JsValue> {
    state_codec_for_viewer_inner(viewer)
        .map_err(|e| JsValue::from_str(&e.to_string()))?
        .ok_or_else(|| JsValue::from_str(NOT_INITIALIZED_ERR))
}

fn state_codec_encode_inner(
    state: &StateCodecHandle,
    baseline: Option<StateCodecHandle>,
) -> Result<Vec<u8>, state_codec::CodecError> {
    state_codec::encode(baseline.as_ref().map(|handle| &handle.state), &state.state)?.to_bytes()
}

/// Encode exact JSON as FULL or, with a compatible revisioned baseline, DELTA.
/// Pass no baseline to force FULL for initial delivery or stream recovery.
///
/// Passing a baseline consumes that handle; call `clone_handle` before transfer
/// to retain it. The state argument is borrowed and remains usable.
#[wasm_bindgen]
pub fn state_codec_encode(
    state: &StateCodecHandle,
    baseline: Option<StateCodecHandle>,
) -> Result<Vec<u8>, JsValue> {
    state_codec_encode_inner(state, baseline).map_err(|e| JsValue::from_str(&e.to_string()))
}

fn state_codec_decode_inner(
    bytes: &[u8],
    baseline: Option<StateCodecHandle>,
) -> Result<StateCodecHandle, state_codec::CodecError> {
    let frame = state_codec::Frame::from_bytes(bytes)?;
    state_codec::decode(baseline.as_ref().map(|handle| &handle.state), &frame)
        .map(|state| StateCodecHandle { state })
}

/// Decode frame bytes into exact JSON, never through the engine's state decoder.
///
/// FULL ignores every baseline. Passing a baseline consumes that handle; call
/// `clone_handle` before transfer to retain it. Malformed frames and DELTA
/// revision/hash mismatches return errors without changing retained clones.
#[wasm_bindgen]
pub fn state_codec_decode(
    bytes: &[u8],
    baseline: Option<StateCodecHandle>,
) -> Result<StateCodecHandle, JsValue> {
    state_codec_decode_inner(bytes, baseline).map_err(|e| JsValue::from_str(&e.to_string()))
}

#[cfg(test)]
mod codec_bridge_tests {
    use super::*;
    use engine::types::identifiers::CardId;
    use engine::types::zones::Zone;

    fn install_hidden_state() -> (GameState, [ObjectId; 2]) {
        clear_game_state();
        let mut state = GameState::new_two_player(88);
        state.state_revision = 9_007_199_254_740_993;
        let private = [PlayerId(0), PlayerId(1)].map(|owner| {
            engine::game::zones::create_object(
                &mut state,
                CardId(900 + u64::from(owner.0)),
                owner,
                format!("Private hand {}", owner.0),
                Zone::Hand,
            )
        });
        engine::game::zones::create_object(
            &mut state,
            CardId(902),
            PlayerId(0),
            "Private library".to_owned(),
            Zone::Library,
        );
        GAME_STATE.with(|cell| cell.set(Some(state.clone())));
        (state, private)
    }

    fn live_handle(viewer: Option<u8>) -> StateCodecHandle {
        state_codec_for_viewer_inner(viewer)
            .expect("serialize live projection")
            .expect("installed game")
    }

    fn revisioned_handle(life: i32, revision: u64) -> StateCodecHandle {
        let json = format!(
            r#"{{"objects":{{"7":{{"name":"Shared permanent","text":"{}","lexical":1e0}}}},"life":{life},"opaque":{{ "n":1e9999,"n":-0 }}}}"#,
            "Unchanged object text. ".repeat(64)
        );
        StateCodecHandle::from_json_inner(json.as_bytes())
            .unwrap()
            .with_revision_inner(revision)
    }

    fn assert_frame_kind(bytes: &[u8], expected: &str) {
        #[derive(serde::Deserialize)]
        struct FrameTag {
            #[serde(rename = "type")]
            kind: String,
        }
        let frame: FrameTag = serde_json::from_slice(bytes).unwrap();
        assert_eq!(frame.kind, expected);
    }

    #[test]
    fn codec_viewer_selection_matches_engine_filters_without_mutating_game() {
        let (state, private) = install_hidden_state();
        let original = serde_json::to_vec(&state).unwrap();
        let audiences = [Some(0), Some(1), Some(u8::MAX), None];
        let mut bytes = Vec::new();
        for viewer in audiences {
            let projected = match viewer {
                Some(viewer) => filter_state_for_viewer(&state, PlayerId(viewer)),
                None => engine::game::visibility::filter_state_for_unseated_viewer(&state),
            };
            let expected = serde_json::to_vec(&projected).unwrap();
            let handle = live_handle(viewer);
            assert_eq!(handle.json_bytes_inner(), expected, "audience {viewer:?}");
            assert_eq!(handle.json_inner().as_bytes(), expected);
            assert_eq!(handle.revision_inner(), Some(state.state_revision));
            assert_eq!(
                handle.hash_inner(),
                state_codec::state_hash(
                    &state_codec::WireState::from_game_state(&projected).unwrap()
                )
                .to_string()
            );
            bytes.push(expected);
        }
        let own = filter_state_for_viewer(&state, PlayerId(0));
        let other = filter_state_for_viewer(&state, PlayerId(1));
        let unseated = engine::game::visibility::filter_state_for_unseated_viewer(&state);
        assert_eq!(own.objects[&private[0]].name, "Private hand 0");
        assert_eq!(other.objects[&private[1]].name, "Private hand 1");
        assert_ne!(own.objects[&private[1]].name, "Private hand 1");
        assert_ne!(other.objects[&private[0]].name, "Private hand 0");
        for (index, object_id) in private.iter().enumerate() {
            assert_ne!(
                unseated.objects[object_id].name,
                state.objects[&private[index]].name
            );
        }
        assert_ne!(bytes[0], bytes[1]);
        assert_ne!(bytes[0], bytes[2]);
        assert_ne!(bytes[0], bytes[3]);
        assert_ne!(bytes[2], bytes[3]);
        assert_eq!(
            GAME_STATE.with(|cell| {
                let current = cell.take().expect("export retains game");
                let bytes = serde_json::to_vec(&current).unwrap();
                cell.set(Some(current));
                bytes
            }),
            original
        );
        clear_game_state();
    }

    #[test]
    fn codec_full_frames_ignore_absent_prior_unrelated_and_other_audience_baselines() {
        let (mut prior, _) = install_hidden_state();
        let current = live_handle(Some(0));
        prior.players[0].life -= 1;
        let prior = StateCodecHandle {
            state: state_codec::WireState::from_game_state(&filter_state_for_viewer(
                &prior,
                PlayerId(0),
            ))
            .unwrap(),
        };
        let unrelated = StateCodecHandle::from_json_inner(br#"{"unrelated":[1,null]}"#).unwrap();
        let other_audience = live_handle(None);
        let full = state_codec_encode_inner(&current, None).unwrap();
        assert_frame_kind(&full, "Full");
        for baseline in [None, Some(prior), Some(unrelated), Some(other_audience)] {
            if let Some(baseline) = &baseline {
                assert_ne!(baseline.state.as_bytes(), current.state.as_bytes());
            }
            let decoded = state_codec_decode_inner(&full, baseline).unwrap();
            assert_eq!(decoded.json_bytes_inner(), current.json_bytes_inner());
            assert_eq!(decoded.hash_inner(), current.hash_inner());
            assert_eq!(decoded.revision_inner(), current.revision_inner());
        }
        clear_game_state();
    }

    #[test]
    fn codec_raw_json_bytes_text_and_hash_remain_exact() {
        let json = r#"{ "z":18446744073709551615, "a":{"n":1e9999,"n":2}, "unicode":"雪" }"#;
        let handle = StateCodecHandle::from_json_inner(format!(" \n{json}\t").as_bytes()).unwrap();
        assert_eq!(handle.json_bytes_inner(), json.as_bytes());
        assert_eq!(handle.json_inner(), json);
        assert_eq!(
            handle.hash_inner(),
            state_codec::state_hash(&state_codec::WireState::from_json(json.as_bytes()).unwrap())
                .to_string()
        );
        assert_eq!(handle.revision_inner(), None);
        let revisioned = handle.with_revision_inner(9_007_199_254_740_993);
        assert_eq!(revisioned.revision_inner(), Some(9_007_199_254_740_993));
        assert_eq!(handle.revision_inner(), None);
        assert_eq!(revisioned.json_bytes_inner(), handle.json_bytes_inner());
        assert_eq!(revisioned.hash_inner(), handle.hash_inner());
        let reassigned = revisioned.with_revision_inner(u64::MAX);
        assert_eq!(reassigned.revision_inner(), Some(u64::MAX));
        assert_eq!(revisioned.revision_inner(), Some(9_007_199_254_740_993));
        let revisioned_frame = state_codec_encode_inner(&reassigned, None).unwrap();
        let decoded = state_codec_decode_inner(&revisioned_frame, None).unwrap();
        assert_eq!(decoded.json_bytes_inner(), json.as_bytes());
        assert_eq!(decoded.hash_inner(), handle.hash_inner());
        assert_eq!(decoded.revision_inner(), Some(u64::MAX));
        let frame = state_codec_encode_inner(&handle, None).unwrap();
        assert_eq!(
            state_codec_decode_inner(&frame, None)
                .unwrap()
                .json_bytes_inner(),
            json.as_bytes()
        );
    }

    #[test]
    fn codec_cloned_baseline_survives_owned_transfer() {
        let retained = revisioned_handle(20, 9_007_199_254_740_993);
        let current = revisioned_handle(19, 9_007_199_254_740_994);
        let original = retained.json_bytes_inner();
        let original_hash = retained.hash_inner();
        let frame =
            state_codec_encode_inner(&current, Some(retained.clone_handle_inner())).unwrap();
        assert_frame_kind(&frame, "Delta");
        let decoded =
            state_codec_decode_inner(&frame, Some(retained.clone_handle_inner())).unwrap();
        assert_eq!(retained.json_bytes_inner(), original);
        assert_eq!(retained.hash_inner(), original_hash);
        assert_eq!(decoded.json_bytes_inner(), current.json_bytes_inner());
        assert_eq!(retained.revision_inner(), Some(9_007_199_254_740_993));
        assert_eq!(decoded.hash_inner(), current.hash_inner());
        assert_eq!(decoded.revision_inner(), current.revision_inner());
    }

    #[test]
    fn codec_revisioned_delta_chain_preserves_exact_bytes_hash_and_revision() {
        let first_revision = 9_007_199_254_740_993;
        let mut sender = revisioned_handle(20, first_revision);
        let full = state_codec_encode_inner(&sender, None).unwrap();
        assert_frame_kind(&full, "Full");
        let mut receiver = state_codec_decode_inner(&full, None).unwrap();
        assert_eq!(receiver.json_bytes_inner(), sender.json_bytes_inner());
        assert_eq!(receiver.hash_inner(), sender.hash_inner());
        assert_eq!(receiver.revision_inner(), Some(first_revision));

        for (life, revision) in [(19, first_revision + 1), (18, first_revision + 1)] {
            let current = revisioned_handle(life, revision);
            assert_ne!(sender.json_bytes_inner(), current.json_bytes_inner());
            let delta =
                state_codec_encode_inner(&current, Some(sender.clone_handle_inner())).unwrap();
            assert_frame_kind(&delta, "Delta");
            assert!(delta.len() < state_codec_encode_inner(&current, None).unwrap().len());
            receiver = state_codec_decode_inner(&delta, Some(receiver)).unwrap();
            assert_eq!(receiver.json_bytes_inner(), current.json_bytes_inner());
            assert_eq!(receiver.hash_inner(), current.hash_inner());
            assert_eq!(receiver.revision_inner(), Some(revision));
            sender = current;
        }
    }

    #[test]
    fn codec_hash_mismatches_preserve_retained_baselines_and_recover_with_full_then_delta() {
        let baseline = revisioned_handle(20, 41);
        let current = revisioned_handle(19, 42);
        let full = state_codec_encode_inner(&baseline, None).unwrap();
        let receiver = state_codec_decode_inner(&full, None).unwrap();
        let delta =
            state_codec_encode_inner(&current, Some(baseline.clone_handle_inner())).unwrap();
        assert_frame_kind(&delta, "Delta");
        let decoded =
            state_codec_decode_inner(&delta, Some(receiver.clone_handle_inner())).unwrap();
        assert_eq!(decoded.json_bytes_inner(), current.json_bytes_inner());
        assert_eq!(decoded.hash_inner(), current.hash_inner());
        assert_eq!(decoded.revision_inner(), Some(42));

        let wrong = revisioned_handle(21, 41);
        assert_ne!(wrong.hash_inner(), receiver.hash_inner());
        assert!(matches!(
            state_codec_decode_inner(&delta, Some(wrong.clone_handle_inner())),
            Err(state_codec::CodecError::BaseHashMismatch { .. })
        ));
        assert_eq!(
            wrong.json_bytes_inner(),
            revisioned_handle(21, 41).json_bytes_inner()
        );
        assert_eq!(wrong.revision_inner(), Some(41));

        let mut corrupted: serde_json::Value = serde_json::from_slice(&delta).unwrap();
        assert_eq!(corrupted["data"]["patch"]["state"]["set"]["life"], 19);
        corrupted["data"]["patch"]["state"]["set"]["life"] = serde_json::json!(18);
        let corrupted = serde_json::to_vec(&corrupted).unwrap();
        assert!(matches!(
            state_codec_decode_inner(&corrupted, Some(receiver.clone_handle_inner())),
            Err(state_codec::CodecError::ResultHashMismatch { .. })
        ));
        assert_eq!(receiver.json_bytes_inner(), baseline.json_bytes_inner());
        assert_eq!(receiver.hash_inner(), baseline.hash_inner());
        assert_eq!(receiver.revision_inner(), Some(41));

        let recovery = state_codec_encode_inner(&current, None).unwrap();
        assert_frame_kind(&recovery, "Full");
        let recovered = state_codec_decode_inner(&recovery, None).unwrap();
        assert_eq!(recovered.json_bytes_inner(), current.json_bytes_inner());
        assert_eq!(recovered.hash_inner(), current.hash_inner());
        assert_eq!(recovered.revision_inner(), Some(42));
        let next = revisioned_handle(18, 43);
        let resumed = state_codec_encode_inner(&next, Some(current.clone_handle_inner())).unwrap();
        assert_frame_kind(&resumed, "Delta");
        let decoded = state_codec_decode_inner(&resumed, Some(recovered)).unwrap();
        assert_eq!(decoded.json_bytes_inner(), next.json_bytes_inner());
        assert_eq!(decoded.hash_inner(), next.hash_inner());
        assert_eq!(decoded.revision_inner(), Some(43));
    }

    #[test]
    fn codec_malformed_json_and_frames_return_errors() {
        let valid = StateCodecHandle::from_json_inner(b"null").unwrap();
        let full = state_codec_encode_inner(&valid, None).unwrap();
        assert_eq!(
            state_codec_decode_inner(&full, None).unwrap().json_inner(),
            "null"
        );
        let baseline = revisioned_handle(20, 1);
        let current = revisioned_handle(19, 2);
        let delta =
            state_codec_encode_inner(&current, Some(baseline.clone_handle_inner())).unwrap();
        assert_frame_kind(&delta, "Delta");
        assert_eq!(
            state_codec_decode_inner(&delta, Some(baseline))
                .unwrap()
                .json_bytes_inner(),
            current.json_bytes_inner()
        );
        for bytes in [b"{".as_slice(), b"null garbage", b"\"\xff\""] {
            assert!(StateCodecHandle::from_json_inner(bytes).is_err());
        }
        for bytes in [
            b"{".as_slice(),
            br#"{"type":"Delta","data":{"state":{}}}"#,
            br#"{"type":"Full","data":{}}"#,
            br#"{"type":"Full","data":{"state":null}} trailing"#,
            b"\"\xff\"",
        ] {
            assert!(state_codec_decode_inner(bytes, None).is_err());
        }
    }

    #[test]
    fn viewer_codec_carries_marked_art_only_for_disclosed_faces() {
        let (mut state, [hand, _]) = install_hidden_state();
        let public = engine::game::zones::create_object(
            &mut state,
            CardId(903),
            PlayerId(0),
            "Forest".into(),
            Zone::Battlefield,
        );
        let marked = serde_json::json!({
            "set_code":"m21","collector_number":"272","automatic_art_catalog_version":1
        });
        let foretold = engine::game::zones::create_object(
            &mut state,
            CardId(904),
            PlayerId(0),
            "Foretold Forest".into(),
            Zone::Exile,
        );
        let object = state.objects.get_mut(&foretold).unwrap();
        object.face_down = true;
        object.foretold = true;
        for id in [public, hand, foretold] {
            let printing = serde_json::from_value(marked.clone()).unwrap();
            let object = state.objects.get_mut(&id).unwrap();
            object.printing =
                engine::types::display_only::DisplayOnly::new(Some(std::sync::Arc::new(printing)));
            object.base_printing = object.printing.clone();
        }
        GAME_STATE.with(|cell| cell.set(Some(state)));
        for viewer in [0, 1] {
            let wire: serde_json::Value =
                serde_json::from_str(&live_handle(Some(viewer)).json_inner()).unwrap();
            for carrier in ["printing", "base_printing"] {
                assert_eq!(wire["objects"][public.0.to_string()][carrier], marked);
                for id in [hand, foretold] {
                    let private = &wire["objects"][id.0.to_string()];
                    assert!(private.is_object());
                    if viewer == 0 {
                        assert_eq!(private[carrier], marked);
                    } else {
                        assert!(private.get(carrier).is_none());
                    }
                }
            }
        }
        clear_game_state();
    }

    mod transport {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../engine/tests/integration/choice_presentation/repeatable/transport.rs"
        ));
    }
    #[test]
    fn repeatable_transport() {
        use engine::types::actions::GameAction;
        use engine::types::game_state::GameState;
        use engine::types::interaction::InteractionSubmission;
        use engine::types::player::PlayerId;
        struct Hosted;
        impl transport::Transport for Hosted {
            fn install(&mut self, state: GameState) {
                clear_game_state();
                install_game_state(Some(state));
            }
            fn state(&self) -> GameState {
                with_installed_state(GameState::clone).unwrap()
            }
            fn act(&mut self, actor: PlayerId, action: GameAction) -> bool {
                matches!(
                    submit_action_inner(actor, action).unwrap(),
                    SubmittedAction::Applied { .. }
                )
            }
            fn submit(&mut self, actor: PlayerId, input: InteractionSubmission) -> bool {
                submit_interaction_inner(actor, input, Some(1))
                    .unwrap()
                    .is_ok()
            }
            fn view(&self, state: &GameState, seat: PlayerId) -> serde_json::Value {
                let filtered = filter_state_for_viewer(state, seat);
                let envelope =
                    serde_json::to_value(viewer_snapshot(state, &filtered, seat)).unwrap();
                let prompt = &envelope["state"]["derived"]["choice_presentation"];
                if seat == PlayerId(0) {
                    assert_eq!(
                        serde_json::to_value(local_seat_client_state(state)).unwrap()["derived"]
                            ["choice_presentation"],
                        *prompt
                    );
                }
                if matches!(
                    state.waiting_for,
                    engine::types::game_state::WaitingFor::OptionalEffectChoice { .. }
                ) {
                    for viewer in [None, Some(seat.0), Some(255)] {
                        let encoded = live_handle(viewer).json_inner();
                        // The codec carries only filtered state. The viewer
                        // snapshot above adds the derived presentation.
                        let projection = match viewer {
                            Some(id) => filter_state_for_viewer(state, PlayerId(id)),
                            None => {
                                engine::game::visibility::filter_state_for_unseated_viewer(state)
                            }
                        };
                        assert_eq!(encoded, serde_json::to_string(&projection).unwrap());
                        let native = serde_json::to_value(
                            engine::game::derived_views::ClientGameStateRef::wrap(
                                state,
                                viewer.map(PlayerId),
                            ),
                        )
                        .unwrap();
                        let derived = &native["derived"]["choice_presentation"];
                        if viewer == Some(seat.0) {
                            assert_eq!(derived, prompt);
                        } else {
                            assert!(derived.is_null());
                        }
                        assert!(!encoded.contains("printed_clause"));
                    }
                }
                prompt.clone()
            }
        }
        let db = std::sync::Arc::new(
            engine::database::card_db::CardDatabase::from_integration_fixture().unwrap(),
        );
        let mut host = Hosted;
        transport::run(&mut host, &db);
        clear_game_state();
    }
    #[test]
    fn kicker_transport() {
        use engine::game::derived_views::ClientGameStateRef;
        use engine::game::object_reads::Reader;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::ability::KickerVariant::{First, Second};
        use engine::types::ability::TargetRef;
        use engine::types::action_rejection::ActionRejectionCode;
        use engine::types::actions::GameAction;
        use engine::types::counter::CounterType;
        use engine::types::game_state::StackEntryKind;
        use engine::types::game_state::{CastPaymentMode, WaitingFor};
        use engine::types::interaction::InteractionSessionId;
        use engine::types::mana::{ManaColor, ManaType, ManaUnit};
        use engine::types::phase::Phase;
        use engine::types::zones::Zone;

        let db = std::sync::Arc::new(
            engine::database::card_db::CardDatabase::from_integration_fixture().unwrap(),
        );
        for (name, mana, controller, casualty) in [
            ("Agate Instigator", ManaColor::Red, P0, false),
            ("Agate Instigator", ManaColor::Red, P1, false),
            ("Whispers of the Muse", ManaColor::Blue, P0, false),
            ("Whispers of the Muse", ManaColor::Blue, P1, false),
            ("Pouncing Kavu", ManaColor::Red, P0, false),
            ("Burst Lightning", ManaColor::Red, P0, false),
            ("Burst Lightning", ManaColor::Red, P0, true),
            ("Burst Lightning", ManaColor::Red, P1, false),
            ("Blood Beckoning", ManaColor::Black, P0, false),
            ("Archangel of Wrath", ManaColor::White, P0, false),
            ("Everflowing Chalice", ManaColor::Blue, P0, false),
            ("Pouncing Kavu", ManaColor::Red, P1, false),
        ] {
            let fixed = match name {
                "Agate Instigator" => Some((
                    "Offspring",
                    "{1}{R}",
                    engine::types::ability::AdditionalCostOrigin::Offspring,
                    4,
                    2,
                )),
                "Whispers of the Muse" => Some((
                    "Buyback",
                    "{5}",
                    engine::types::ability::AdditionalCostOrigin::Other,
                    6,
                    1,
                )),
                _ => None,
            };
            let mut scenario = if controller == P0 && fixed.is_none() {
                GameScenario::new()
            } else {
                GameScenario::new_n_player(3, 42)
            };
            scenario.at_phase(Phase::PreCombatMain);
            let object_id = scenario.add_real_card(P0, name, Zone::Hand, &db);
            for color in [mana, mana, mana, mana, ManaColor::Red, ManaColor::Black] {
                scenario.add_basic_land(P0, if fixed.is_some() { mana } else { color });
            }
            let sacrifice = casualty.then(|| {
                scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, &db);
                scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db)
            });
            let targets = ["Silvercoat Lion", "Grizzly Bears"]
                .map(|n| scenario.add_real_card(P0, n, Zone::Graveyard, &db));
            let slaver = (controller == P1).then(|| {
                for seat in [P0, P1, PlayerId(2)] {
                    scenario.with_library_top(seat, &["Forest"; 3]);
                }
                scenario.with_mana_pool(
                    P1,
                    (0..4)
                        .map(|_| {
                            ManaUnit::new(
                                ManaType::Colorless,
                                engine::types::identifiers::ObjectId(0),
                                false,
                                vec![],
                            )
                        })
                        .collect(),
                );
                scenario.add_real_card(P1, "Mindslaver", Zone::Battlefield, &db)
            });
            let mut runner = scenario.build();
            engine::game::rehydrate_game_from_card_db(runner.state_mut(), &db);
            engine::game::install_card_db(runner.state_mut(), db.clone());
            engine::game::interaction::bind_interaction_authority(
                runner.state_mut(),
                InteractionSessionId("wire".into()),
            )
            .unwrap();
            if let Some(slaver) = slaver {
                runner.act(GameAction::PassPriority).unwrap();
                runner
                    .activate(slaver, 0)
                    .target_player(P0)
                    .pay_with(&[slaver])
                    .resolve();
                for _ in 0..3 {
                    runner.advance_to_end_step();
                    if matches!(
                        runner.state().waiting_for,
                        WaitingFor::DeclareAttackers { .. }
                    ) {
                        runner.declare_attackers(&[]).unwrap();
                        runner.advance_to_end_step();
                    }
                    runner.advance_to_phase(Phase::PreCombatMain);
                }
                assert_eq!(runner.state().active_player, P0);
                assert_eq!(runner.state().turn_decision_controller, Some(P1));
            }
            let card_id = runner.state().objects[&object_id].card_id;
            clear_game_state();
            install_game_state(Some(runner.state().clone()));
            let submit = |actor, action: GameAction| {
                let input = serde_json::from_value(serde_json::to_value(action).unwrap()).unwrap();
                match submit_action_inner(actor, input).unwrap() {
                    SubmittedAction::Applied { .. } => Ok(()),
                    SubmittedAction::Rejected { rejection } => Err(rejection.code),
                }
            };
            submit(
                controller,
                GameAction::CastSpell {
                    object_id,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            )
            .unwrap();
            if let Some(bears) = sacrifice {
                submit(controller, GameAction::DecideOptionalCost { index: 0 }).unwrap();
                let waiting = &with_installed_state(GameState::clone).unwrap().waiting_for;
                if let WaitingFor::PayCost { choices, .. } = waiting {
                    assert!(choices.contains(&bears));
                    submit(controller, GameAction::SelectCards { cards: vec![bears] }).unwrap();
                }
            }
            // A paid casualty is not a kick, so the target is asked before the kicker.
            if name == "Burst Lightning" {
                submit(
                    controller,
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    },
                )
                .unwrap();
            }
            let multikicker = name == "Everflowing Chalice";
            if name == "Archangel of Wrath" || multikicker {
                submit(controller, GameAction::DecideOptionalCost { index: 0 }).unwrap();
            }
            let state = &with_installed_state(GameState::clone).unwrap();
            for player in &state.players {
                let seat = player.id;
                let reference =
                    serde_json::to_value(ClientGameStateRef::wrap(state, Some(seat))).unwrap();
                let expected = &reference["derived"]["choice_presentation"];
                assert_eq!(expected.is_object(), seat == controller);
                if seat == controller {
                    for (i, amount) in [4, 2].into_iter().enumerate() {
                        let label = &expected["outcomes"][i]["label"];
                        if name == "Burst Lightning" && !casualty {
                            assert_eq!(label["damage_instruction"]["amount"], amount);
                        } else {
                            assert!(label.get("damage_instruction").is_none());
                        }
                        let decoded: engine::game::derived_views::ChoiceOutcomeLabel =
                            serde_json::from_value(label.clone()).unwrap();
                        assert_eq!(&serde_json::to_value(decoded).unwrap(), label);
                    }
                    if let Some((keyword, price, ..)) = fixed {
                        assert_eq!(
                            expected["question"],
                            serde_json::json!({"type":"PayKeywordCost","family":{"type":"Once","cost":{"type":keyword,"cost":engine::types::mana::parse_mtgjson_mana_cost(price)}}})
                        );
                        assert_eq!(expected["outcomes"][0]["label"]["type"], "Accept");
                        assert_eq!(expected["outcomes"][1]["label"]["type"], "Decline");
                    } else {
                        assert_eq!(expected["question"]["type"], "PayKicker");
                        assert_eq!(expected["outcomes"][1]["label"]["type"], "DeclineKicker");
                    }
                    assert!(expected["interaction_id"].is_string());
                }
                let filtered = filter_state_for_viewer(state, seat);
                let envelope =
                    serde_json::to_value(viewer_snapshot(state, &filtered, seat)).unwrap();
                if multikicker {
                    let prompt = &envelope["state"]["derived"]["choice_presentation"];
                    if seat == controller {
                        // CR 702.33c + CR 702.33d: another payment would be the second kick.
                        assert_eq!(
                            prompt["question"]["family"],
                            serde_json::json!({"type": "Repeatable", "declared": 1, "next_total": 2})
                        );
                    } else {
                        assert!(prompt.is_null());
                    }
                }
                assert_eq!(
                    &envelope["state"]["derived"]["choice_presentation"],
                    expected
                );
                if seat == PlayerId(0) {
                    let local = serde_json::to_value(local_seat_client_state(state)).unwrap();
                    assert_eq!(&local["derived"]["choice_presentation"], expected);
                }
            }
            if casualty {
                assert!(
                    matches!(&state.waiting_for, WaitingFor::OptionalCostChoice {pending_cast,..} if pending_cast.ability.context.additional_cost_paid)
                );
                continue;
            }
            if multikicker {
                submit(controller, GameAction::DecideOptionalCost { index: 1 }).unwrap();
                for seat in [P0, P1] {
                    submit(seat, GameAction::PassPriority).unwrap();
                }
                let resolved = with_installed_state(GameState::clone).unwrap();
                assert!(resolved.pending_cast.is_none());
                assert!(resolved.stack.is_empty());
                assert_eq!(resolved.waiting_for, WaitingFor::Priority { player: P0 });
                let chalice = &resolved.objects[&object_id];
                assert_eq!(chalice.zone, Zone::Battlefield);
                // CR 702.33d: Chalice counts the one declared kick on entry.
                assert_eq!(
                    chalice
                        .counters(Reader::Outside)
                        .get(&CounterType::Generic("charge".into())),
                    Some(&1)
                );
                continue;
            }
            for action in [
                GameAction::DecideOptionalCost { index: 0 },
                GameAction::DecideOptionalCost { index: 1 },
                GameAction::CancelCast,
            ] {
                install_game_state(Some(state.clone()));
                let other = if controller == P0 { P1 } else { P0 };
                assert_eq!(
                    submit(other, action.clone()),
                    Err(ActionRejectionCode::WrongPlayer)
                );
                assert_eq!(
                    with_installed_state(GameState::clone).unwrap().waiting_for,
                    state.waiting_for
                );
                submit(controller, action.clone()).unwrap();
                let accepted = matches!(action, GameAction::DecideOptionalCost { index: 0 });
                let bound =
                    if name == "Blood Beckoning" && !matches!(action, GameAction::CancelCast) {
                        let selected: Vec<_> = targets[..=usize::from(accepted)]
                            .iter()
                            .copied()
                            .map(TargetRef::Object)
                            .collect();
                        submit(
                            controller,
                            GameAction::SelectTargets {
                                targets: selected.clone(),
                            },
                        )
                        .unwrap();
                        selected
                    } else if name == "Burst Lightning" {
                        vec![TargetRef::Player(P1)]
                    } else {
                        vec![]
                    };
                let fork = with_installed_state(GameState::clone).unwrap();
                for player in &fork.players {
                    let filtered = filter_state_for_viewer(&fork, player.id);
                    let after =
                        serde_json::to_value(viewer_snapshot(&fork, &filtered, player.id)).unwrap();
                    assert!(after["state"]["derived"]
                        .get("choice_presentation")
                        .is_none());
                }
                assert_eq!(fork.waiting_for, WaitingFor::Priority { player: P0 });
                assert!(fork.pending_cast.is_none());
                let spell = &fork.objects[&object_id];
                if matches!(action, GameAction::CancelCast) {
                    assert_eq!(spell.zone, Zone::Hand);
                    assert!(spell.kickers_paid.is_empty());
                    assert!(fork.stack.is_empty());
                    continue;
                }
                let expected: &[_] =
                    match (name == "Archangel of Wrath", accepted && fixed.is_none()) {
                        (true, true) => &[First, Second],
                        (true, false) | (false, true) => &[First],
                        (false, false) => &[],
                    };
                assert_eq!(spell.zone, Zone::Stack);
                assert_eq!(spell.kickers_paid, expected);
                assert_eq!(fork.stack.len(), 1);
                let entry = &fork.stack[0];
                assert_eq!(entry.source_id, object_id);
                let StackEntryKind::Spell {
                    ability,
                    actual_mana_spent,
                    ..
                } = &entry.kind
                else {
                    panic!("expected spell")
                };
                if let Some((_, _, origin, yes, no)) = fixed {
                    assert_eq!(*actual_mana_spent, if accepted { yes } else { no });
                    if origin == engine::types::ability::AdditionalCostOrigin::Other {
                        assert!(ability.is_some(), "draw spell has an ability");
                    }
                    if let Some(resolved) = ability {
                        assert_eq!(
                            resolved.context.additional_cost_payments,
                            spell.additional_cost_payments
                        );
                    }
                    assert_eq!(spell.additional_cost_payments.len(), usize::from(accepted));
                    if accepted {
                        assert_eq!(
                            spell.additional_cost_payments[0],
                            engine::types::ability::AdditionalCostInstancePayment::new(origin, 1)
                        );
                    }
                }
                if let Some(ability) = ability {
                    assert_eq!(ability.context.kickers_paid, expected);
                }
                assert_eq!(
                    ability.as_ref().map_or(&[][..], |a| a.targets.as_slice()),
                    bound
                );
            }
        }
        clear_game_state();
    }

    #[test]
    fn viewer_codec_never_emits_private_printed_clauses() {
        use engine::types::ability::{
            AbilityDefinition, AbilityKind, Effect, PrintedClause, PrintedProducer,
        };
        let (mut state, _) = install_hidden_state();
        let id = engine::game::zones::create_object(
            &mut state,
            CardId(903),
            PlayerId(0),
            "Public".into(),
            Zone::Battlefield,
        );
        let mut child = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
        child.printed_clause =
            engine::types::display_only::DisplayOnly::new(Some(Box::new(PrintedClause {
                face_name: "Public".into(),
                producer: PrintedProducer::Spell(0),
                depth: 1,
                fragment: "private sentinel".into(),
            })));
        let root = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp).sub_ability(child);
        std::sync::Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(root);
        assert!(state_codec::WireState::from_game_state(&state)
            .unwrap()
            .as_json()
            .contains("private sentinel"));
        GAME_STATE.with(|cell| cell.set(Some(state)));
        for viewer in [None, Some(0), Some(1), Some(255)] {
            let json = live_handle(viewer).json_inner();
            assert!(json.contains("Public"));
            assert!(!json.contains("printed_clause") && !json.contains("private sentinel"));
        }
        clear_game_state();

        use engine::game::combat::AttackTarget;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::WaitingFor;
        use engine::types::phase::Phase;

        let db = engine::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let mut scenario = GameScenario::new();
        scenario
            .at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest"]);
        scenario.add_real_card(P0, "Bident of Thassa", Zone::Battlefield, &db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), std::sync::Arc::new(db));
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(bears, AttackTarget::Player(P1))])
            .unwrap();
        runner.advance_to_phase(Phase::DeclareBlockers);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            runner.declare_blockers(&[]).unwrap();
        }
        runner.combat_damage();
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P1), 18);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));

        assert!(state_codec::WireState::from_game_state(runner.state())
            .unwrap()
            .as_json()
            .contains("printed_clause"));
        GAME_STATE.with(|cell| cell.set(Some(runner.state().clone())));
        for viewer in [None, Some(0), Some(1), Some(255)] {
            let json = live_handle(viewer).json_inner();
            assert!(json.contains("Bident of Thassa"));
            assert!(!json.contains("printed_clause"));

            let viewer = viewer.map(PlayerId);
            let mut envelopes =
                vec![
                    serde_json::to_value(engine::game::derived_views::ClientGameStateRef::wrap(
                        runner.state(),
                        viewer,
                    ))
                    .unwrap(),
                ];
            // The helpers behind `get_game_state` and `get_viewer_snapshot_js`.
            if viewer == Some(P0) {
                envelopes
                    .push(serde_json::to_value(local_seat_client_state(runner.state())).unwrap());
            }
            if let Some(seat @ (P0 | P1)) = viewer {
                let filtered = filter_state_for_viewer(runner.state(), seat);
                let snapshot =
                    serde_json::to_value(viewer_snapshot(runner.state(), &filtered, seat)).unwrap();
                assert!(!snapshot.to_string().contains("printed_clause"));
                envelopes.push(snapshot["state"].clone());
            }
            for wire in envelopes {
                assert!(!wire.to_string().contains("printed_clause"));
                if viewer == Some(P0) {
                    assert_eq!(
                        wire["derived"]["choice_presentation"]["rules_text"],
                        serde_json::json!({
                            "before": "Whenever a creature you control deals combat damage to a player, ",
                            "highlighted": "you may draw a card.",
                            "after": "\n{1}{U}, {T}: Creatures your opponents control attack this turn if able."
                        })
                    );
                } else {
                    assert!(
                        wire.pointer("/derived/choice_presentation").is_none(),
                        "{viewer:?}"
                    );
                }
            }
        }
        let top = runner.state().library_of(PlayerId(0))[0];
        runner
            .act(engine::types::actions::GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        assert!(runner.state().players[0].hand.contains(&top));
        clear_game_state();
    }

    #[test]
    fn codec_uninitialized_viewer_returns_no_handle_without_installing_game() {
        clear_game_state();
        assert!(state_codec_for_viewer_inner(None).unwrap().is_none());
        assert!(state_codec_for_viewer_inner(Some(0)).unwrap().is_none());
        assert!(GAME_STATE.with(|cell| cell.take().is_none()));
        let (installed, _) = install_hidden_state();
        for viewer in [None, Some(0)] {
            let handle = state_codec_for_viewer_inner(viewer).unwrap().unwrap();
            assert_eq!(handle.revision_inner(), Some(installed.state_revision));
            let filtered = match viewer {
                Some(viewer) => filter_state_for_viewer(&installed, PlayerId(viewer)),
                None => engine::game::visibility::filter_state_for_unseated_viewer(&installed),
            };
            assert_eq!(
                handle.json_bytes_inner(),
                serde_json::to_vec(&filtered).unwrap()
            );
        }
        clear_game_state();
    }
}

/// Get the legal actions, auto-pass recommendation, spell costs, and the CR 118.3
/// "can't pay this cost right now" read-out for the current game state.
/// Returns `{ actions: GameAction[], autoPassRecommended: boolean, spellCosts: Record<string, ManaCost>,
/// activationBlockReasons: Record<string, AbilityBlockEntry[]> }`.
#[wasm_bindgen]
pub fn get_legal_actions_js() -> JsValue {
    match with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        // Seat-agnostic: carries no seat-only action (Dandan `FreeReveal`); a
        // surface serving a seat calls `get_legal_actions_for_viewer_js`.
        let (actions, spell_costs, legal_actions_by_object) = legal_actions_full(state);
        let auto_pass = auto_pass_recommended(state, &actions);
        let end_continuous_effect_offers = end_continuous_effect_offers(&actions);
        let mana_payment_shortcut_actions =
            engine::ai_support::mana_payment_shortcut_actions(state, &legal_actions_by_object);
        to_js(&LegalActionsResult {
            actions,
            auto_pass_recommended: auto_pass,
            end_continuous_effect_offers,
            mana_payment_shortcut_actions,
            spell_costs: object_id_record(spell_costs),
            legal_actions_by_object: object_id_record(
                engine::game::interaction::object_action_payloads(&legal_actions_by_object),
            ),
            // CR 117.1: the UNSCOPED sibling is correct here and only here —
            // this entry point takes no viewer and has no client consumer. Every
            // transport serving a seat must call `activation_block_reasons_for_viewer`.
            activation_block_reasons: object_id_record(
                engine::ai_support::activation_block_reasons(state),
            ),
            stuck_diagnostic: engine::ai_support::stuck_decision_diagnostic(state),
            viewer_interaction: engine::game::interaction::derive_viewer_interaction(
                state,
                state,
                state.active_player,
            ),
        })
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Viewer-scoped legal actions. Returns the same shape as `get_legal_actions_js`
/// but empty when the viewer is not the player currently expected to act. Used
/// by the P2P host to broadcast per-guest legal-action payloads without leaking
/// game logic into the transport adapter.
#[wasm_bindgen]
pub fn get_legal_actions_for_viewer_js(player_id: u32) -> JsValue {
    match with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        to_js(&legal_actions_result_for_viewer(
            state,
            PlayerId(player_id as u8),
        ))
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Read-only preview of cast-time target slots for a currently castable spell.
/// Returns `[]` for uncastable, untargeted, or target-ambiguous casts.
#[wasm_bindgen]
pub fn legal_targets_for_castable_js(object_id: u32) -> JsValue {
    match with_state(|state| {
        let slots = if let WaitingFor::Priority { player } = &state.waiting_for {
            let probe = engine::game::casting::PriorityCastProbe::new(state, *player);
            engine::game::casting::legal_target_slots_for_castable_spell_with_probe(
                probe.state(),
                *player,
                ObjectId(object_id as u64),
                Some(&probe),
            )
        } else {
            Vec::new()
        };
        to_js(&slots)
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Batch variant for hover/drag clients that need previews for many castable
/// cards. The engine flushes layers once and reuses that snapshot for every id.
#[wasm_bindgen]
pub fn legal_targets_for_castables_js(object_ids: JsValue) -> JsValue {
    let object_ids: Vec<u32> = serde_wasm_bindgen::from_value(object_ids).unwrap_or_default();
    match with_state(|state| {
        let object_ids = object_ids
            .into_iter()
            .map(|id| ObjectId(id as u64))
            .collect::<Vec<_>>();
        let slots =
            engine::game::casting::legal_target_slots_for_castable_spells(state, object_ids);
        to_js(&slots)
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Combined filtered-state + viewer-scoped legal-actions snapshot. Collapses
/// two WASM round-trips into one for the P2P host broadcast loop. Field names
/// match `LegalActionsResult` so the existing `legalActionsToWire` helper on
/// the TS side accepts it via structural typing.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewerSnapshot<'a> {
    state: engine::game::derived_views::ClientGameStateRef<'a>,
    actions: Vec<GameAction>,
    auto_pass_recommended: bool,
    end_continuous_effect_offers: Vec<GameAction>,
    mana_payment_shortcut_actions: Vec<GameAction>,
    spell_costs: BTreeMap<String, ManaCost>,
    legal_actions_by_object: BTreeMap<String, Vec<engine::game::interaction::ObjectActionPayload>>,
    /// CR 118.3: mirrored from `LegalActionsResult` — see the doc there.
    activation_block_reasons: BTreeMap<String, Vec<engine::types::ability::AbilityBlockEntry>>,
    /// Engine-level progress-wedge diagnostic: non-fatal signal that an owed
    /// decision has no legal action for any authorized submitter (an engine
    /// anomaly, not a rules outcome). `None` normally.
    #[serde(skip_serializing_if = "Option::is_none")]
    stuck_diagnostic: Option<engine::ai_support::StuckDecisionDiagnostic>,
    viewer_interaction: engine::types::interaction::ViewerInteraction,
}

/// ViewerSnapshot plus the event slice that belongs to the same caller-owned
/// transition. Keeping this as a distinct wire type preserves the legacy
/// state-only endpoint while making event filtering an engine-owned operation.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewerTransitionSnapshot<'a> {
    #[serde(flatten)]
    snapshot: ViewerSnapshot<'a>,
    events: Vec<GameEvent>,
}

fn legal_actions_result_for_viewer(state: &GameState, viewer: PlayerId) -> LegalActionsResult {
    let (actions, spell_costs, legal_actions_by_object) = legal_actions_for_viewer(state, viewer);
    let auto_pass_recommended = auto_pass_recommended_for_viewer(state, viewer, &actions);
    let end_continuous_effect_offers = end_continuous_effect_offers(&actions);
    let mana_payment_shortcut_actions =
        engine::ai_support::mana_payment_shortcut_actions(state, &legal_actions_by_object);
    LegalActionsResult {
        actions,
        auto_pass_recommended,
        end_continuous_effect_offers,
        mana_payment_shortcut_actions,
        spell_costs: object_id_record(spell_costs),
        legal_actions_by_object: object_id_record(
            engine::game::interaction::object_action_payloads(&legal_actions_by_object),
        ),
        // CR 117.1: viewer-scoped sibling — empty for a viewer without action
        // authority, mirroring `legal_actions_for_viewer` above.
        activation_block_reasons: object_id_record(
            engine::ai_support::activation_block_reasons_for_viewer(state, viewer),
        ),
        stuck_diagnostic: engine::ai_support::stuck_decision_diagnostic(state),
        viewer_interaction: engine::game::interaction::derive_viewer_interaction(
            state, state, viewer,
        ),
    }
}

fn viewer_snapshot<'a>(
    state: &GameState,
    filtered: &'a GameState,
    viewer: PlayerId,
) -> ViewerSnapshot<'a> {
    let legal = legal_actions_result_for_viewer(state, viewer);
    let viewer_interaction =
        engine::game::interaction::derive_viewer_interaction(state, filtered, viewer);
    ViewerSnapshot {
        state: engine::game::derived_views::ClientGameStateRef::wrap_filtered(
            state,
            filtered,
            Some(viewer),
        ),
        actions: legal.actions,
        auto_pass_recommended: legal.auto_pass_recommended,
        end_continuous_effect_offers: legal.end_continuous_effect_offers,
        mana_payment_shortcut_actions: legal.mana_payment_shortcut_actions,
        spell_costs: legal.spell_costs,
        legal_actions_by_object: legal.legal_actions_by_object,
        activation_block_reasons: legal.activation_block_reasons,
        stuck_diagnostic: legal.stuck_diagnostic,
        viewer_interaction,
    }
}

fn viewer_player_id(player_id: u32) -> Result<PlayerId, String> {
    u8::try_from(player_id)
        .map(PlayerId)
        .map_err(|_| format!("INVALID_VIEWER_ID: {player_id} exceeds u8 range"))
}

fn viewer_transition_snapshot<'a>(
    state: &GameState,
    filtered: &'a GameState,
    viewer: PlayerId,
    events: &[GameEvent],
) -> ViewerTransitionSnapshot<'a> {
    ViewerTransitionSnapshot {
        snapshot: viewer_snapshot(state, filtered, viewer),
        events: filter_events_for_viewer(events, state, viewer),
    }
}

#[cfg(test)]
mod viewer_priority_tests {
    use super::*;
    use engine::types::format::FormatConfig;
    use engine::types::game_state::{PriorityPassingMode, WaitingFor};
    use engine::types::phase::Phase;

    #[test]
    fn viewer_snapshot_publishes_own_touch_only_to_the_touch_actor() {
        use engine::game::engine::apply;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::actions::GameAction;
        use engine::types::identifiers::ObjectIncarnationRef;
        use engine::types::un_actions::UnAction;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bile = scenario
            .add_creature_from_oracle(
                P0,
                "Vile Bile",
                2,
                2,
                "Whenever a player's skin or fingernail touches this creature, that player loses 2 life.",
            )
            .id();
        let mut runner = scenario.build();
        for seat in [P0, P1] {
            apply(
                runner.state_mut(),
                seat,
                GameAction::UnAction {
                    action: UnAction::SetEnabled { enabled: true },
                },
            )
            .expect("opt in");
        }
        let incarnation = runner.state().objects[&bile].incarnation;
        let pressed_revision = runner.state().state_revision;
        apply(
            runner.state_mut(),
            P0,
            GameAction::UnAction {
                action: UnAction::TouchObject {
                    target: ObjectIncarnationRef::of(bile, incarnation),
                },
            },
        )
        .expect("the touch applies");

        let state = runner.state();
        let filtered_p0 = filter_state_for_viewer(state, P0);
        let p0 = serde_json::to_value(viewer_snapshot(state, &filtered_p0, P0))
            .expect("viewer snapshot serializes");
        let own = &p0["state"]["derived"]["own_touch"];
        assert_eq!(own["target"]["object_id"], bile.0);
        assert_eq!(own["target"]["incarnation"], incarnation);
        assert_eq!(own["from_revision"], pressed_revision);

        let filtered_p1 = filter_state_for_viewer(state, P1);
        let p1 = serde_json::to_value(viewer_snapshot(state, &filtered_p1, P1))
            .expect("viewer snapshot serializes");
        assert!(p1["state"]["derived"].get("own_touch").is_none());
    }

    #[test]
    fn viewer_result_routes_turn_control_recommendation_only_to_controller() {
        let controller = PlayerId(0);
        let controlled = PlayerId(1);
        let mut state = GameState::new_two_player(19);
        state.active_player = controlled;
        state.phase = Phase::End;
        state.waiting_for = WaitingFor::Priority { player: controlled };
        state.priority_player = controller;
        state.turn_decision_controller = Some(controller);
        state
            .priority_passing_modes
            .insert(controller, PriorityPassingMode::SkipLowUseWindows);

        let controller_result = legal_actions_result_for_viewer(&state, controller);
        assert!(
            controller_result
                .actions
                .iter()
                .any(|action| matches!(action, GameAction::PassPriority)),
            "the authorized controller must receive the controlled seat's priority actions"
        );
        assert!(controller_result.auto_pass_recommended);

        let controlled_result = legal_actions_result_for_viewer(&state, controlled);
        assert!(controlled_result.actions.is_empty());
        assert!(
            auto_pass_recommended(&state, &controlled_result.actions),
            "reach guard: the unscoped recommendation would leak true to the controlled viewer"
        );
        assert!(
            !controlled_result.auto_pass_recommended,
            "the controlled viewer is not authorized to act and must receive false"
        );

        let controller_filtered = filter_state_for_viewer(&state, controller);
        let controller_snapshot =
            viewer_transition_snapshot(&state, &controller_filtered, controller, &[]);
        assert!(controller_snapshot
            .snapshot
            .actions
            .iter()
            .any(|action| matches!(action, GameAction::PassPriority)));
        assert!(controller_snapshot.snapshot.viewer_interaction.can_submit);

        let controlled_filtered = filter_state_for_viewer(&state, controlled);
        let controlled_snapshot =
            viewer_transition_snapshot(&state, &controlled_filtered, controlled, &[]);
        assert!(controlled_snapshot.snapshot.actions.is_empty());
        assert!(!controlled_snapshot.snapshot.viewer_interaction.can_submit);
    }

    #[test]
    fn local_debug_permission_is_explicit_but_non_sandbox_p2p_stays_empty() {
        let mut local = GameState::new(FormatConfig::standard(), 2, 42);
        initialize_debug_permissions(&mut local, false);
        assert!(local.debug_mode);
        assert!(local.debug_permitted.contains(&PlayerId(0)));
        assert!(!local.debug_permitted.contains(&PlayerId(1)));

        let mut p2p = GameState::new(FormatConfig::standard(), 2, 42);
        initialize_debug_permissions(&mut p2p, true);
        assert!(p2p.debug_mode);
        assert!(
            p2p.debug_permitted.is_empty(),
            "normal P2P must not receive the debug-library capability"
        );
    }

    #[test]
    fn viewer_transition_projects_hidden_state_and_filters_face_down_exile_events() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(1);
        let card = engine::game::zones::create_object(
            &mut state,
            engine::types::identifiers::CardId(7),
            owner,
            "Hidden Exile".to_string(),
            engine::types::zones::Zone::Exile,
        );
        {
            let object = state.objects.get_mut(&card).expect("created object");
            object.face_down = true;
            object.foretold = true;
        }
        let record = state.objects[&card].snapshot_for_zone_change(
            card,
            Some(engine::types::zones::Zone::Library),
            engine::types::zones::Zone::Exile,
        );
        let events = vec![
            GameEvent::CardDrawn {
                player_id: owner,
                object_id: card,
                nth_in_turn: 1,
                nth_in_step: 1,
            },
            GameEvent::ZoneChanged {
                object_id: card,
                from: Some(engine::types::zones::Zone::Library),
                to: engine::types::zones::Zone::Exile,
                record: Box::new(record),
            },
        ];

        let opponent = PlayerId(0);
        let opponent_filtered = filter_state_for_viewer(&state, opponent);
        let opponent_snapshot =
            viewer_transition_snapshot(&state, &opponent_filtered, opponent, &events);
        assert_eq!(opponent_snapshot.events, Vec::<GameEvent>::new());
        assert_eq!(
            opponent_snapshot.snapshot.state.state().objects[&card].name,
            "Hidden Card"
        );

        let owner_filtered = filter_state_for_viewer(&state, owner);
        let owner_snapshot = viewer_transition_snapshot(&state, &owner_filtered, owner, &events);
        assert_eq!(owner_snapshot.events, events);
        assert_eq!(
            owner_snapshot.snapshot.state.state().objects[&card].name,
            "Hidden Exile"
        );

        let legacy = serde_json::to_value(&opponent_snapshot.snapshot)
            .expect("legacy viewer snapshot serializes");
        assert!(legacy.get("events").is_none());
        let transition = serde_json::to_value(&opponent_snapshot)
            .expect("viewer transition snapshot serializes");
        assert_eq!(transition["events"], serde_json::json!([]));
        assert!(transition.get("state").is_some());
    }

    mod counter_recipient_board {
        include!("../../engine/tests/fixtures/counter_recipient_board.rs");
    }

    /// CR 400.7 + CR 708.5: the snapshot each viewer is sent, as it is serialized.
    #[test]
    fn viewer_transition_carries_counter_recipient_incarnation_without_hidden_names() {
        let db = engine::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let board = counter_recipient_board::board(&db);
        let turn_controller = PlayerId(2);
        for (state, controller) in [
            (board.state.clone(), None),
            (board.controlled_by(turn_controller), Some(turn_controller)),
        ] {
            for viewer in [0, 1, 2, 3, 255] {
                let viewer = viewer_player_id(viewer).unwrap();
                let filtered = filter_state_for_viewer(&state, viewer);
                let sent = serde_json::to_value(viewer_transition_snapshot(
                    &state,
                    &filtered,
                    viewer,
                    &board.events,
                ))
                .unwrap();
                board.assert_view(
                    viewer,
                    viewer == PlayerId(0) || Some(viewer) == controller,
                    &sent["events"],
                    &sent["state"]["state"],
                );
            }
        }
    }

    #[test]
    fn viewer_transition_rejects_unrepresentable_viewer_ids() {
        assert_eq!(viewer_player_id(255), Ok(PlayerId(255)));
        assert_eq!(
            viewer_player_id(256),
            Err("INVALID_VIEWER_ID: 256 exceeds u8 range".to_string())
        );
    }
}

#[wasm_bindgen]
pub fn get_viewer_snapshot_js(player_id: u32) -> JsValue {
    match with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let viewer = PlayerId(player_id as u8);
        let filtered = filter_state_for_viewer(state, viewer);
        to_js(&viewer_snapshot(state, &filtered, viewer))
    }) {
        Ok(val) => val,
        Err(_) => JsValue::NULL,
    }
}

/// Combined viewer projection and event slice for one engine transition.
/// Unlike the legacy state-only endpoint, this path validates the viewer id
/// before narrowing it to the engine's representable PlayerId domain.
#[wasm_bindgen]
pub fn get_viewer_transition_snapshot_js(player_id: u32, events: JsValue) -> JsValue {
    let events: Vec<GameEvent> = match serde_wasm_bindgen::from_value(events) {
        Ok(events) => events,
        Err(error) => return JsValue::from_str(&format!("INVALID_TRANSITION_EVENTS: {error}")),
    };
    let viewer = match viewer_player_id(player_id) {
        Ok(viewer) => viewer,
        Err(error) => return JsValue::from_str(&error),
    };

    match with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let filtered = filter_state_for_viewer(state, viewer);
        to_js(&viewer_transition_snapshot(
            state, &filtered, viewer, &events,
        ))
    }) {
        Ok(value) => value,
        Err(_) => JsValue::NULL,
    }
}

/// Issue #5468: non-mutating dry-run of `action` for `actor`. Runs the action on
/// a throwaway clone (the live `GAME_STATE` is never touched) and returns the
/// PUBLIC deltas — life-total changes, public-zone object transitions, created
/// tokens, and objects that ceased to exist — a viewer could observe, for
/// hover-preview UX ("this kills that", "you take 4").
///
/// Hidden-zone movements never leak: the diff is taken over
/// `filter_state_for_viewer` snapshots (so any identity the viewer can't see is
/// already redacted), AND a transition is surfaced only when at least one
/// endpoint is a public zone (see `engine::game::preview`), so a fully-hidden
/// hand↔library draw is elided even for the acting player's opponents. Returns
/// an error string when `action` is malformed or illegal in the current state.
#[wasm_bindgen]
pub fn preview_action_js(actor: u8, action: JsValue) -> JsValue {
    let action: GameAction = match serde_wasm_bindgen::from_value(action) {
        Ok(a) => a,
        Err(_) => {
            return rejected_action_outcome(ActionRejection::new(
                ActionRejectionCode::InvalidAction,
            ))
        }
    };
    let actor = PlayerId(actor);
    match with_state(|state| action_outcome(preview_action_with_rejection(state, actor, &action))) {
        Ok(outcome) => outcome,
        Err(e) => e,
    }
}

/// Non-mutating automatic spell-payment preview. The engine simulates the
/// exact, currently legal `CastSpell` action and returns the permanent ids that
/// produced mana before that spell was committed to the stack. It returns an
/// empty array when the cast needs another choice before payment can be final.
#[wasm_bindgen]
pub fn preview_mana_payment_js(actor: u8, action: JsValue) -> JsValue {
    let action: GameAction = match serde_wasm_bindgen::from_value(action) {
        Ok(action) => action,
        Err(_) => {
            return rejected_action_outcome(ActionRejection::new(
                ActionRejectionCode::InvalidAction,
            ))
        }
    };

    match with_state(|state| {
        preview_auto_payment_sources_with_rejection(state, PlayerId(actor), &action)
    }) {
        Ok(result) => action_outcome(result),
        Err(error) => error,
    }
}

/// Current stack pressure bucket for animation pacing (Normal/Elevated/Rapid/Instant).
/// Not a rules concept — presentation policy owned by the engine for consistency
/// across browser/desktop/server consumers. Returned as a string to avoid
/// tsify enum-sharing overhead; frontend maps the string to a multiplier.
#[wasm_bindgen]
pub fn get_stack_pressure() -> JsValue {
    match with_state(|state| {
        let s = match engine::game::stack::stack_pressure(state) {
            engine::game::stack::StackPressure::Normal => "Normal",
            engine::game::stack::StackPressure::Elevated => "Elevated",
            engine::game::stack::StackPressure::Rapid => "Rapid",
            engine::game::stack::StackPressure::Instant => "Instant",
        };
        JsValue::from_str(s)
    }) {
        Ok(v) => v,
        Err(_) => JsValue::NULL,
    }
}

// `get_stack_display_groups` and `get_commander_damage_received` were both
// retired when their grouping moved into the authoritative
// `ClientGameState.derived` wire envelope produced by `get_game_state` /
// `get_filtered_game_state`. Leaving the standalone exports alongside would
// have created two paths to the same derived value — "duplicate logic
// across adapters" per CLAUDE.md — and the async RPC path also required a
// generation-counter race guard on the frontend to survive rapid stack
// mutations. Riding the same snapshot that carries `state.stack` makes the
// grouping atomically consistent with the stack it describes.
// See `engine::game::derived_views`.

/// Returns the engine-typed catalog of debug-spawnable token presets,
/// loaded from `crates/phase-ast/data/known-tokens.toml`. Read by the debug UI
/// to populate the Create Token dropdown — frontend never derives this list.
#[wasm_bindgen]
pub fn list_token_presets_js() -> JsValue {
    let presets = engine::game::token_presets::known_token_presets();
    to_js(presets)
}

/// Export the current game state as a JSON string.
/// Used for saves and to transfer state to AI workers for root parallelism.
/// The text stays exact through `JSON.parse` and `JSON.stringify`.
#[wasm_bindgen]
pub fn export_game_state_json() -> Result<String, JsValue> {
    with_state_mut(serialize_trusted_game_state)?.map_err(|error| JsValue::from_str(&error))
}

fn serialize_trusted_game_state(state: &mut GameState) -> Result<String, String> {
    state.capture_rng_word_pos();
    js_safe_json::to_string(&TrustedGameStateEnvelope::capture(state.clone()))
        .map_err(|error| format!("Failed to serialize GameState: {error}"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalGamePosition {
    installation: String,
    position: String,
    scope: Option<String>,
    resumable: bool,
    game_number: u8,
    turn_number: u32,
}

fn describe_local_game(state: &GameState) -> Result<LocalGamePosition, String> {
    let installation = LOCAL_INSTALLATION
        .with(Cell::get)
        .ok_or_else(|| NOT_INITIALIZED_ERR.to_string())?;
    let installation = format!("{installation:032x}");
    let boundary = state.local_checkpoint_boundary();
    Ok(LocalGamePosition {
        position: format!("{installation}:{}", state.state_revision),
        scope: boundary
            .playable
            .then(|| format!("{installation}:{}", boundary.game_number)),
        installation,
        resumable: boundary.resumable,
        game_number: boundary.game_number,
        turn_number: boundary.turn_number,
    })
}

fn local_game_position_inner() -> Result<Option<LocalGamePosition>, String> {
    if is_multiplayer_mode() {
        return Ok(None);
    }
    with_installed_state(describe_local_game)?.map(Some)
}

/// Runtime checkpoint context for the browser-local adapter only.
#[wasm_bindgen]
pub fn local_game_position() -> Result<JsValue, JsValue> {
    Ok(to_js(
        &local_game_position_inner().map_err(|error| JsValue::from_str(&error))?,
    ))
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum LocalCheckpointCapture {
    Captured {
        context: LocalGamePosition,
        json: String,
    },
    Stale,
}

fn capture_local_checkpoint_inner(
    expected_position: Option<&str>,
) -> Result<LocalCheckpointCapture, String> {
    if is_multiplayer_mode() {
        return Err("Local checkpoint capture is unavailable in a hosted game".into());
    }
    with_installed_state_mut(|state| {
        let context = describe_local_game(state)?;
        if expected_position.is_some_and(|expected| context.position != expected) {
            return Ok(LocalCheckpointCapture::Stale);
        }
        Ok(LocalCheckpointCapture::Captured {
            context,
            json: serialize_trusted_game_state(state)?,
        })
    })?
}

/// Capture trusted bytes and the position they describe in one engine call.
#[wasm_bindgen]
pub fn capture_local_checkpoint(expected_position: Option<String>) -> Result<JsValue, JsValue> {
    Ok(to_js(
        &capture_local_checkpoint_inner(expected_position.as_deref())
            .map_err(|error| JsValue::from_str(&error))?,
    ))
}

fn eligible_local_checkpoints_inner(checkpoints: &[String]) -> Result<Vec<usize>, String> {
    let Some(context) = local_game_position_inner()? else {
        return Ok(Vec::new());
    };
    if context.scope.is_none() {
        return Ok(Vec::new());
    }
    Ok(checkpoints
        .iter()
        .enumerate()
        .filter_map(|(index, json)| {
            let prepared = prepare_restored_game_state(json).ok()?;
            let boundary = prepared.state.local_checkpoint_boundary();
            (boundary.playable && boundary.game_number == context.game_number).then_some(index)
        })
        .collect())
}

/// Classify stored checkpoints from the resumed game's own persistence key.
#[wasm_bindgen]
pub fn eligible_local_checkpoints(checkpoints: JsValue) -> Result<JsValue, JsValue> {
    let checkpoints: Vec<String> = serde_wasm_bindgen::from_value(checkpoints)?;
    Ok(to_js(
        &eligible_local_checkpoints_inner(&checkpoints)
            .map_err(|error| JsValue::from_str(&error))?,
    ))
}

fn rehydrate_restored_state_from_card_db(state: &mut GameState) -> Result<(), String> {
    CARD_DB.with(|cell| {
        let db = cell.borrow();
        let db = db.as_ref().ok_or_else(|| {
            "Cannot restore game state: card database is not loaded. Call load_card_database first."
                .to_string()
        })?;
        rehydrate_game_from_card_db_with_finalization(
            state,
            db,
            CardDbRehydrationFinalization::Defer,
        );
        // `card_db` is `#[serde(skip)]`, so a restored state arrives without a
        // draw source. Reinstall it or the Momir emblem silently makes nothing.
        engine::game::install_card_db(state, std::sync::Arc::clone(db));
        Ok(())
    })
}

fn decode_and_rehydrate_restored_game_state(
    json_str: &str,
    restore_runtime: impl FnOnce(&mut GameState) -> Result<(), String>,
) -> Result<DecodedRestoredGameState, String> {
    let restored = prepare_restored_game_state(json_str)?;
    let debug_permitted_was_serialized = restored.debug_permitted_was_serialized;
    let mut state = restored
        .state
        .finalize_after_rehydration(|state| {
            // Keep the generic decode body compatible with legacy local undo
            // and localStorage restores. The P2P resume caller uses the
            // per-caller `restore_runtime` hook to validate the restored seat
            // count before installing state that can be broadcast to guests
            // (Issue #8692); widening the format bounds would instead make
            // the saved config fail its own deserialization admission gate.
            rehydrate_restored_state_from_card_db(state)?;
            restore_runtime(state)?;
            Ok(())
        })
        .map_err(|error| format!("Failed to restore GameState: {error}"))?;
    // CR 509.1a + CR 613.1f: rebuild combat declarations only after layers reapply
    // ability grants, so legal blocker targets and available room use the same board.
    engine::game::combat::refresh_combat_declaration_waiting_for(&mut state);
    // The rebuild writes through the journal after the engine's last check.
    state
        .refuse_exhausted_rules_journal()
        .map_err(|error| format!("Failed to restore GameState: {error}"))?;
    let restored = DecodedRestoredGameState {
        state,
        debug_permitted_was_serialized,
    };
    Ok(restored)
}

/// Sets the explicit debug capability that client projections consume. Local
/// games authorize their perspective seat; multiplayer reserves debug access
/// for the sandbox permission set so ordinary P2P games cannot expose it.
fn initialize_debug_permissions(state: &mut GameState, multiplayer: bool) {
    state.debug_mode = true;
    if state.format_config.allow_debug_actions {
        state
            .debug_permitted
            .extend(state.players.iter().map(|player| player.id));
    } else if !multiplayer {
        state.debug_permitted.insert(PlayerId(0));
    }
}

/// Reconstructs the capability set omitted by saves created before
/// `debug_permitted` was persisted. Current saves carry the field even when
/// its intentionally empty, so their grant/revoke state remains authoritative.
fn backfill_legacy_debug_permissions(
    state: &mut GameState,
    debug_permitted_was_serialized: bool,
    multiplayer: bool,
) {
    if debug_permitted_was_serialized {
        return;
    }
    if state.format_config.allow_debug_actions {
        state
            .debug_permitted
            .extend(state.players.iter().map(|player| player.id));
    } else if !multiplayer {
        state.debug_permitted.insert(PlayerId(0));
    }
}

#[cfg(test)]
fn load_minimal_test_card_database() {
    CARD_DB.with(|cell| {
        *cell.borrow_mut() = Some(std::sync::Arc::new(
            CardDatabase::from_json_str("{}")
                .expect("an empty test card database must deserialize"),
        ));
    });
}

/// Shared native/WASM fixture for a serialized legacy Resolve All Ready state.
#[cfg(test)]
fn legacy_ready_state() -> GameState {
    use engine::types::actions::ResolveAllScope;
    use engine::types::game_state::{
        ResolveAllConsentParticipant, ResolveAllConsentRun, ResolveAllPrioritySnapshot, StackEntry,
        StackEntryKind, StackResolutionBudget,
    };

    let mut state = GameState::new_two_player(7);
    const EPOCH: u64 = 70_200;
    let source = ObjectId(EPOCH);
    let controller = PlayerId(1);
    state.waiting_for = WaitingFor::ResolveAllReady { epoch: EPOCH };
    state.priority_player = PlayerId(0);
    state.stack.push_back(StackEntry {
        id: source,
        source_id: source,
        controller,
        kind: StackEntryKind::ActivatedAbility {
            source_id: source,
            ability: Box::new(engine::types::ability::ResolvedAbility::new(
                engine::types::ability::Effect::NoOp,
                vec![],
                source,
                controller,
            )),
        },
    });
    state.resolve_all_consent_run = Some(ResolveAllConsentRun {
        epoch: EPOCH,
        max_resolutions: StackResolutionBudget::default(),
        scope: ResolveAllScope::Shared,
        priority_snapshot: ResolveAllPrioritySnapshot {
            waiting_player: PlayerId(0),
            priority_player: PlayerId(0),
            priority_pass_count: 0,
            priority_passes: Default::default(),
        },
        participants: vec![
            ResolveAllConsentParticipant {
                representative: PlayerId(0),
                authorized_submitter: PlayerId(0),
                granted: true,
            },
            ResolveAllConsentParticipant {
                representative: PlayerId(1),
                authorized_submitter: PlayerId(1),
                granted: true,
            },
        ],
        auto_pass_baseline: None,
    });
    state
}

/// The `code` on the `Error` a restore entry point throws for a save the engine
/// refuses as incompatible. `client/src/adapter/restore-refusal.ts` reads it.
const INCOMPATIBLE_SAVE_ERROR_CODE: &str = "RESTORE_INCOMPATIBLE";

/// The code a restore failure crosses the bridge with, if it has one.
fn restore_failure_code(message: &str) -> Option<&'static str> {
    is_incompatible_save_refusal(message).then_some(INCOMPATIBLE_SAVE_ERROR_CODE)
}

/// The value a restore entry point throws. An incompatible save is an `Error`
/// with a `code`, so the client never classifies the message; every other
/// failure stays the bare message string.
fn restore_failure_to_js(message: String) -> JsValue {
    let Some(code) = restore_failure_code(&message) else {
        return JsValue::from_str(&message);
    };
    let error = JsValue::from(js_sys::Error::new(&message));
    js_sys::Reflect::set(&error, &JsValue::from_str("code"), &JsValue::from_str(code))
        .expect("a new Error accepts properties");
    error
}

/// Restore the game state from a JSON string.
/// Uses serde_json which handles string-keyed maps (from localStorage round-trip)
/// correctly deserializing into HashMap<ObjectId, V>.
///
/// Refuses when `MULTIPLAYER_MODE` is set — rewriting a single client's
/// state in a multiplayer session would diverge from the authoritative
/// game on the wire. Undo is a single-player affordance only.
#[wasm_bindgen]
pub fn restore_game_state(json_str: &str) -> Result<(), JsValue> {
    restore_game_state_inner(json_str).map_err(restore_failure_to_js)
}

/// Restore user-provided saved state after checking retained printing finishes.
#[wasm_bindgen]
pub fn import_game_state(json_str: &str) -> Result<(), JsValue> {
    restore_local_game_state(json_str, validate_saved_state_finish_bounds)
        .map_err(restore_failure_to_js)
}

// The saved contest clock is obsolete. Settlement can spend ordinals after
// the shared decoder's last check, so admit the result before installation.
fn settle_restored_contest(state: &mut GameState) -> Result<(), String> {
    engine::game::contest::cancel_contest_after_restore(state);
    state
        .refuse_exhausted_rules_journal()
        .map_err(|error| format!("Failed to restore GameState: {error}"))
}

/// The natively-callable body of [`restore_game_state`].
///
/// Split for the same reason — and in the same shape — as `scored_candidates_inner`:
/// the `#[wasm_bindgen]` shell may only run on
/// wasm32. Off-target, `JsValue::from_str` panics inside a function that cannot
/// unwind, so a shell that merely RETURNS an error aborts the whole process with
/// SIGABRT instead of failing the test. A native test that calls the shell is
/// therefore only safe while restore succeeds; the moment it errors, the failure
/// is unreadable. Tests call this function.
fn restore_game_state_inner(json_str: &str) -> Result<(), String> {
    restore_local_game_state(json_str, |_| Ok(()))
}

fn restore_local_game_state(
    json_str: &str,
    validate: impl FnOnce(&GameState) -> Result<(), String>,
) -> Result<(), String> {
    restore_local_game_state_with_intent(json_str, LocalInstall::Replace, validate)
}

fn restore_local_game_state_with_intent(
    json_str: &str,
    intent: LocalInstall,
    validate: impl FnOnce(&GameState) -> Result<(), String>,
) -> Result<(), String> {
    if MULTIPLAYER_MODE.with(|cell| cell.get()) {
        return Err("restore_game_state refused: undo is disabled in multiplayer sessions".into());
    }
    let restored = decode_and_rehydrate_restored_game_state(json_str, |state| {
        state.rehydrate_rng();
        Ok(())
    })?;
    let mut state = restored.state;
    validate(&state)?;
    state.debug_mode = true;
    backfill_legacy_debug_permissions(&mut state, restored.debug_permitted_was_serialized, false);
    bind_interaction_session(&mut state);
    settle_restored_contest(&mut state)?;
    // A restore over a live game replaces it in place (undo, developer restore, recovery):
    // continue the replaced state's revision and advance it, so the restored snapshot never
    // repeats a revision already used with different rules state (the clients' staleness key).
    if let Ok(replaced_revision) = with_installed_state(|replaced| {
        match intent {
            // An undo does not rewind the players' priority-passing preferences.
            LocalInstall::Rewind => state.carry_priority_preferences_from(replaced),
            // An import, resume or recovery takes the file's own.
            LocalInstall::Replace => {}
        }
        replaced.state_revision
    }) {
        state.state_revision = replaced_revision;
        engine::game::public_state::bump_state_revision(&mut state);
    }
    install_game_state_with_intent(Some(state), intent);
    // Restoring (undo, or resuming a save from a fresh worker that never saw
    // `initialize_game`) invalidates any in-progress recording — the restored
    // state's history no longer matches the recorded action sequence.
    REPLAY_LOG.with(|cell| cell.set(None));
    invalidate_ai_proposals();
    forget_ai_game_state();
    Ok(())
}

/// What an undo did to the installed game. A refusal is an answer, not an
/// error: the client keeps the work it has in flight.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum UndoOutcome {
    /// The checkpoint replaced the installed game, as [`restore_game_state`] does.
    Restored,
    /// The installed game has ended and was left as it is, its replay recording included.
    GameEnded,
}

/// Undo: put a checkpoint back over the installed game, unless that game has
/// ended. Admission is the engine's `admit_rewind`, the rule
/// `TakebackLedger::request` shares. It reads the game this call would
/// replace, in the same call, so an action that ends the game cannot land
/// between the check and the restore, whatever board the client is still
/// presenting.
///
/// Import, recovery and the debug panel's deliberate import use
/// [`restore_game_state`], which admits any game.
#[wasm_bindgen]
pub fn undo_to_checkpoint(json_str: &str, expected_scope: &str) -> Result<JsValue, JsValue> {
    undo_to_checkpoint_inner(json_str, expected_scope)
        .map(|outcome| to_js(&outcome))
        .map_err(restore_failure_to_js)
}

const STALE_GAME_CHECKPOINT: &str =
    "undo_to_checkpoint refused: checkpoint is outside the active game";

fn undo_to_checkpoint_inner(json_str: &str, expected_scope: &str) -> Result<UndoOutcome, String> {
    if is_multiplayer_mode() {
        return Err("restore_game_state refused: undo is disabled in multiplayer sessions".into());
    }
    match with_installed_state(admit_rewind) {
        Ok(Ok(())) => {}
        Ok(Err(RewindRefusal::GameEnded)) => return Ok(UndoOutcome::GameEnded),
        Err(_) => return Err(STALE_GAME_CHECKPOINT.into()),
    }
    let Some(context) = local_game_position_inner().ok().flatten() else {
        return Err(STALE_GAME_CHECKPOINT.into());
    };
    if context.scope.as_deref() != Some(expected_scope) {
        return Err(STALE_GAME_CHECKPOINT.into());
    }
    restore_local_game_state_with_intent(json_str, LocalInstall::Rewind, |checkpoint| {
        let boundary = checkpoint.local_checkpoint_boundary();
        if boundary.playable && boundary.game_number == context.game_number {
            Ok(())
        } else {
            Err(STALE_GAME_CHECKPOINT.into())
        }
    })?;
    Ok(UndoOutcome::Restored)
}

/// Explicitly drive any persisted stack automation after a successful restore.
///
/// [`restore_game_state`] deliberately remains an undo/decode boundary: it
/// installs a playable snapshot but never manufactures a priority pass. This
/// separately-invoked transition is the only WASM owner allowed to ask the
/// engine to resume a saved `StackResolutionSession` or legacy Ready latch.
/// Its bounded engine-authored presentation describes the automated burst;
/// callers read the final game snapshot through the normal state exports.
#[wasm_bindgen]
pub fn resume_restored_game_state() -> Result<JsValue, JsValue> {
    resume_loaded_stack_automation(false)
        .map(|presentation| to_js(&presentation))
        .map_err(|error| JsValue::from_str(&error))
}

/// Resume persisted stack automation from the state currently installed in
/// this WASM instance.
///
/// A normal local restore has already invalidated undo's abandoned replay and
/// proposal authority, so its no-op resume leaves those stores alone. A real
/// engine transition (including an authorization repair) invalidates them once
/// at the same boundary. Multiplayer host resume installs a new game identity,
/// so it requests that reset even for an ordinary-priority no-op.
fn resume_loaded_stack_automation(
    reset_on_noop: bool,
) -> Result<RestoredStackAutomationPresentation, String> {
    let resumed = GAME_STATE.with(|cell| {
        let mut state = cell.take().ok_or_else(|| NOT_INITIALIZED_ERR.to_string())?;
        let resumed = resume_restored_stack_automation(&mut state);
        // A hosted ledger observes the automated burst, as server-core's
        // `GameSession::resume_restored_stack_automation` does: it may cross a game
        // boundary.
        if let Ok(resumed) = &resumed {
            if !matches!(
                resumed.presentation.outcome,
                RestoredStackAutomationOutcome::Noop
            ) {
                with_hosted_takeback(|hosted| {
                    hosted
                        .ledger
                        .observe_transition(&resumed.action_result().events, &state)
                });
            }
        }
        cell.set(Some(state));
        resumed.map_err(|error| error.to_string())
    })?;
    let changed = !matches!(
        resumed.presentation.outcome,
        RestoredStackAutomationOutcome::Noop
    );
    if changed || reset_on_noop {
        clear_ai_session_cache();
        REPLAY_LOG.with(|cell| cell.set(None));
        invalidate_ai_proposals();
    }
    Ok(resumed.presentation)
}

/// Resume a multiplayer host session from a persisted `GameState`.
///
/// Called when a P2P host returns after a crash/reload and needs to restore
/// the authoritative game state from disk so returning guests (still in
/// their reconnect backoff) can re-bind to their seats. Mirrors
/// `server-core::GameSession::from_persisted` — the analogous pattern for
/// the WebSocket-server authority.
///
/// Differs from `restore_game_state` in two load-bearing ways:
///
/// 1. **Fresh RNG seed.** `restore_game_state` re-seeds from the SAVED
///    `rng_seed` and fast-forwards to the saved `rng_word_pos`, so the
///    restored game continues the very stream the snapshot was taken on —
///    correct for undo, wrong for resume, where continued play must not
///    re-draw the values the pre-save timeline already committed to. This
///    function stamps a FRESH seed and resets `rng_word_pos` to 0 so the
///    resumed host diverges instead.
///
///    It does NOT rewind to position 0: that was true only before issue
///    #5466 taught the restore path to carry the offset, and it survives
///    today just for snapshots written back then, which carry
///    `rng_word_pos == 0`. Both the shared decode chokepoint
///    (`PersistedGameState::into_game_state`) and `restore_game_state`'s
///    own repeat call `rehydrate_rng`.
/// 2. **Atomic multiplayer-flag flip.** Sets `MULTIPLAYER_MODE` in the
///    same call that loads state, so there's no window where a stray
///    `restore_game_state` (undo) would be accepted on the resumed
///    session.
///
/// Refuses when the engine is already in use — this is a fresh-instance
/// entry point. Callers must clear any existing state first.
#[wasm_bindgen]
pub fn resume_multiplayer_host_state(json_str: &str) -> Result<JsValue, JsValue> {
    resume_multiplayer_host_state_inner(json_str)
        .map(|presentation| to_js(&presentation))
        .map_err(restore_failure_to_js)
}

/// The natively-callable body of [`resume_multiplayer_host_state`].
///
/// Keep the fallible engine path separate from the WASM shell so native tests
/// can assert restore failures without constructing `JsValue` off-wasm32.
fn resume_multiplayer_host_state_inner(
    json_str: &str,
) -> Result<RestoredStackAutomationPresentation, String> {
    if MULTIPLAYER_MODE.with(|cell| cell.get()) {
        return Err("resume_multiplayer_host_state refused: multiplayer mode already set".into());
    }
    if game_state_present() {
        return Err(
            "resume_multiplayer_host_state refused: engine already initialized; call clear_game_state first"
                .into(),
        );
    }

    let restored = decode_and_rehydrate_restored_game_state(json_str, |state| {
        let player_count = u8::try_from(state.players.len()).map_err(|_| {
            format!(
                "player_count {} exceeds the supported range",
                state.players.len()
            )
        })?;
        // An engine-issued snapshot keeps the draft session's deck-size origin
        // its draft-match launch stamped; new-game ingress would refuse it.
        state
            .format_config
            .validate_restored_for_player_count(player_count)?;
        let fresh_seed: u64 = rand::rng().random();
        state.rng_seed = fresh_seed;
        state.rng = engine::types::game_state::GameRng::seed_from_u64(fresh_seed);
        Ok(())
    })?;
    let mut state = restored.state;
    backfill_legacy_debug_permissions(&mut state, restored.debug_permitted_was_serialized, true);

    bind_interaction_session(&mut state);
    settle_restored_contest(&mut state)?;

    install_game_state(Some(state));
    MULTIPLAYER_MODE.with(|cell| cell.set(true));
    reset_hand_disclosure();
    // The fresh RNG state is installed before the engine evaluates the saved
    // session, and no caller can observe the hosted snapshot until this
    // returns its bounded engine presentation.
    resume_loaded_stack_automation(true).inspect_err(|_| {
        clear_game_state();
        set_multiplayer_mode(false);
    })
}

#[cfg(test)]
mod restored_card_db_requirements_tests {
    use super::*;
    use engine::game::object_reads::Reader;
    use engine::types::phase::Phase;

    #[test]
    fn restored_ready_resume_refuses_to_spend_the_reserve_locally_and_on_host() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let ordinary = serde_json::to_string(&legacy_ready_state()).unwrap();
        let mut save: serde_json::Value = serde_json::from_str(&ordinary).unwrap();
        let limit = u64::MAX - engine::types::resolved_commands::RESTORE_ORDINAL_RESERVE;
        save["resolved_rules_journal"]["next_command_ordinal"] = limit.into();
        let json = save.to_string();
        restore_game_state_inner(&json).expect("Ready is admissible before resume");
        let assert_ready = || {
            with_state(|state| {
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::ResolveAllReady { .. }
                ));
                assert_eq!(state.stack.len(), 1);
                assert_eq!(state.resolved_rules_journal.next_command_ordinal().0, limit);
                state.refuse_exhausted_rules_journal().unwrap();
            })
            .unwrap();
        };
        assert_ready();
        let error = resume_loaded_stack_automation(false).expect_err("local resume spends reserve");
        assert!(
            error.contains("resolved-rules journal is exhausted"),
            "{error}"
        );
        assert_ready();
        clear_game_state();

        let error =
            resume_multiplayer_host_state_inner(&json).expect_err("host resume spends reserve");
        assert!(
            error.contains("resolved-rules journal is exhausted"),
            "{error}"
        );
        assert!(!game_state_present());
        assert!(!is_multiplayer_mode());

        let resumed =
            resume_multiplayer_host_state_inner(&ordinary).expect("ordinary Ready resumes");
        assert_eq!(resumed.outcome, RestoredStackAutomationOutcome::Progressed);
        assert!(with_state(|state| state.stack.is_empty()).unwrap());
        clear_game_state();
        set_multiplayer_mode(false);
    }

    /// The one activated ability of the printed artifact `name` whose effect
    /// `is_wanted` picks, parsed from its verbatim Oracle text `oracle` (these
    /// tests load an empty card database).
    fn printed_artifact_ability(
        name: &str,
        oracle: &str,
        is_wanted: impl Fn(&engine::types::ability::Effect) -> bool,
    ) -> engine::types::ability::AbilityDefinition {
        let parsed = engine::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &[],
            &["Artifact".to_string()],
            &[],
        );
        let mut wanted = parsed
            .abilities
            .into_iter()
            .filter(|ability| is_wanted(ability.effect.as_ref()));
        let ability = wanted
            .next()
            .unwrap_or_else(|| panic!("reach guard: {name}'s ability parses"));
        assert!(
            wanted.next().is_none(),
            "reach guard: {name} has exactly one such ability"
        );
        ability
    }

    /// A trusted legacy Resolve All Ready host state whose stack entry is P0's
    /// activation of the printed `ability`, after `preset` adjusts P0. The
    /// entry's source is on no zone of the snapshot: CR 113.7a, an ability on
    /// the stack exists independently of its source, so the printed card's
    /// other abilities are not on the board.
    fn legacy_ready_effect_state_json(
        ability: &engine::types::ability::AbilityDefinition,
        preset: impl FnOnce(&mut engine::types::player::Player),
    ) -> String {
        let mut state = legacy_ready_state();
        preset(&mut state.players[0]);
        let entry = state
            .stack
            .front_mut()
            .expect("legacy Ready has a stack entry");
        let source = entry.source_id;
        entry.controller = PlayerId(0);
        entry.kind = engine::types::game_state::StackEntryKind::ActivatedAbility {
            source_id: source,
            ability: Box::new(engine::game::ability_utils::build_resolved_from_def(
                ability,
                source,
                PlayerId(0),
            )),
        };
        state.capture_rng_word_pos();
        serde_json::to_string(&TrustedGameStateEnvelope::capture(state))
            .expect("trusted host state serializes")
    }

    /// The Ready entry is Fountain of Youth's "{2}, {T}: You gain 1 life."
    fn legacy_ready_gain_state_json(life_gained_this_turn: u32) -> String {
        let gain = printed_artifact_ability(
            "Fountain of Youth",
            "{2}, {T}: You gain 1 life.",
            |effect| matches!(effect, engine::types::ability::Effect::GainLife { .. }),
        );
        legacy_ready_effect_state_json(&gain, |player| {
            player.life_gained_this_turn = life_gained_this_turn
        })
    }

    /// The Ready entry is Fabrication Module's "{4}, {T}: You get {E}." The
    /// Module's trigger ("Whenever you get one or more {E} (energy counters),
    /// put a +1/+1 counter on target creature you control.") is not on the
    /// board, since the entry's source is not.
    fn legacy_ready_energy_state_json(energy: u32) -> String {
        let gain = printed_artifact_ability(
            "Fabrication Module",
            "Whenever you get one or more {E} (energy counters), put a +1/+1 counter on target creature you control.\n{4}, {T}: You get {E}.",
            |effect| matches!(effect, engine::types::ability::Effect::GainEnergy { .. }),
        );
        legacy_ready_effect_state_json(&gain, |player| player.energy = energy)
    }

    /// The AI session the cache holds for `state` now.
    fn cached_ai_session(state: &GameState) -> Arc<AiSession> {
        AI_SESSION_CACHE.with(|cell| {
            let mut cache = cell.take();
            let session = cache.get_or_build(state);
            cell.set(cache);
            session
        })
    }

    /// The host-resume authorities a fresh-host install resets, as seeded by
    /// [`seed_host_resume_authorities`].
    struct SeededHostAuthorities {
        cached_state: GameState,
        cached_before: Arc<AiSession>,
        token: String,
        generation_before: u64,
    }

    /// Seeds a cached AI session, a replay recording and an outstanding AI
    /// proposal, with reach guards that the recording and the proposal are live.
    fn seed_host_resume_authorities() -> SeededHostAuthorities {
        let cached_state = legacy_ready_state();
        let cached_before = cached_ai_session(&cached_state);
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: FormatConfig::standard(),
                match_config: MatchConfig::default(),
                player_count: 2,
                first_player: Some(0),
                seed: 7,
                deck_data: None,
            })));
        });
        let token = AI_PROPOSALS.with(|registry| {
            registry.borrow_mut().insert(AiDecisionContract {
                semantic_owner: PlayerId(0),
                authorized_actor: PlayerId(0),
                state_revision: 0,
                candidates: Vec::new(),
            })
        });
        let generation_before = AI_PROPOSALS.with(|registry| registry.borrow().generation);
        assert!(has_replay_recording());
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_some()));
        SeededHostAuthorities {
            cached_state,
            cached_before,
            token,
            generation_before,
        }
    }

    mod booster {
        include!("../../engine/tests/fixtures/player_damage/booster.rs");
        pub const LEGACY: &str =
            include_str!("../../engine/tests/fixtures/player_damage/legacy-booster.json");
    }

    #[test]
    fn booster_player_damage_history_after_owner_concedes() {
        let db = booster::database();
        clear_game_state();
        set_multiplayer_mode(false);
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(db.clone()));
        let error = restore_game_state_inner(booster::LEGACY).unwrap_err();
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );
        assert_eq!(
            restore_failure_code(&error),
            Some(INCOMPATIBLE_SAVE_ERROR_CODE)
        );
        let damaged = restore_game_state_inner("{}").unwrap_err();
        assert_eq!(restore_failure_code(&damaged), None, "{damaged}");
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));

        let mut state = booster::after_cleanup(&db);
        let json = serialize_trusted_game_state(&mut state).unwrap();
        restore_game_state_inner(&json).unwrap();
        booster::assert_payoff(with_state(Clone::clone).unwrap());
        clear_game_state();
    }

    mod momir {
        include!("../../engine/tests/fixtures/player_damage/momir.rs");
        pub const LEGACY: &str =
            include_str!("../../engine/tests/fixtures/player_damage/legacy-momir.json");
    }

    #[test]
    fn momir_player_damage_history_after_token_departs() {
        let db = momir::database();
        clear_game_state();
        set_multiplayer_mode(false);
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(db.clone()));
        let error = restore_game_state_inner(momir::LEGACY).unwrap_err();
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));

        let mut state = momir::after_cleanup(db);
        let json = serialize_trusted_game_state(&mut state).unwrap();
        restore_game_state_inner(&json).unwrap();
        momir::assert_payoff(with_state(Clone::clone).unwrap());
        clear_game_state();
    }

    mod damage_restore {
        include!("../../engine/tests/fixtures/player_damage/restore.rs");
    }

    #[test]
    fn restore_player_damage_history_after_printed_refresh() {
        let db = damage_restore::database();
        damage_restore::assert_legacy_refresh(&db);
        clear_game_state();
        set_multiplayer_mode(false);
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(db.clone()));
        let error = restore_game_state_inner(damage_restore::LEGACY).unwrap_err();
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));

        for hit in [true, false] {
            let mut state = damage_restore::after_cleanup(&db, hit);
            let json = serialize_trusted_game_state(&mut state).unwrap();
            restore_game_state_inner(&json).unwrap();
            damage_restore::assert_payoff(with_state(Clone::clone).unwrap(), hit);
            clear_game_state();
        }

        // An unrelated installed database entry is not a reachable reader.
        let mut old = serde_json::to_value(TrustedGameStateEnvelope::capture(
            GameState::new_two_player(17),
        ))
        .unwrap();
        old["state"]
            .as_object_mut()
            .unwrap()
            .remove("player_damage_history")
            .unwrap();
        restore_game_state_inner(&old.to_string()).unwrap();
        assert!(with_state(|state| state.player_damage_history.is_empty()).unwrap());
        clear_game_state();
    }

    #[test]
    fn player_damage_history_survives_wasm_restore_and_changes_wire_hash() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
        use state_codec::{state_hash, WireState};

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_basic_land(P0, ManaColor::Red);
        let shock = scenario
            .add_spell_to_hand_from_oracle(P0, "Shock", true, "Shock deals 2 damage to any target.")
            .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
            .id();
        let mut runner = scenario.build();
        runner.cast(shock).target_player(P1).resolve();
        assert_eq!(runner.life(P1), 18);
        let state = runner.state();
        assert_eq!(state.player_damage_history.len(), 1);
        let current = serde_json::to_string(state).unwrap();
        let mut legacy = serde_json::to_value(state).unwrap();
        assert!(legacy
            .as_object_mut()
            .unwrap()
            .remove("player_damage_history")
            .is_some());
        let legacy = legacy.to_string();

        let hash = |state: &GameState| state_hash(&WireState::from_game_state(state).unwrap());
        let mut without_fact = state.clone();
        without_fact.player_damage_history = Default::default();
        assert_ne!(hash(state), hash(&without_fact));

        for (snapshot, expected) in [
            (current, state.player_damage_history.as_ref().clone()),
            (legacy, Default::default()),
        ] {
            clear_game_state();
            set_multiplayer_mode(false);
            load_minimal_test_card_database();
            restore_game_state_inner(&snapshot).expect("restore succeeds");
            assert_eq!(
                with_state(|restored| restored.player_damage_history.as_ref().clone()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn decoded_restore_requires_a_card_database_before_state_mutation() {
        clear_game_state();
        set_multiplayer_mode(false);
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
        let json = serde_json::to_string(&GameState::new_two_player(17)).unwrap();

        let error = decode_and_rehydrate_restored_game_state(&json, |_| Ok(()))
            .expect_err("restore must require CARD_DB");
        assert!(error.contains("card database"));
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));
        assert!(!is_multiplayer_mode());
    }

    #[test]
    fn restore_continues_live_revision_and_preserves_fresh_decode_revision() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let json = serde_json::to_string(&GameState::new_two_player(17)).unwrap();
        let decoded_revision = decode_and_rehydrate_restored_game_state(&json, |state| {
            state.rehydrate_rng();
            Ok(())
        })
        .expect("independent decode succeeds")
        .state
        .state_revision;
        let mut live = GameState::new_two_player(17);
        live.state_revision = 41;
        GAME_STATE.with(|cell| cell.set(Some(live)));
        for expected in [42, 43] {
            restore_game_state_inner(&json).expect("live restore succeeds");
            assert_eq!(with_state(|state| state.state_revision).unwrap(), expected);
        }
        for _ in 0..2 {
            clear_game_state();
            restore_game_state_inner(&json).expect("fresh restore succeeds");
            assert_eq!(
                with_state(|state| state.state_revision).unwrap(),
                decoded_revision
            );
        }
        clear_game_state();
    }

    /// Records a replay for `state` and installs it, as `initialize_game` does.
    fn install_recorded_game(state: GameState) {
        let header = ReplayHeader {
            accepted_registrations: None,
            format_config: state.format_config.clone(),
            match_config: state.match_config,
            player_count: state.players.len() as u8,
            first_player: Some(state.active_player.0),
            seed: state.rng_seed,
            deck_data: None,
        };
        REPLAY_LOG.with(|cell| cell.set(Some(ReplayLog::new(header))));
        install_game_state(Some(state));
    }

    #[test]
    fn undo_leaves_an_ended_game_and_its_replay_alone() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut ended = GameState::new_two_player(17);
        ended.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(0)),
        };
        ended.state_revision = 41;
        install_recorded_game(ended);

        assert_eq!(
            undo_to_checkpoint_inner("malformed checkpoint", "ended scope"),
            Ok(UndoOutcome::GameEnded)
        );
        assert_eq!(
            with_state(|state| (state.waiting_for.clone(), state.state_revision)).unwrap(),
            (
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                },
                41
            )
        );
        assert!(has_replay_recording(), "the ended game's replay survives");
        clear_game_state();
        REPLAY_LOG.with(|cell| cell.set(None));
    }

    #[test]
    fn undo_restores_the_checkpoint_of_a_game_in_progress() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut checkpoint_state = GameState::new_two_player(17);
        checkpoint_state.turn_number = 3;
        let checkpoint = serde_json::to_string(&checkpoint_state).unwrap();
        let mut live = GameState::new_two_player(17);
        live.turn_number = 4;
        live.state_revision = 41;
        install_recorded_game(live);

        let scope = local_game_position_inner().unwrap().unwrap().scope.unwrap();
        assert_eq!(
            undo_to_checkpoint_inner(&checkpoint, &scope),
            Ok(UndoOutcome::Restored)
        );
        assert_eq!(
            with_state(|state| (state.turn_number, state.state_revision)).unwrap(),
            (3, 42)
        );
        assert!(
            !has_replay_recording(),
            "the rewound game's replay no longer matches it"
        );
        clear_game_state();
    }

    /// CR 702.84a: an unearthed creature that would leave the battlefield is exiled instead.
    /// Two undos keep that effect on Dregscape Zombie, so Murder exiles it.
    #[test]
    fn undo_keeps_the_exile_clause_of_an_unearthed_creature() {
        use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::zones::Zone;

        clear_game_state();
        set_multiplayer_mode(false);
        let db = std::sync::Arc::new(CardDatabase::from_integration_fixture().unwrap());
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let zombie = scenario.add_real_card(P0, "Dregscape Zombie", Zone::Graveyard, &db);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, &db);
        for player in [P0, P1] {
            for _ in 0..4 {
                scenario.add_real_card(player, "Forest", Zone::Library, &db);
            }
        }
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), db);
        for _ in 0..4 {
            let unit = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
            runner.state_mut().add_mana_to_pool(P0, unit).unwrap();
        }
        runner.activate(zombie, 0).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&zombie].zone, Zone::Battlefield);
        install_recorded_game(runner.state().clone());

        for _ in 0..2 {
            let LocalCheckpointCapture::Captured { context, json } =
                capture_local_checkpoint_inner(None).unwrap()
            else {
                panic!("no position was expected, so none can be stale");
            };
            assert!(matches!(
                submit_action_inner(P0, GameAction::PassPriority),
                Ok(SubmittedAction::Applied { .. })
            ));
            assert_eq!(
                undo_to_checkpoint_inner(&json, &context.scope.unwrap()),
                Ok(UndoOutcome::Restored)
            );
        }

        let mut undone =
            GameRunner::from_state(with_installed_state(|state| state.clone()).unwrap());
        undone.cast(murder).target_object(zombie).resolve();
        undone.advance_until_stack_empty();
        assert_eq!(undone.state().objects[&zombie].zone, Zone::Exile);
        clear_game_state();
    }

    /// Selects `mode` for P0 through the real preference action.
    fn select_priority_mode(
        state: &mut GameState,
        mode: engine::types::game_state::PriorityPassingMode,
    ) {
        engine::game::engine::select_priority_passing_mode(state, PlayerId(0), mode)
            .expect("a priority mode is a preference");
    }

    fn installed_priority_preferences() -> (
        engine::types::game_state::PriorityPassingMode,
        Option<engine::types::game_state::PriorityPassingMode>,
        bool,
    ) {
        with_installed_state(|state| {
            (
                state.priority_passing_mode(PlayerId(0)),
                state.priority_passing_returns.get(&PlayerId(0)).copied(),
                state.phase_stops.contains_key(&PlayerId(0)),
            )
        })
        .expect("a game is installed")
    }

    #[test]
    fn undo_keeps_the_live_priority_preferences_and_a_restore_takes_the_files() {
        use engine::types::game_state::PriorityPassingMode::{AutoPass, FullControl};

        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut checkpoint_state = GameState::new_two_player(17);
        checkpoint_state.turn_number = 3;
        select_priority_mode(&mut checkpoint_state, FullControl);
        let checkpoint = serde_json::to_string(&checkpoint_state).unwrap();
        let mut live = checkpoint_state;
        select_priority_mode(&mut live, AutoPass);
        live.phase_stops.insert(
            PlayerId(0),
            vec![engine::types::phase::PhaseStop {
                phase: Phase::End,
                scope: engine::types::phase::PhaseStopScope::AllTurns,
            }],
        );
        install_recorded_game(live);

        let scope = local_game_position_inner().unwrap().unwrap().scope.unwrap();
        assert_eq!(
            undo_to_checkpoint_inner(&checkpoint, &scope),
            Ok(UndoOutcome::Restored)
        );
        // Phase stops follow the checkpoint, which had none.
        assert_eq!(
            installed_priority_preferences(),
            (AutoPass, Some(FullControl), false)
        );

        restore_game_state_inner(&checkpoint).expect("a restore replaces the game");
        assert_eq!(installed_priority_preferences(), (FullControl, None, false));
        clear_game_state();
    }

    #[test]
    fn undo_across_an_expired_auto_pass_leaves_it_expired() {
        use engine::types::game_state::PriorityPassingMode::{AutoPass, FullControl};

        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut checkpoint_state = GameState::new_two_player(17);
        checkpoint_state.turn_number = 3;
        select_priority_mode(&mut checkpoint_state, FullControl);
        select_priority_mode(&mut checkpoint_state, AutoPass);
        assert_eq!(
            checkpoint_state.priority_passing_mode(PlayerId(0)),
            AutoPass,
            "reach guard: the checkpoint holds AutoPass"
        );
        let checkpoint = serde_json::to_string(&checkpoint_state).unwrap();
        // The preferences a later turn start leaves behind.
        let mut live = checkpoint_state;
        live.turn_number = 5;
        live.priority_passing_modes.insert(PlayerId(0), FullControl);
        live.priority_passing_returns.clear();
        install_recorded_game(live);

        let scope = local_game_position_inner().unwrap().unwrap().scope.unwrap();
        assert_eq!(
            undo_to_checkpoint_inner(&checkpoint, &scope),
            Ok(UndoOutcome::Restored)
        );
        assert_eq!(installed_priority_preferences(), (FullControl, None, false));
        clear_game_state();
    }

    #[test]
    fn undo_refuses_an_empty_and_replaced_installation_scope_before_decoding() {
        clear_game_state();
        set_multiplayer_mode(false);
        let mut state = GameState::new_two_player(17);
        state.state_revision = 41;
        install_recorded_game(state.clone());
        let old_scope = local_game_position_inner().unwrap().unwrap().scope.unwrap();
        install_recorded_game(state);
        let before = local_game_position_inner().unwrap().unwrap();
        assert_ne!(before.scope.as_deref(), Some(old_scope.as_str()));
        for scope in ["", old_scope.as_str()] {
            assert_eq!(
                undo_to_checkpoint_inner("malformed checkpoint", scope),
                Err(STALE_GAME_CHECKPOINT.to_string())
            );
        }
        let after = local_game_position_inner().unwrap().unwrap();
        assert_eq!(before.position, after.position);
        assert!(has_replay_recording());
        clear_game_state();
    }

    #[test]
    fn undo_refuses_when_no_game_is_installed() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut checkpoint_state = GameState::new_two_player(17);
        checkpoint_state.turn_number = 3;
        let checkpoint = serde_json::to_string(&checkpoint_state).unwrap();

        assert_eq!(
            undo_to_checkpoint_inner(&checkpoint, "missing scope"),
            Err(STALE_GAME_CHECKPOINT.to_string())
        );
        assert_eq!(
            local_game_position_inner().err().as_deref(),
            Some(NOT_INITIALIZED_ERR)
        );
        clear_game_state();
    }

    #[test]
    fn restore_revokes_proposals_independently_of_revision() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let json = serde_json::to_string(&GameState::new_two_player(17)).unwrap();
        let decoded_revision = decode_and_rehydrate_restored_game_state(&json, |state| {
            state.rehydrate_rng();
            Ok(())
        })
        .expect("independent decode succeeds")
        .state
        .state_revision;
        for live_revision in [None, Some(41)] {
            clear_game_state();
            if let Some(revision) = live_revision {
                let mut live = GameState::new_two_player(17);
                live.state_revision = revision;
                GAME_STATE.with(|cell| cell.set(Some(live)));
            }
            let token = AI_PROPOSALS.with(|registry| {
                registry.borrow_mut().insert(AiDecisionContract {
                    semantic_owner: PlayerId(0),
                    authorized_actor: PlayerId(0),
                    state_revision: decoded_revision,
                    candidates: Vec::new(),
                })
            });
            assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_some()));
            restore_game_state_inner(&json).expect("restore succeeds");
            let expected_revision = live_revision.map_or(decoded_revision, |revision| revision + 1);
            assert_eq!(
                with_state(|state| state.state_revision).unwrap(),
                expected_revision
            );
            assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_none()));
        }
        clear_game_state();
    }

    /// Pins the legacy-compatible generic restore boundary: rounds 4-6 tried,
    /// in turn, (a) a hard rejection of a persisted seat count outside its
    /// format's registry range (reverted here because this shared decode body
    /// serves `restore_game_state` undo/localStorage-save restore) and (b) a
    /// repair that widens the restored config's `min_players`/`max_players`
    /// to admit the persisted seat count (also reverted — `min_players` is a
    /// Locked row in `built_in_axes_no_looser_than_rules`, so a widened
    /// config fails `FormatConfig::deserialize`'s own admission gate the
    /// very next time it is loaded, permanently bricking the save). Neither
    /// alternative survived review; this test fails if either is
    /// re-introduced into the generic restore path. The P2P resume caller
    /// applies the separate #8692 boundary after this hook. `FormatConfig::commander_draft()` (registry range
    /// 3..=8) persisted with 2 seats reproduces both hazards at once: a
    /// hard-reject alternative would return `Err`, and a repair alternative
    /// would leave `min_players` widened to 2, which is exactly the
    /// condition under which `FormatConfig::deserialize` refuses to
    /// round-trip the config (see `from_persisted_rejects_a_persisted_
    /// player_count_outside_the_format_registry_range` and this closure's
    /// own comment for the full history).
    #[test]
    fn decoded_restore_neither_rejects_nor_repairs_a_persisted_seat_count_outside_the_format_registry_range(
    ) {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(17);
        state.format_config = FormatConfig::commander_draft();
        let json = serde_json::to_string(&state).unwrap();

        let restored = decode_and_rehydrate_restored_game_state(&json, |_| Ok(())).expect(
            "2 seats against CommanderDraft's 3-8 registry range must not be hard-rejected \
             (that is the reverted reject alternative)",
        );
        assert_eq!(
            restored.state.players.len(),
            2,
            "the persisted seat count must pass through unchanged"
        );
        assert_eq!(
            restored.state.format_config.min_players, 3,
            "min_players must NOT widen to admit the persisted seat count — widening is the \
             reverted repair alternative this test guards against"
        );
        assert!(
            serde_json::from_str::<FormatConfig>(
                &serde_json::to_string(&restored.state.format_config).unwrap()
            )
            .is_ok(),
            "the restored config must still round-trip through FormatConfig's own Deserialize \
             admission gate — this is exactly the property a re-introduced min_players-widening \
             repair would violate, since a widened min_players fails the Locked-row check in \
             built_in_axes_no_looser_than_rules on the very next load"
        );
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));
    }

    #[test]
    fn multiplayer_host_resume_rejects_out_of_range_persisted_seat_count_before_install() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(17);
        state.format_config = FormatConfig::commander_draft();
        let json = serde_json::to_string(&state).unwrap();

        restore_game_state_inner(&json).expect("legacy local restore must remain compatible");
        clear_game_state();
        set_multiplayer_mode(false);

        let error = resume_multiplayer_host_state_inner(&json)
            .expect_err("P2P host resume must reject an invalid seat count before broadcast");
        assert!(
            error.contains("player_count"),
            "resume error must identify the seat-count boundary"
        );
        assert!(!game_state_present());
        assert!(!is_multiplayer_mode());
    }

    /// CR 100.2b: a draft match's snapshot (the host's saved state) keeps the
    /// draft session's deck-size origin its launch stamped, so the host can
    /// resume it; new-game ingress with the same origin is still refused.
    #[test]
    fn multiplayer_host_resume_keeps_the_draft_sessions_deck_size_origin() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let config = resolve_initialize_format_config(Some(FormatConfig::limited()), 2, Some(20))
            .expect("the draft-match initializer confers the session minimum");
        let mut state = GameState::new_two_player(17);
        state.format_config = config.clone();
        let json = serde_json::to_string(&state).unwrap();

        resume_multiplayer_host_state_inner(&json)
            .expect("an engine-issued draft-match snapshot restores");
        assert_eq!(
            with_installed_state(|state| state.format_config.clone()).unwrap(),
            config,
            "the restored game keeps its session minimum and origin"
        );
        clear_game_state();
        set_multiplayer_mode(false);

        // The same origin arriving as a new-game payload is refused.
        assert!(
            resolve_and_validate_initialize_format_config(Some(config), 2)
                .expect_err("generic ingress must refuse the origin")
                .contains("conferred by a draft match")
        );
    }

    #[test]
    fn multiplayer_host_resume_rejects_unrepresentable_persisted_seat_count_before_install() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(17);
        state.format_config = FormatConfig::commander_draft();
        let player_template = state.players[0].clone();
        state.players.resize(259, player_template);
        let json = serde_json::to_string(&state).unwrap();

        let error = resume_multiplayer_host_state_inner(&json)
            .expect_err("P2P host resume must reject a seat count that cannot fit in u8");
        assert!(
            error.contains("player_count"),
            "resume error must identify the seat-count conversion boundary"
        );
        assert!(!game_state_present());
        assert!(!is_multiplayer_mode());
    }

    /// A saved legacy Ready gain whose gained-this-turn counter would pass
    /// `u32::MAX` installs: the counter saturates, the host game is installed
    /// and claimed, and the install resets the host-resume authorities.
    #[test]
    fn multiplayer_host_resume_installs_a_saved_gain_that_saturates_the_gained_counter() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let seeded = seed_host_resume_authorities();

        let at_cap = legacy_ready_gain_state_json(u32::MAX);
        let presentation = resume_multiplayer_host_state_inner(&at_cap)
            .expect("host automation applies the gain and saturates the gained counter");
        assert_eq!(
            presentation.outcome,
            RestoredStackAutomationOutcome::Progressed
        );
        assert!(game_state_present(), "the host state is installed");
        assert!(is_multiplayer_mode(), "the host claim is kept");
        assert!(
            !has_replay_recording(),
            "the abandoned recording is cleared"
        );
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&seeded.token).is_none()));
        assert_eq!(
            AI_PROPOSALS.with(|registry| registry.borrow().generation),
            seeded.generation_before.wrapping_add(1),
            "the installed host invalidates outstanding proposals"
        );
        let cached_after = cached_ai_session(&seeded.cached_state);
        assert!(
            !Arc::ptr_eq(&seeded.cached_before, &cached_after),
            "the installed host clears the cached AI session"
        );
        with_state(|state| {
            assert_eq!(state.players[0].life_gained_this_turn, u32::MAX);
            assert_eq!(state.players[0].life, 21);
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        })
        .expect("the resumed host game is installed");

        clear_game_state();
        set_multiplayer_mode(false);
    }

    /// A saved legacy Ready energy gain past `u32::MAX` fails the host install:
    /// the install is cleared, the claim released and the host-resume
    /// authorities reset, and a representable retry installs immediately.
    #[test]
    fn multiplayer_host_resume_clears_failed_energy_automation_install_and_allows_retry() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let seeded = seed_host_resume_authorities();

        let overflow = legacy_ready_energy_state_json(u32::MAX);
        let error = resume_multiplayer_host_state_inner(&overflow)
            .expect_err("host automation must return the energy overflow");
        assert_eq!(
            error,
            "Player-resource change is not representable for player PlayerId(0)"
        );
        assert!(
            !game_state_present(),
            "failed host state install is cleared"
        );
        assert!(!is_multiplayer_mode(), "failed host claim is released");
        assert!(
            !has_replay_recording(),
            "the abandoned recording is cleared"
        );
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&seeded.token).is_none()));
        assert_eq!(
            AI_PROPOSALS.with(|registry| registry.borrow().generation),
            seeded.generation_before.wrapping_add(1),
            "failed host installation invalidates outstanding proposals"
        );
        let cached_after = cached_ai_session(&seeded.cached_state);
        assert!(
            !Arc::ptr_eq(&seeded.cached_before, &cached_after),
            "failed host installation clears the cached AI session"
        );

        // A second fresh-host attempt must work without an intervening clear/reset.
        let representable = legacy_ready_energy_state_json(u32::MAX - 1);
        let presentation = resume_multiplayer_host_state_inner(&representable)
            .expect("the representable saved automation can retry immediately");
        assert_eq!(
            presentation.outcome,
            RestoredStackAutomationOutcome::Progressed
        );
        assert!(game_state_present());
        assert!(is_multiplayer_mode());
        with_state(|state| {
            assert_eq!(state.players[0].energy, u32::MAX);
            assert_eq!(state.players[0].life, 20);
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        })
        .expect("successful retry leaves the host game installed");

        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn restore_game_state_clears_llm_decision_memory() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let player = PlayerId(0);
        let mut state = GameState::new_two_player(17);
        state.phase = Phase::PreCombatMain;
        state.waiting_for = WaitingFor::Priority { player };
        let contract = AiDecisionContract::issue(&state, player);
        let json = serde_json::to_string(&state).unwrap();

        LLM_DECISION_MEMORY.with(|cell| {
            cell.borrow_mut()
                .record_decision(player, &GameAction::PassPriority, &state, &contract);
            assert!(cell
                .borrow()
                .standing_pass_available(player, &state, &contract));
        });

        restore_game_state_inner(&json).expect("restore must succeed");

        LLM_DECISION_MEMORY.with(|cell| {
            assert!(
                !cell
                    .borrow()
                    .standing_pass_available(player, &state, &contract),
                "restoring game state must clear standing pass decision memory"
            );
        });

        clear_game_state();
    }

    /// Give `player` an open message thread: one threaded decision whose reply
    /// was accepted.
    fn open_llm_thread(player: PlayerId, state: &GameState) {
        let contract = AiDecisionContract {
            semantic_owner: player,
            authorized_actor: player,
            state_revision: state.state_revision,
            candidates: [
                GameAction::PassPriority,
                GameAction::ChoosePlayDraw { play_first: true },
            ]
            .into_iter()
            .map(|action| engine::ai_support::CandidateAction {
                action,
                metadata: engine::ai_support::ActionMetadata::for_actor(
                    Some(player),
                    engine::ai_support::TacticalClass::Utility,
                ),
            })
            .collect(),
        };
        let decision = phase_llm::build_game_decision_prompt(
            state,
            &contract,
            AiDifficulty::Medium,
            None,
            &[],
        )
        .expect("a two-option decision builds");
        let endpoint = phase_llm::LlmEndpointConfig {
            provider: phase_llm::LlmProvider::Anthropic,
            base_url: None,
            api_key: "key".to_string(),
            model: "claude-test".to_string(),
            max_output_tokens: None,
            temperature: None,
            decision_context: phase_llm::DecisionContext::MessageThread,
        };
        let reply = phase_llm::LlmReply {
            provider: phase_llm::LlmProvider::Anthropic,
            status: 200,
            body: r#"{"id":"msg_1","stop_reason":"end_turn","content":[],"usage":{"input_tokens":10,"output_tokens":2}}"#,
        };
        LLM_THREAD_MEMORY.with(|cell| {
            let mut memory = cell.borrow_mut();
            let built = memory
                .decision_request(player, &endpoint, &decision, &[], in_step(0))
                .expect("a threaded request builds");
            memory.record_reply(player, built.thread_turn, reply, Ok(()), in_step(0));
            assert!(memory.has_open_thread(player));
        });
    }

    fn has_open_llm_thread(player: PlayerId) -> bool {
        LLM_THREAD_MEMORY.with(|cell| cell.borrow().has_open_thread(player))
    }

    /// A restore rewinds or replaces the game a seat's thread describes, so the
    /// thread must not survive it: its next decision starts a new one.
    #[test]
    fn restore_game_state_clears_llm_message_threads() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let player = PlayerId(1);
        let mut state = GameState::new_two_player(17);
        state.phase = Phase::PreCombatMain;
        state.waiting_for = WaitingFor::Priority { player };
        let json = serde_json::to_string(&state).unwrap();

        open_llm_thread(player, &state);
        restore_game_state_inner(&json).expect("restore must succeed");
        assert!(
            !has_open_llm_thread(player),
            "restoring game state must clear the seat's message thread"
        );

        clear_game_state();
    }

    // ── The two LLM entry points, end to end ────────────────────────────

    const THREADED_ENDPOINT: &str = r#"{"provider":"Anthropic","apiKey":"key","model":"claude-test","decisionContext":"messageThread"}"#;

    /// Both of the caller's clocks at `ms`, as on a machine that stays awake
    /// through an interval with no clock correction.
    fn in_step(ms: u64) -> phase_llm::ClockReading {
        phase_llm::ClockReading {
            wall_ms: ms,
            monotonic_ms: ms,
        }
    }

    /// Install a game in which `seat` holds priority in its main phase with a
    /// land in hand, so its decision offers more than one option.
    fn install_llm_decision(seat: PlayerId) {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = seat;
        state.priority_player = seat;
        state.waiting_for = WaitingFor::Priority { player: seat };
        let card_id = engine::types::identifiers::CardId(state.next_object_id);
        let land = engine::game::zones::create_object(
            &mut state,
            card_id,
            seat,
            "Forest".to_string(),
            engine::types::zones::Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .expect("the land was created")
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Land);
        install_game_state(Some(state));
    }

    /// Build the seat's decision request through the production entry point.
    fn build_llm_decision(
        seat: PlayerId,
        history: &[engine::types::log::GameLogEntry],
    ) -> serde_json::Value {
        let history = serde_json::to_string(history).expect("the log serializes");
        let built = build_llm_decision_request_inner(
            "Medium",
            seat.0,
            THREADED_ENDPOINT,
            &history,
            0,
            in_step(0),
        )
        .expect("the decision request builds");
        assert!(
            built["request"].is_object(),
            "no request was built: {built}"
        );
        built
    }

    /// The `thread` field the built request carries.
    fn thread_of(built: &serde_json::Value) -> serde_json::Value {
        let body: serde_json::Value =
            serde_json::from_str(built["request"]["body"].as_str().expect("a request body"))
                .expect("the body is JSON");
        body["thread"].clone()
    }

    /// Resolve the seat's reply, arrived at `now` on the caller's clocks,
    /// through the production entry point.
    fn resolve_llm_reply_at(
        seat: PlayerId,
        built: &serde_json::Value,
        status: u16,
        body: &serde_json::Value,
        now: phase_llm::ClockReading,
    ) -> serde_json::Value {
        let thread_turn = built["threadTurn"]
            .as_u64()
            .map(|turn| u32::try_from(turn).expect("a thread turn id"));
        get_ai_action_proposal_from_llm_response_inner(
            seat.0,
            built["fingerprint"].as_str().expect("a fingerprint"),
            thread_turn,
            "Anthropic",
            status,
            &body.to_string(),
            now,
        )
        .expect("the reply resolves")
    }

    /// [`resolve_llm_reply_at`] for a reply whose timing does not matter.
    fn resolve_llm_reply(
        seat: PlayerId,
        built: &serde_json::Value,
        status: u16,
        body: &serde_json::Value,
    ) -> serde_json::Value {
        resolve_llm_reply_at(seat, built, status, body, in_step(0))
    }

    fn anthropic_reply(id: &str, choice: usize) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "type": "message",
            "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": format!("{{\"choice\": {choice}}}") }],
            "usage": { "input_tokens": 900, "output_tokens": 20 },
        })
    }

    /// The option number of a non-pass candidate, so an admitted answer does
    /// not leave a standing pass that would skip the next request.
    fn non_pass_choice(seat: PlayerId) -> usize {
        with_state(|state| {
            AiDecisionContract::issue(state, seat)
                .candidates
                .iter()
                .position(|candidate| candidate.action != GameAction::PassPriority)
                .expect("the land offers a play besides passing")
        })
        .expect("the game is installed")
    }

    /// Claims 5 and 6 on their production path: the seat's thread advances
    /// only on an admitted reply, and a thread error or a stored reply the
    /// engine refuses sends the same decision as a fresh create.
    #[test]
    fn the_llm_entry_points_move_a_seats_thread_only_on_the_engines_verdict() {
        let seat = PlayerId(1);
        install_llm_decision(seat);
        let choice = non_pass_choice(seat);

        // The first decision creates the thread.
        let first = build_llm_decision(seat, &[]);
        assert_eq!(thread_of(&first), serde_json::json!({ "type": "create" }));

        // An admitted reply is the turn the next decision continues from.
        let admitted = resolve_llm_reply(seat, &first, 200, &anthropic_reply("msg_1", choice));
        assert!(admitted["proposal"].is_object(), "{admitted}");
        let second = build_llm_decision(seat, &[]);
        assert_eq!(
            thread_of(&second),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_1" })
        );

        // A thread error drops the thread: the same decision is asked again as
        // a create, which is what lets the client's single resend recover.
        let lost = serde_json::json!({
            "type": "error",
            "error": {
                "type": "not_found_error",
                "message": "thread: not found",
                "details": { "error_code": "thread_not_found" },
            },
        });
        let refused = resolve_llm_reply(seat, &second, 404, &lost);
        assert_eq!(
            refused["errorKind"]["kind"], "threadUnavailable",
            "{refused}"
        );
        let resent = build_llm_decision(seat, &[]);
        assert_eq!(thread_of(&resent), serde_json::json!({ "type": "create" }));

        // The resend's admitted reply starts the new thread...
        resolve_llm_reply(seat, &resent, 200, &anthropic_reply("msg_2", choice));
        let third = build_llm_decision(seat, &[]);
        assert_eq!(
            thread_of(&third),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_2" })
        );

        // ...and a stored reply naming an option outside the contract neither
        // advances it to that reply nor leaves a continue the API would refuse.
        let out_of_range = resolve_llm_reply(seat, &third, 200, &anthropic_reply("msg_3", 99));
        assert!(out_of_range["proposal"].is_null(), "{out_of_range}");
        let after_refusal = build_llm_decision(seat, &[]);
        assert_eq!(
            thread_of(&after_refusal),
            serde_json::json!({ "type": "create" })
        );

        clear_game_state();
    }

    // ── Zero-place shortens and session follow-ups on the LLM route ─────

    fn installed_state() -> GameState {
        with_installed_state(GameState::clone).expect("a game is installed")
    }

    fn build_for(seat: PlayerId) -> serde_json::Value {
        build_llm_decision_request_inner("VeryHard", seat.0, THREADED_ENDPOINT, "[]", 0, in_step(0))
            .expect("the decision request builds")
    }

    fn shorten_at(at_iteration: u32) -> GameAction {
        GameAction::RespondToShortcut {
            response: engine::analysis::loop_check::ShortcutResponse::Shorten { at_iteration },
        }
    }

    fn issued_actions(contract: AiDecisionContract) -> Vec<GameAction> {
        contract
            .candidates
            .into_iter()
            .map(|candidate| candidate.action)
            .collect()
    }

    /// The player's Cauldron Familiar dump at P0's offer, with Lightning Bolt ("Lightning Bolt
    /// deals 3 damage to any target.") in P1's hand and a Mountain under P1's control, installed
    /// once P0 declares twelve repetitions: P1 answers the proposal.
    fn install_familiar_bolt_window() -> GameState {
        let mut state = familiar_bolt_offer();
        apply(&mut state, PlayerId(0), declare_twelve()).expect("P0 declares the shortcut");
        install_game_state(Some(state));
        installed_state()
    }

    fn declare_twelve() -> GameAction {
        GameAction::DeclareShortcut {
            count: engine::analysis::decision_template::IterationCount::Fixed(12),
            template: None,
        }
    }

    /// The Familiar dump of [`install_familiar_bolt_window`] before P0 declares.
    fn familiar_bolt_offer() -> GameState {
        use std::io::Read;
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../engine/tests/fixtures/familiar_relic_turn5_2p.json.gz");
        let mut json = String::new();
        flate2::read::GzDecoder::new(std::fs::File::open(path).expect("the Familiar dump opens"))
            .read_to_string(&mut json)
            .expect("the Familiar dump inflates");
        let json = engine::types::game_state::record_captured_onsets_json(&json);
        let document: serde_json::Value =
            serde_json::from_str(&json).expect("the Familiar dump is JSON");
        let mut state = serde_json::from_value::<engine::types::game_state::PersistedGameState>(
            document["gameState"].clone(),
        )
        .expect("the Familiar dump decodes")
        .into_game_state()
        .expect("the Familiar dump restores");
        let db = CardDatabase::from_integration_fixture().expect("the integration fixture loads");
        for (name, zone) in [
            ("Lightning Bolt", engine::types::zones::Zone::Hand),
            ("Mountain", engine::types::zones::Zone::Battlefield),
        ] {
            let face = db
                .get_face_by_name(name)
                .unwrap_or_else(|| panic!("{name} is in the integration fixture"));
            let id = engine::game::deck_loading::create_object_from_card_face(
                &mut state,
                face,
                PlayerId(1),
            );
            engine::game::zones::move_to_zone(&mut state, id, zone, &mut Vec::new());
        }
        state.layers_dirty = engine::types::game_state::LayersDirty::full();
        state
    }

    /// LLM1: P1's heuristic fallback shortens the Familiar loop to place 0 and queues Lightning
    /// Bolt at Samwise Gamgee; P1's next LLM decisions return that answer, one proposal at a time
    /// without a request, each submitted by its token, and then ask the provider again.
    #[test]
    fn an_llm_seat_plays_the_answer_its_heuristic_fallback_queued() {
        let window = install_familiar_bolt_window();
        let seat = PlayerId(1);
        let contract = AiDecisionContract::issue(&window, seat);
        let config = create_config_for_players(AiDifficulty::VeryHard, Platform::Wasm, 2);
        let shorten = choose_action_with_issued_contract(
            &window,
            &config,
            &mut ChaCha20Rng::seed_from_u64(0),
            &ai_session_for(&window),
            &contract,
        );
        assert_eq!(shorten, Some(shorten_at(0)));
        let submitted = submit_action_inner(contract.authorized_actor, shorten_at(0))
            .expect("the game is installed");
        assert!(matches!(submitted, SubmittedAction::Applied { .. }));

        let mut proposed = Vec::new();
        let last = loop {
            let built = build_for(seat);
            if !built["proposal"].is_object() || proposed.len() == 3 {
                break built;
            }
            assert!(built["request"].is_null(), "{built}");
            let token = built["proposal"]["token"].as_str().expect("a token");
            let actor = PlayerId(
                u8::try_from(built["proposal"]["actor"].as_u64().expect("an actor"))
                    .expect("a seat"),
            );
            let action: GameAction =
                serde_json::from_value(built["proposal"]["action"].clone()).expect("a game action");
            assert!(
                matches!(
                    submit_ai_action_proposal_inner(token, actor, action.clone()),
                    AiProposalSubmission::Applied { .. }
                ),
                "{action:?} is applied by its token"
            );
            proposed.push(action);
        };
        assert!(last["request"].is_object(), "the queue is spent: {last}");
        let state = installed_state();
        let name = |id: &ObjectId| state.objects[id].name.clone();
        assert!(
            matches!(
                proposed.as_slice(),
                [GameAction::CastSpell { object_id, .. }, GameAction::ChooseTarget {
                    target: Some(engine::types::ability::TargetRef::Object(target)),
                }] if name(object_id) == "Lightning Bolt" && name(target) == "Samwise Gamgee"
            ),
            "{proposed:?}"
        );
        clear_game_state();
    }

    /// A proposal for `seat` minted by a production proposal route.
    type Propose = fn(PlayerId) -> Option<(String, PlayerId, GameAction)>;

    fn llm_route(seat: PlayerId) -> Option<(String, PlayerId, GameAction)> {
        let built = build_for(seat);
        let proposal = built.get("proposal").filter(|p| p.is_object())?;
        Some((
            proposal["token"].as_str().expect("a token").to_string(),
            PlayerId(u8::try_from(proposal["actor"].as_u64().expect("an actor")).expect("a seat")),
            serde_json::from_value(proposal["action"].clone()).expect("a game action"),
        ))
    }

    /// [`get_ai_action_proposal`] at VeryHard without its JS shell.
    fn heuristic_route(seat: PlayerId) -> Option<(String, PlayerId, GameAction)> {
        with_installed_state_mut(|state| {
            let contract = AiDecisionContract::issue(state, seat);
            let config = create_config_for_players(AiDifficulty::VeryHard, Platform::Wasm, 2);
            let action = choose_action_with_issued_contract(
                state,
                &config,
                &mut ChaCha20Rng::seed_from_u64(0),
                &ai_session_for(state),
                &contract,
            )?;
            let actor = contract.authorized_actor;
            issue_ai_proposal_token(contract).map(|token| (token, actor, action))
        })
        .expect("installed")
    }

    /// The hosted Familiar window after P0 declares twelve through the host and P1's AI shortens
    /// to place 0 by its token.
    fn install_hosted_familiar_shortened() {
        let offer = familiar_bolt_offer();
        set_multiplayer_mode(true);
        install_game_state(Some(offer));
        assert!(matches!(
            submit_action_inner(PlayerId(0), declare_twelve()),
            Ok(SubmittedAction::Applied { .. })
        ));
        let (token, actor, shorten) = heuristic_route(PlayerId(1)).expect("P1 answers the offer");
        assert_eq!(shorten, shorten_at(0));
        assert!(matches!(
            submit_ai_action_proposal_inner(&token, actor, shorten),
            AiProposalSubmission::Applied { .. }
        ));
    }

    /// P1's proposals after its zero-place shorten, with `interrupt` run before proposal `at`.
    fn answer_across(propose: Propose, at: usize, interrupt: impl Fn(Propose)) -> Vec<GameAction> {
        install_hosted_familiar_shortened();
        let mut proposed = Vec::new();
        while proposed.len() < 3 {
            if proposed.len() == at {
                interrupt(propose);
            }
            let Some((token, actor, action)) = propose(PlayerId(1)) else {
                break;
            };
            assert!(matches!(
                submit_ai_action_proposal_inner(&token, actor, action.clone()),
                AiProposalSubmission::Applied { .. }
            ));
            proposed.push(action);
            if installed_state().waiting_for
                == (WaitingFor::Priority {
                    player: PlayerId(1),
                })
            {
                break;
            }
        }
        proposed
    }

    /// A hosted takeback vote opened (after P1's next step is minted when `minted` holds) and
    /// closed by `close`; a minted step's token is then stale.
    fn close_a_vote(propose: Propose, minted: bool, close: fn() -> Result<TakebackReply, String>) {
        let stale = minted.then(|| propose(PlayerId(1)).expect("a minted step"));
        let reply = request_takeback_inner(PlayerId(0), vec![]).expect("installed");
        assert!(matches!(reply, TakebackReply::Requested(_)), "{reply:?}");
        if !minted {
            assert_eq!(propose(PlayerId(1)), None, "no mint during the vote");
        }
        let closed = close().expect("installed");
        assert!(matches!(closed, TakebackReply::Resolved(_)), "{closed:?}");
        if let Some((token, actor, action)) = stale {
            assert!(matches!(
                submit_ai_action_proposal_inner(&token, actor, action),
                AiProposalSubmission::Stale { .. }
            ));
        }
    }

    fn deny() -> Result<TakebackReply, String> {
        respond_takeback_inner(PlayerId(1), false, vec![])
    }

    fn cancel() -> Result<TakebackReply, String> {
        cancel_takeback_inner(PlayerId(0))
    }

    fn assert_bolt_at_samwise(proposed: &[GameAction], case: &str) {
        let state = installed_state();
        let name = |id: &ObjectId| state.objects[id].name.clone();
        assert!(
            matches!(
                proposed,
                [GameAction::CastSpell { object_id, .. }, GameAction::ChooseTarget {
                    target: Some(engine::types::ability::TargetRef::Object(target)),
                }] if name(object_id) == "Lightning Bolt" && name(target) == "Samwise Gamgee"
            ),
            "{case}: {proposed:?}"
        );
    }

    /// P1's queued Bolt at Samwise Gamgee survives a hosted takeback vote that invalidates its
    /// minted step or refuses its mint, on the LLM route and the heuristic route.
    #[test]
    fn a_queued_zero_place_answer_survives_a_closed_takeback_vote() {
        for propose in [llm_route as Propose, heuristic_route] {
            for (vote_at, minted, close) in [
                (0, true, deny as fn() -> _),
                (0, false, cancel as fn() -> _),
                (1, true, cancel as fn() -> _),
                (1, false, deny as fn() -> _),
            ] {
                let proposed = answer_across(propose, vote_at, |propose| {
                    close_a_vote(propose, minted, close)
                });
                assert_bolt_at_samwise(&proposed, &format!("vote at {vote_at}, minted {minted}"));
            }
        }
        set_multiplayer_mode(false);
        clear_game_state();
    }

    /// P1's queued Bolt at Samwise Gamgee survives P0 setting a phase stop between P1's mint and
    /// submit, which applies an action and leaves P1's minted step stale.
    #[test]
    fn a_queued_zero_place_answer_survives_another_seats_preference_write() {
        let set_a_stop = |propose: Propose| {
            let (token, actor, action) = propose(PlayerId(1)).expect("a minted step");
            let stops = vec![engine::types::phase::PhaseStop {
                phase: Phase::Upkeep,
                scope: engine::types::phase::PhaseStopScope::AllTurns,
            }];
            assert!(matches!(
                submit_action_inner(PlayerId(0), GameAction::SetPhaseStops { stops }),
                Ok(SubmittedAction::Applied { .. })
            ));
            assert!(matches!(
                submit_ai_action_proposal_inner(&token, actor, action),
                AiProposalSubmission::Stale { .. }
            ));
        };
        for propose in [llm_route as Propose, heuristic_route] {
            for write_at in 0..2 {
                let proposed = answer_across(propose, write_at, set_a_stop);
                assert_bolt_at_samwise(&proposed, &format!("stop set at {write_at}"));
            }
        }
        set_multiplayer_mode(false);
        clear_game_state();
    }

    /// Installs P0's Familiar offer and returns its checkpoint and local scope once P0 declares and
    /// P1 shortens to its zero place, queueing Lightning Bolt.
    fn queue_zero_place_bolt(case: &str) -> (String, String) {
        install_game_state(Some(familiar_bolt_offer()));
        let LocalCheckpointCapture::Captured {
            json: checkpoint, ..
        } = capture_local_checkpoint_inner(None).expect("the offer is captured")
        else {
            panic!("{case}: a fresh capture is not stale");
        };
        assert!(matches!(
            submit_action_inner(PlayerId(0), declare_twelve()),
            Ok(SubmittedAction::Applied { .. })
        ));
        let (token, actor, shorten) = heuristic_route(PlayerId(1)).expect("P1 answers");
        assert_eq!(shorten, shorten_at(0), "{case}");
        assert!(matches!(
            submit_ai_action_proposal_inner(&token, actor, shorten),
            AiProposalSubmission::Applied { .. }
        ));
        assert!(
            owes_bolt(),
            "{case}: reach-guard: P1 owes the Bolt before the restore"
        );
        let scope = local_game_position_inner()
            .expect("a position")
            .and_then(|position| position.scope)
            .expect("a local scope");
        (checkpoint, scope)
    }

    /// Whether the main engine's session hands P1 Lightning Bolt as its next step.
    fn owes_bolt() -> bool {
        let state = installed_state();
        let owed = phase_ai::take_session_follow_up(
            &state,
            &ai_session_for(&state),
            &AiDecisionContract::issue(&state, PlayerId(1)),
        );
        matches!(&owed, Some(GameAction::CastSpell { object_id, .. })
            if state.objects[object_id].name == "Lightning Bolt")
    }

    /// From the restored offer, P0 declines the shortcut and passes; at P1's priority, with Bolt
    /// castable, nothing is owed.
    fn assert_nothing_owed_at_p1_priority(case: &str) {
        for pick in [
            (|action: &GameAction| matches!(action, GameAction::DeclineShortcut))
                as fn(&GameAction) -> bool,
            |action| matches!(action, GameAction::PassPriority),
        ] {
            let action = issued_actions(AiDecisionContract::issue(&installed_state(), PlayerId(0)))
                .into_iter()
                .find(pick)
                .expect("P0's contract issues the step");
            assert!(matches!(
                submit_action_inner(PlayerId(0), action),
                Ok(SubmittedAction::Applied { .. })
            ));
        }
        let state = installed_state();
        let contract = AiDecisionContract::issue(&state, PlayerId(1));
        assert!(
            contract.candidates.iter().any(|candidate| {
                matches!(&candidate.action, GameAction::CastSpell { object_id, .. }
                    if state.objects[object_id].name == "Lightning Bolt")
            }),
            "{case}: reach-guard: Bolt is castable at P1's priority"
        );
        assert_eq!(
            phase_ai::take_session_follow_up(&state, &ai_session_for(&state), &contract),
            None,
            "{case}"
        );
    }

    /// P1 shortens P0's Familiar loop to its zero place and queues Lightning Bolt on Samwise; an
    /// undo or a restore to P0's offer leaves that answer unowed and reuses the session's memos.
    #[test]
    fn a_restore_drops_the_zero_place_answer_the_replaced_game_queued() {
        type Restore = fn(&str, &str);
        let undo: Restore = |checkpoint, scope| {
            assert_eq!(
                undo_to_checkpoint_inner(checkpoint, scope),
                Ok(UndoOutcome::Restored)
            );
        };
        let restore: Restore = |checkpoint, _| {
            restore_game_state_inner(checkpoint).expect("the checkpoint restores");
        };
        for (route, restore_to) in [("undo", undo), ("restore", restore)] {
            let (checkpoint, scope) = queue_zero_place_bolt(route);
            let before = ai_session_for(&installed_state());
            restore_to(&checkpoint, &scope);
            assert_nothing_owed_at_p1_priority(route);
            assert!(
                Arc::ptr_eq(
                    &before.projection_cache,
                    &ai_session_for(&installed_state()).projection_cache
                ),
                "{route}: the restore does not rebuild the session"
            );
        }
        clear_game_state();
    }

    /// A pool worker restores the exported game in its own instance before scoring; that leaves
    /// P1's queued Bolt owed on the main engine, and an undo there drops it.
    #[test]
    fn a_pool_workers_restore_leaves_the_main_engines_queued_answer() {
        let (checkpoint, scope) = queue_zero_place_bolt("pool");
        let exported =
            with_installed_state_mut(serialize_trusted_game_state).expect("a game is installed");
        let worker_restore = move || {
            let exported = exported.expect("the game exports");
            load_minimal_test_card_database();
            restore_game_state_inner(&exported).expect("the worker restores");
            let _ = ai_session_for(&installed_state());
            restore_game_state_inner(&exported).expect("the worker restores again");
        };
        std::thread::spawn(worker_restore)
            .join()
            .expect("the worker thread completes");
        assert!(owes_bolt(), "the worker's restore leaves P1's answer owed");
        assert_eq!(
            undo_to_checkpoint_inner(&checkpoint, &scope),
            Ok(UndoOutcome::Restored)
        );
        assert_nothing_owed_at_p1_priority("pool");
        clear_game_state();
    }

    /// LLM2: P1's contract issues place 0, but the LLM seat, which proves no stop, is asked over
    /// the Accept and place 1 only, and its reply naming option 1 is admitted as place 1.
    #[test]
    fn an_llm_seat_is_not_offered_the_zero_place_of_a_loop() {
        let window = install_familiar_bolt_window();
        let seat = PlayerId(1);
        let accept = GameAction::RespondToShortcut {
            response: engine::analysis::loop_check::ShortcutResponse::Accept,
        };
        assert_eq!(
            issued_actions(AiDecisionContract::issue(&window, seat)),
            vec![accept.clone(), shorten_at(0), shorten_at(1)],
            "reach-guard: the issued contract holds place 0"
        );
        assert_eq!(
            issued_actions(phase_llm::llm_decision_contract(&window, seat)),
            vec![accept, shorten_at(1)]
        );
        let built = build_for(seat);
        assert_eq!(built["optionCount"], 2, "{built}");
        let body = built["request"]["body"].as_str().expect("a request body");
        assert!(body.contains("Shorten At Iteration 1"), "{body}");
        assert!(!body.contains("Shorten At Iteration 0"), "{body}");

        let resolved = resolve_llm_reply(seat, &built, 200, &anthropic_reply("msg_zero", 1));
        let admitted: Option<GameAction> =
            serde_json::from_value(resolved["proposal"]["action"].clone()).ok();
        assert_eq!(admitted, Some(shorten_at(1)), "{resolved}");
        clear_game_state();
    }

    /// LLM2, pre-cast: with its breakpoint withheld P1's only option at the pre-cast window is the
    /// Accept, a forced move the heuristic plays.
    #[test]
    fn an_llm_seat_is_not_offered_a_precast_breakpoint() {
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::actions::PrecastCopyShortcutResponse;
        use engine::types::game_state::CastPaymentMode;
        use engine::types::zones::Zone;
        const CHAIN_OF_SMOG: &str = "Target player discards two cards. That player may copy this spell and may choose a new target for that copy.";
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let fixture = CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("the test fixture holds Witherbloom Apprentice");
        let db = CardDatabase::from_integration_fixture().expect("the integration fixture loads");
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.add_real_card(p1, "Lightning Bolt", Zone::Hand, &db);
        scenario.add_real_card(p1, "Mountain", Zone::Battlefield, &db);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(p0, "Witherbloom Apprentice", Zone::Battlefield, &fixture);
        let chain = scenario
            .add_spell_to_hand_from_oracle(p0, "Chain of Smog", false, CHAIN_OF_SMOG)
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&chain].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: chain,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Chain of Smog is cast");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(p0)),
            })
            .expect("Chain of Smog targets its caster");
        let WaitingFor::PrecastCopyShortcutOffer { epoch, .. } = runner.state().waiting_for else {
            panic!("no pre-cast offer: {:?}", runner.state().waiting_for);
        };
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
            })
            .expect("P0 proposes the route");
        install_game_state(Some(runner.state().clone()));
        let window = installed_state();
        let (breakpoint, _) =
            engine::ai_support::zero_place_shorten(&window, p1).expect("P1 is issued a breakpoint");
        assert_eq!(
            issued_actions(AiDecisionContract::issue(&window, p1)),
            vec![
                GameAction::PrecastCopyShortcut {
                    epoch,
                    response: PrecastCopyShortcutResponse::Accept,
                },
                breakpoint,
            ],
            "reach-guard: the issued contract holds the breakpoint"
        );
        let built = build_for(p1);
        assert!(built["request"].is_null(), "{built}");
        assert_eq!(built["errorKind"]["kind"], "unsupportedDecision", "{built}");
        clear_game_state();
    }

    /// A standing pass is minted like every proposal: none while a hosted takeback vote is open.
    #[test]
    fn a_standing_pass_mints_no_token_while_a_takeback_vote_is_open() {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        install_llm_decision(p0);
        set_multiplayer_mode(true);
        install_game_state(Some(installed_state()));
        let passed = submit_action_inner(p0, GameAction::PassPriority).expect("installed");
        assert!(matches!(passed, SubmittedAction::Applied { .. }));
        let state = installed_state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: p1 });
        let contract = phase_llm::llm_decision_contract(&state, p1);
        LLM_DECISION_MEMORY.with(|cell| {
            let mut memory = cell.borrow_mut();
            memory.record_decision(p1, &GameAction::PassPriority, &state, &contract);
            assert!(
                memory.standing_pass_available(p1, &state, &contract),
                "reach-guard: P1's standing pass is available"
            );
        });
        let reply = request_takeback_inner(p0, vec![]).expect("installed");
        assert!(matches!(reply, TakebackReply::Requested(_)), "{reply:?}");
        let tokens = || AI_PROPOSALS.with(|registry| registry.borrow().proposals.len());
        let tokens_before = tokens();
        let during_vote = build_for(p1);
        assert!(during_vote.is_null(), "{during_vote}");
        assert_eq!(tokens(), tokens_before);

        cancel_takeback_inner(p0).expect("installed");
        let after_vote = build_for(p1);
        assert_eq!(
            after_vote["proposal"]["action"],
            serde_json::json!(GameAction::PassPriority),
            "control: the standing pass mints once the vote is closed: {after_vote}"
        );
        set_multiplayer_mode(false);
        clear_game_state();
    }

    /// Anthropic's idle expiry for a message thread.
    const IDLE_EXPIRY_MS: u64 = 5 * 60 * 1000;

    /// A reply reporting that the API no longer holds the seat's thread.
    fn thread_not_found() -> serde_json::Value {
        serde_json::json!({
            "type": "error",
            "error": {
                "type": "not_found_error",
                "message": "thread: not found",
                "details": { "error_code": "thread_not_found" },
            },
        })
    }

    /// Build the seat's threaded decision at `now`, under settings revision
    /// `revision`, through the production entry point.
    fn build_llm_decision_at(
        seat: PlayerId,
        revision: u32,
        now: phase_llm::ClockReading,
    ) -> serde_json::Value {
        build_llm_decision_request_inner("Medium", seat.0, THREADED_ENDPOINT, "[]", revision, now)
            .expect("the decision request builds")
    }

    /// Install `seat`'s decision, open its thread, lose it, and recover it
    /// with a create built at `recovered_at`, whose reply `msg_2` is admitted.
    /// Returns the option the seat answers with.
    fn lose_and_recover_llm_thread(seat: PlayerId, recovered_at: phase_llm::ClockReading) -> usize {
        install_llm_decision(seat);
        let choice = non_pass_choice(seat);
        let first = build_llm_decision_at(seat, 0, in_step(0));
        resolve_llm_reply_at(
            seat,
            &first,
            200,
            &anthropic_reply("msg_1", choice),
            in_step(0),
        );
        let second = build_llm_decision_at(seat, 0, in_step(500));
        resolve_llm_reply_at(seat, &second, 404, &thread_not_found(), in_step(500));
        let recovery = build_llm_decision_at(seat, 0, recovered_at);
        assert_eq!(
            thread_of(&recovery),
            serde_json::json!({ "type": "create" })
        );
        resolve_llm_reply_at(
            seat,
            &recovery,
            200,
            &anthropic_reply("msg_2", choice),
            recovered_at,
        );
        choice
    }

    /// A message thread expires five idle minutes after its last request
    /// (Anthropic: "It expires 5 minutes after its last request"), timed on the
    /// caller's two clocks, which both entry points hand on to the seat's
    /// thread: the build's clocks stamp each request, and the reply's clocks
    /// judge a loss. A recovery thread reported lost at its first continue
    /// once both clocks have run past that expiry has simply expired, and the
    /// resend recovers it again, even when the continue was built well before
    /// the expiry. Reported lost sooner, by both clocks, the API cannot store
    /// the conversation, and its next decision is self-contained.
    #[test]
    fn the_entry_points_time_a_threads_idle_expiry_on_the_callers_clocks() {
        let seat = PlayerId(1);
        let choice = lose_and_recover_llm_thread(seat, in_step(1_000));

        // Its first continue is built a moment later, and the loss is
        // reported once both clocks are past the expiry: an ordinary expiry,
        // recovered again.
        let continued = build_llm_decision_at(seat, 0, in_step(1_001));
        assert_eq!(
            thread_of(&continued),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_2" })
        );
        let after_expiry = 1_000 + IDLE_EXPIRY_MS;
        resolve_llm_reply_at(
            seat,
            &continued,
            404,
            &thread_not_found(),
            in_step(after_expiry),
        );
        let recovered_again = build_llm_decision_at(seat, 0, in_step(after_expiry));
        assert_eq!(
            thread_of(&recovered_again),
            serde_json::json!({ "type": "create" })
        );

        // That recovery's first continue is reported lost a moment later,
        // within the expiry by both clocks: the conversation is one the API
        // cannot store.
        resolve_llm_reply_at(
            seat,
            &recovered_again,
            200,
            &anthropic_reply("msg_3", choice),
            in_step(after_expiry),
        );
        let soon_after = build_llm_decision_at(seat, 0, in_step(after_expiry + 1));
        assert_eq!(
            thread_of(&soon_after),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_3" })
        );
        resolve_llm_reply_at(
            seat,
            &soon_after,
            404,
            &thread_not_found(),
            in_step(after_expiry + 2),
        );
        let self_contained = build_llm_decision_at(seat, 0, in_step(after_expiry + 2));
        assert!(
            self_contained["request"].is_object(),
            "a request is built: {self_contained}"
        );
        assert_eq!(thread_of(&self_contained), serde_json::Value::Null);

        clear_game_state();
    }

    /// The fifth review's case, through both entry points. A recovery
    /// thread's first continue waits on its build while the machine sleeps
    /// for 310 seconds: the monotonic clock stops, and a correction steps the
    /// wall clock back twenty seconds, so the wall clock moves 290 seconds
    /// and the monotonic clock almost none. The API reports the expired
    /// thread lost, and the conversation gets exactly one fresh create, which
    /// then threads as before.
    #[test]
    fn a_sleep_and_a_clock_step_while_a_recovery_continue_is_built_recover_the_thread_once() {
        let seat = PlayerId(1);
        let choice = lose_and_recover_llm_thread(seat, in_step(1_000));
        let continued = build_llm_decision_at(seat, 0, in_step(1_001));
        assert_eq!(
            thread_of(&continued),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_2" })
        );

        let after_sleep = phase_llm::ClockReading {
            wall_ms: 1_001 + 310_000 - 20_000,
            monotonic_ms: 1_002,
        };
        resolve_llm_reply_at(seat, &continued, 404, &thread_not_found(), after_sleep);
        let resent = build_llm_decision_at(seat, 0, after_sleep);
        assert_eq!(thread_of(&resent), serde_json::json!({ "type": "create" }));
        resolve_llm_reply_at(
            seat,
            &resent,
            200,
            &anthropic_reply("msg_3", choice),
            after_sleep,
        );
        let next = build_llm_decision_at(seat, 0, after_sleep);
        assert_eq!(
            thread_of(&next),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_3" })
        );

        clear_game_state();
    }

    /// The same sleep and clock step, while the recovery's own create is out.
    /// Its first continue is built and reported lost within milliseconds by
    /// either clock, but the thread's idle time runs from the create, and that
    /// interval spans the sleep: the conversation is recovered again, not made
    /// self-contained.
    #[test]
    fn a_sleep_while_a_recovery_create_is_out_leaves_its_idle_time_unknown() {
        let seat = PlayerId(1);
        lose_and_recover_llm_thread(seat, in_step(1_000));
        let woke = phase_llm::ClockReading {
            wall_ms: 1_000 + 310_000 - 20_000,
            monotonic_ms: 1_001,
        };
        let continued = build_llm_decision_at(seat, 0, woke);
        assert_eq!(
            thread_of(&continued),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_2" })
        );
        let reported = phase_llm::ClockReading {
            wall_ms: woke.wall_ms + 2,
            monotonic_ms: woke.monotonic_ms + 2,
        };
        resolve_llm_reply_at(seat, &continued, 404, &thread_not_found(), reported);
        let resent = build_llm_decision_at(seat, 0, reported);
        assert_eq!(thread_of(&resent), serde_json::json!({ "type": "create" }));

        clear_game_state();
    }

    /// The fifth review's opt-out case, through the build entry. The seat's
    /// thread is open and its next continue is built; the player turns
    /// message threads off and on again before any other build, and the
    /// controller drops the continue unsent. Both changes advanced the seat's
    /// settings revision, so its next decision, threaded again, is a create.
    #[test]
    fn a_seats_next_decision_after_its_settings_changed_creates_a_new_thread() {
        let seat = PlayerId(1);
        install_llm_decision(seat);
        let choice = non_pass_choice(seat);
        let opened = build_llm_decision_at(seat, 0, in_step(0));
        assert_eq!(thread_of(&opened), serde_json::json!({ "type": "create" }));
        resolve_llm_reply_at(
            seat,
            &opened,
            200,
            &anthropic_reply("msg_1", choice),
            in_step(0),
        );
        let dropped = build_llm_decision_at(seat, 0, in_step(1));
        assert_eq!(
            thread_of(&dropped),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_1" })
        );

        let back_on = build_llm_decision_at(seat, 2, in_step(2));
        assert_eq!(thread_of(&back_on), serde_json::json!({ "type": "create" }));

        clear_game_state();
    }

    /// The best-of-three tests' card database, installed as the engine's: one
    /// basic Forest, legal in Standard.
    fn install_forest_database() -> Arc<CardDatabase> {
        use engine::types::card_type::{CardType, CoreType, Supertype};

        let forest = engine::types::card::CardFace {
            name: "Forest".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Forest".to_string()],
            },
            color_identity: vec![engine::types::mana::ManaColor::Green],
            ..Default::default()
        };
        let mut printed = serde_json::to_value(&forest).expect("a face serializes");
        printed["legalities"] = serde_json::json!({ "standard": "legal" });
        let database = serde_json::json!({ "forest": printed }).to_string();
        let database =
            Arc::new(CardDatabase::from_json_str(&database).expect("the card database loads"));
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::clone(&database)));
        database
    }

    /// 60 Forests and a 15-card Forest sideboard a seat.
    fn forest_decks() -> DeckList {
        let seat = || PlayerDeckList {
            main_deck: vec!["Forest".to_string(); 60],
            sideboard: vec!["Forest".to_string(); 15],
            ..Default::default()
        };
        DeckList {
            player: seat(),
            opponent: seat(),
            ..Default::default()
        }
    }

    #[test]
    fn multiplayer_host_sleeve_projection_keeps_human_and_explicit_ai_sleeves() {
        use serde_json::json;

        for (sleeve, expected) in [
            (
                Some(json!({"type": "Pattern", "pattern": "Slash", "color": "#763137"})),
                Some("Slash"),
            ),
            (None, None),
            (
                Some(json!({"type": "Pattern", "pattern": "Future", "color": "#171e2a"})),
                None,
            ),
            (
                Some(json!({"type": "Pattern", "pattern": 7, "color": "#171e2a"})),
                None,
            ),
        ] {
            clear_game_state();
            set_multiplayer_mode(false);
            install_forest_database();
            let mut decks = serde_json::to_value(forest_decks()).unwrap();
            if let Some(sleeve) = sleeve {
                decks["opponent"]["sleeve"] = sleeve;
            }
            let mut bot = decks["player"].clone();
            bot["sleeve"] = json!({"type": "Pattern", "pattern": "Panel", "color": "#171e2a"});
            decks["ai_decks"] = json!([bot]);
            decks["ai_difficulties"] = json!(["", "Easy"]);
            let started = initialize_game_inner(
                Some(serde_json::from_value(decks).map_err(|error| error.to_string())),
                42,
                Some(Ok(
                    serde_json::to_value(FormatConfig::free_for_all()).unwrap()
                )),
                MatchConfig::default(),
                3,
                Some(0),
                None,
                None,
                InitSessionKind::MultiplayerHost,
            );
            started.expect("multiplayer host admits the deck");

            for viewer in [PlayerId(0), PlayerId(1)] {
                with_installed_state(|state| {
                    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
                    let wire =
                        serde_json::to_value(viewer_snapshot(state, &filtered, viewer)).unwrap();
                    let state = &wire["state"]["state"];
                    assert_eq!(state["players"][1]["sleeve"]["pattern"].as_str(), expected);
                    assert_eq!(
                        state["players"][2]["sleeve"]["pattern"].as_str(),
                        Some("Panel")
                    );
                    let card = filtered.players[1].hand.front().expect("opening hand");
                    assert_eq!(
                        state["card_back_seats"][card.0.to_string()].as_u64(),
                        expected.map(|_| 1)
                    );
                })
                .expect("the game is installed");
            }
        }
        clear_game_state();
    }

    #[test]
    fn local_ai_sleeve_projection_keeps_only_the_submitted_sleeves() {
        use serde_json::json;

        clear_game_state();
        set_multiplayer_mode(false);
        install_forest_database();
        let mut decks = serde_json::to_value(forest_decks()).unwrap();
        decks["ai_decks"] = json!([decks["opponent"].clone()]);
        decks["opponent"]["sleeve"] =
            json!({"type": "Pattern", "pattern": "Slash", "color": "#763137"});
        decks["ai_difficulties"] = json!(["Easy", "Easy"]);
        initialize_game_inner(
            Some(serde_json::from_value(decks).map_err(|error| error.to_string())),
            42,
            Some(Ok(
                serde_json::to_value(FormatConfig::free_for_all()).unwrap()
            )),
            MatchConfig::default(),
            3,
            Some(0),
            None,
            None,
            InitSessionKind::Local,
        )
        .expect("local setup admits the AI decks");

        let wire = with_installed_state(|state| {
            serde_json::to_value(local_seat_client_state(state)).unwrap()
        })
        .unwrap();
        assert_eq!(
            wire["state"]["players"][1]["sleeve"]["pattern"].as_str(),
            Some("Slash")
        );
        assert!(wire["state"]["players"][2]["sleeve"].is_null());
        clear_game_state();
    }

    /// Start game 1 of a legal two-player best-of-three through the public
    /// initializer: 60 Forests and a 15-card sideboard a seat. `first_player`
    /// is the initializer's own argument: `Some(0)` puts P0 on the play at both
    /// seats' mulligan decision, `None` leaves the game at its CR 103.1
    /// starting-player choice. Returns the log as the client accumulates it.
    fn start_a_best_of_three(first_player: Option<u8>) -> Vec<engine::types::log::GameLogEntry> {
        clear_game_state();
        set_multiplayer_mode(false);
        install_forest_database();
        let started = initialize_game_inner(
            Some(Ok(forest_decks())),
            42,
            None,
            MatchConfig {
                match_type: MatchType::Bo3,
                ..MatchConfig::default()
            },
            2,
            first_player,
            None,
            None,
            InitSessionKind::Local,
        )
        .expect("game 1 starts");
        let mut log = Vec::new();
        keep_log(&mut log, &started.log_entries);
        log
    }

    /// Append `entries` to `log`, numbered on the way the client numbers them.
    fn keep_log(
        log: &mut Vec<engine::types::log::GameLogEntry>,
        entries: &[engine::types::log::GameLogEntry],
    ) {
        for entry in entries {
            let mut entry = entry.clone();
            entry.seq = u32::try_from(log.len()).expect("a short log");
            log.push(entry);
        }
    }

    /// Submit `action` through the public entry point, as the client does.
    fn submit_logged(
        log: &mut Vec<engine::types::log::GameLogEntry>,
        actor: PlayerId,
        action: GameAction,
    ) {
        let shown = format!("{action:?}");
        match submit_action_inner(actor, action).expect("a game is installed") {
            SubmittedAction::Applied { result, .. } => keep_log(log, &result.log_entries),
            SubmittedAction::Rejected { rejection } => {
                panic!("{actor:?} {shown} was rejected: {rejection:?}")
            }
        }
    }

    /// Give `seat` an open thread in game 1: its mulligan decision creates the
    /// thread, and keeping its hand is the accepted reply.
    fn open_a_thread_in_game_one(seat: PlayerId, log: &[engine::types::log::GameLogEntry]) {
        let first = build_llm_decision(seat, log);
        assert_eq!(thread_of(&first), serde_json::json!({ "type": "create" }));
        let kept = resolve_llm_reply(seat, &first, 200, &anthropic_reply("msg_1", 0));
        assert!(kept["proposal"].is_object(), "{kept}");
        assert_eq!(
            thread_of(&build_llm_decision(seat, log)),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_1" })
        );
    }

    /// Both seats keep their decks for the next game (CR 100.4).
    fn keep_both_decks(log: &mut Vec<engine::types::log::GameLogEntry>) {
        let unchanged = || GameAction::SubmitSideboard {
            main: vec![engine::types::match_config::DeckCardCount {
                name: "Forest".to_string(),
                count: 60,
            }],
            sideboard: vec![engine::types::match_config::DeckCardCount {
                name: "Forest".to_string(),
                count: 15,
            }],
        };
        submit_logged(log, PlayerId(0), unchanged());
        submit_logged(log, PlayerId(1), unchanged());
    }

    /// P0 concedes game 1 wherever it stands (CR 104.3a) and both seats keep
    /// their decks, which leaves P0, who lost, to choose whether to play or
    /// draw (CR 103.1).
    fn end_game_one(log: &mut Vec<engine::types::log::GameLogEntry>) {
        submit_logged(
            log,
            PlayerId(0),
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        );
        keep_both_decks(log);
        let waiting_for =
            with_state(|state| state.waiting_for.clone()).expect("the game is installed");
        assert!(
            matches!(
                waiting_for,
                WaitingFor::BetweenGamesChoosePlayDraw {
                    player: PlayerId(0),
                    ..
                }
            ),
            "game 1 is over and P0 chooses next: {waiting_for:?}"
        );
    }

    fn trusted_checkpoint_json() -> String {
        with_installed_state(|state| {
            serde_json::to_string(&TrustedGameStateEnvelope::capture(state.clone())).unwrap()
        })
        .unwrap()
    }

    #[test]
    fn rejected_local_action_reports_a_changed_position_after_entry_repair() {
        use std::io::Read;

        clear_game_state();
        set_multiplayer_mode(false);
        let mut json = String::new();
        flate2::read::GzDecoder::new(
            &include_bytes!(
                "../../engine/tests/integration/fixtures/mycoloth_devour_wedge_turn20.json.gz"
            )[..],
        )
        .read_to_string(&mut json)
        .expect("the committed capture inflates");
        let mut envelope: serde_json::Value = serde_json::from_str(&json).unwrap();
        engine::types::game_state::record_captured_onsets(&mut envelope);
        let mut snapshot = envelope["gameState"].take();
        let object = snapshot.as_object_mut().unwrap();
        let frames = object.remove("resolution_stack").unwrap();
        object.insert("resolution_frames".into(), frames);
        object.insert("resolution_state_version".into(), 2.into());
        let wedged =
            serde_json::from_value::<engine::types::resolution::ResolutionStateWire>(snapshot)
                .unwrap()
                .into_game_state();
        assert!(!wedged.resolution_stack.is_empty());

        // Deliberately bypass the public restore finalizer, which repairs this
        // historical capture before a browser action could see the old wedge.
        install_recorded_game(wedged);
        let before = local_game_position_inner().unwrap().unwrap();
        assert!(matches!(
            submit_action_inner(PlayerId(0), GameAction::PassPriority),
            Ok(SubmittedAction::Rejected { .. }),
        ));
        let after = local_game_position_inner().unwrap().unwrap();
        assert_eq!(before.installation, after.installation);
        assert_ne!(before.position, after.position);
        assert!(with_installed_state(|state| state.resolution_stack.is_empty()).unwrap());
        assert!(matches!(
            capture_local_checkpoint_inner(Some(&before.position)).unwrap(),
            LocalCheckpointCapture::Stale
        ));

        clear_game_state();
        let mut healthy = GameState::new_two_player(0);
        healthy.priority_player = PlayerId(1);
        healthy.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        install_recorded_game(healthy);
        let before = local_game_position_inner().unwrap().unwrap();
        assert!(matches!(
            submit_action_inner(PlayerId(0), GameAction::PassPriority),
            Ok(SubmittedAction::Rejected { .. }),
        ));
        let after = local_game_position_inner().unwrap().unwrap();
        assert_eq!(before.position, after.position);
        clear_game_state();
    }

    /// A game with Mirage Mirror and with Ritual Chamber, which was cast. Its other half
    /// is Unholy Annex. Returns the game, the Room and the Mirror.
    fn cast_ritual_chamber() -> (
        engine::game::scenario::GameRunner,
        engine::types::identifiers::ObjectId,
        engine::types::identifiers::ObjectId,
    ) {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::zones::Zone;

        clear_game_state();
        set_multiplayer_mode(false);
        let db = std::sync::Arc::new(CardDatabase::from_integration_fixture().unwrap());
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let room = scenario.add_real_card(P0, "Unholy Annex", Zone::Hand, &db);
        let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, &db);
        for player in [P0, P1] {
            for _ in 0..4 {
                scenario.add_real_card(player, "Forest", Zone::Library, &db);
            }
        }
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), db);
        for color in [ManaType::Black, ManaType::Colorless] {
            for _ in 0..8 {
                let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
                runner.state_mut().add_mana_to_pool(P0, unit).unwrap();
            }
        }
        runner.cast(room).modal_back_face(true).resolve();
        runner.advance_until_stack_empty();
        (runner, room, mirror)
    }

    /// CR 709.5: an undo keeps the triggers of both halves of a Room, each with its
    /// door. Ritual Chamber is cast and Unholy Annex is unlocked.
    #[test]
    fn undo_keeps_both_halves_of_a_room() {
        use engine::game::game_object::RoomDoor;
        use engine::game::scenario::{GameRunner, P0, P1};
        use engine::types::triggers::TriggerMode;

        let (mut runner, room, _) = cast_ritual_chamber();
        runner
            .act(GameAction::UnlockRoomDoor {
                object_id: room,
                door: RoomDoor::Left,
            })
            .expect("the door unlocks");
        runner.advance_until_stack_empty();
        install_recorded_game(runner.state().clone());

        let room_halves = || {
            with_installed_state(|state| {
                let object = &state.objects[&room];
                let doors: Vec<_> = object
                    .base_trigger_definitions
                    .iter()
                    .map(|trigger| (trigger.mode.clone(), trigger.room_door))
                    .collect();
                (doors, object.name.clone())
            })
            .unwrap()
        };
        let both_halves = (
            vec![
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ],
            "Unholy Annex // Ritual Chamber".to_string(),
        );
        assert_eq!(room_halves(), both_halves);

        for first_undo in [true, false] {
            let LocalCheckpointCapture::Captured { context, json } =
                capture_local_checkpoint_inner(None).unwrap()
            else {
                panic!("no position was expected, so none can be stale");
            };
            assert!(matches!(
                submit_action_inner(P0, GameAction::PassPriority),
                Ok(SubmittedAction::Applied { .. })
            ));
            // The first undo ends the recording, so the second one has none to end.
            assert_eq!(has_replay_recording(), first_undo);
            assert_eq!(
                undo_to_checkpoint_inner(&json, &context.scope.unwrap()),
                Ok(UndoOutcome::Restored)
            );
            assert_eq!(room_halves(), both_halves);
            if first_undo {
                assert!(!has_replay_recording());
            }
        }

        // One card, 2 life gained and 2 lost: the trigger works once.
        let mut undone =
            GameRunner::from_state(with_installed_state(|state| state.clone()).unwrap());
        undone.advance_to_end_step();
        undone.advance_until_stack_empty();
        assert_eq!(undone.state().players[0].hand.len(), 1);
        assert_eq!((undone.life(P0), undone.life(P1)), (22, 18));
        clear_game_state();
    }

    /// The same for Unholy Annex that was never cast: Soul Summons manifests it, and
    /// Cloudshift returns it face up with both doors locked. Its left door is unlocked, and
    /// after the undos the right one still makes a Demon.
    #[test]
    fn undo_keeps_both_halves_of_a_room_that_was_never_cast() {
        use engine::game::game_object::RoomDoor;
        use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::triggers::TriggerMode;
        use engine::types::zones::Zone;

        clear_game_state();
        set_multiplayer_mode(false);
        let db = std::sync::Arc::new(CardDatabase::from_integration_fixture().unwrap());
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let room = scenario.add_real_card(P0, "Unholy Annex", Zone::Library, &db);
        let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, &db);
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, &db);
        for player in [P0, P1] {
            for _ in 0..4 {
                scenario.add_real_card(player, "Forest", Zone::Library, &db);
            }
        }
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), db);
        for color in [ManaType::White, ManaType::Black, ManaType::Colorless] {
            for _ in 0..8 {
                let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
                runner.state_mut().add_mana_to_pool(P0, unit).unwrap();
            }
        }
        runner.cast(summons).resolve();
        runner.advance_until_stack_empty();
        assert!(runner.state().objects[&room].face_down);
        runner.cast(cloudshift).target_object(room).resolve();
        runner.advance_until_stack_empty();
        let unlock = |runner: &mut GameRunner, door| {
            let object_id = room;
            runner
                .act(GameAction::UnlockRoomDoor { object_id, door })
                .expect("the door unlocks");
            runner.advance_until_stack_empty();
        };
        unlock(&mut runner, RoomDoor::Left);
        install_recorded_game(runner.state().clone());

        for _ in 0..2 {
            let LocalCheckpointCapture::Captured { context, json } =
                capture_local_checkpoint_inner(None).unwrap()
            else {
                panic!("no position was expected, so none can be stale");
            };
            assert!(matches!(
                submit_action_inner(P0, GameAction::PassPriority),
                Ok(SubmittedAction::Applied { .. })
            ));
            assert_eq!(
                undo_to_checkpoint_inner(&json, &context.scope.unwrap()),
                Ok(UndoOutcome::Restored)
            );
            let doors: Vec<_> = with_installed_state(|state| {
                let triggers = &state.objects[&room].base_trigger_definitions;
                triggers
                    .iter()
                    .map(|trigger| (trigger.mode.clone(), trigger.room_door))
                    .collect()
            })
            .unwrap();
            assert_eq!(
                doors,
                [
                    (TriggerMode::Phase, Some(RoomDoor::Left)),
                    (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                ]
            );
        }

        let mut undone =
            GameRunner::from_state(with_installed_state(|state| state.clone()).unwrap());
        let cast = undone.state().spells_cast_this_game_by_player.values();
        assert!(cast
            .flatten()
            .all(|cast| cast.spell_object_id != Some(room)));
        unlock(&mut undone, RoomDoor::Right);
        undone.advance_to_end_step();
        undone.advance_until_stack_empty();
        // The Demon turns the loss of 2 life into a drain.
        assert_eq!(undone.state().players[0].hand.len(), 1);
        assert_eq!((undone.life(P0), undone.life(P1)), (22, 18));
        clear_game_state();
    }

    /// CR 611.2a + CR 514.2: Mirage Mirror copies Ritual Chamber until end of turn. Two
    /// undos during the copy and one after it leave a plain Mirage Mirror.
    #[test]
    fn undo_lets_a_copy_of_a_room_end_cleanly() {
        use engine::game::game_object::RoomDoor;
        use engine::game::scenario::{GameRunner, P0, P1};
        use engine::types::triggers::TriggerMode;

        let (mut runner, room, mirror) = cast_ritual_chamber();
        runner.activate(mirror, 0).target_object(room).resolve();
        runner.advance_until_stack_empty();
        runner
            .act(GameAction::UnlockRoomDoor {
                object_id: mirror,
                door: RoomDoor::Right,
            })
            .expect("the door unlocks");
        runner.advance_until_stack_empty();

        // One priority pass, taken back.
        let undo_a_pass = || {
            let LocalCheckpointCapture::Captured { context, json } =
                capture_local_checkpoint_inner(None).unwrap()
            else {
                panic!("no position was expected, so none can be stale");
            };
            let WaitingFor::Priority { player } =
                with_installed_state(|state| state.waiting_for.clone()).unwrap()
            else {
                panic!("a player has priority");
            };
            assert!(matches!(
                submit_action_inner(player, GameAction::PassPriority),
                Ok(SubmittedAction::Applied { .. })
            ));
            assert_eq!(
                undo_to_checkpoint_inner(&json, &context.scope.unwrap()),
                Ok(UndoOutcome::Restored)
            );
        };
        let installed =
            || GameRunner::from_state(with_installed_state(|state| state.clone()).unwrap());

        install_recorded_game(runner.state().clone());
        for _ in 0..2 {
            undo_a_pass();
            assert_eq!(installed().state().objects[&mirror].name, "Ritual Chamber");
        }
        let mut runner = installed();
        runner.advance_to_end_step();
        runner.advance_to_upkeep();
        assert_eq!(runner.state().active_player, P1);
        install_recorded_game(runner.state().clone());
        undo_a_pass();
        let mut runner = installed();
        runner.advance_to_end_step();
        runner.advance_to_upkeep();
        runner.advance_to_combat();
        runner.declare_attackers(&[]).expect("no attack");
        runner.advance_to_end_step();

        let state = runner.state();
        assert_eq!((state.phase, state.active_player), (Phase::End, P0));
        assert!(state.stack.is_empty());
        let object = &state.objects[&mirror];
        assert_eq!(object.name, "Mirage Mirror");
        assert_eq!(object.base_name, "Mirage Mirror");
        assert_eq!(object.abilities.len(), 1);
        assert!(object.base_trigger_definitions.is_empty());
        assert!(object.base_static_definitions.is_empty());
        let doors: Vec<_> = state.objects[&room]
            .base_trigger_definitions
            .iter()
            .map(|trigger| (trigger.mode.clone(), trigger.room_door))
            .collect();
        assert_eq!(
            doors,
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ]
        );
        clear_game_state();
    }

    #[test]
    fn checkpoint_restore_requires_the_active_playable_game() {
        let mut log = start_a_best_of_three(Some(0));
        let game_one = trusted_checkpoint_json();
        let before = local_game_position_inner().unwrap().unwrap();
        let game_one_scope = before.scope.clone().unwrap();
        undo_to_checkpoint_inner(&game_one, &game_one_scope)
            .expect("a game-one checkpoint is still live");
        let rewound = local_game_position_inner().unwrap().unwrap();
        assert_eq!(rewound.scope, before.scope);
        assert_eq!(rewound.installation, before.installation);
        assert_ne!(rewound.position, before.position);
        assert!(matches!(
            capture_local_checkpoint_inner(Some(&before.position)).unwrap(),
            LocalCheckpointCapture::Stale
        ));
        assert!(matches!(
            capture_local_checkpoint_inner(Some(&rewound.position)).unwrap(),
            LocalCheckpointCapture::Captured { context, .. } if context.position == rewound.position
        ));

        submit_logged(
            &mut log,
            PlayerId(0),
            GameAction::Concede {
                player_id: PlayerId(0),
            },
        );
        let between = trusted_checkpoint_json();
        assert_eq!(with_installed_state(|state| state.game_number).unwrap(), 2);
        for checkpoint in [&game_one, &between] {
            assert_eq!(
                undo_to_checkpoint_inner(checkpoint, &game_one_scope),
                Err(STALE_GAME_CHECKPOINT.into())
            );
            assert_eq!(trusted_checkpoint_json(), between);
        }

        keep_both_decks(&mut log);
        submit_logged(
            &mut log,
            PlayerId(0),
            GameAction::ChoosePlayDraw { play_first: true },
        );
        let game_two = trusted_checkpoint_json();
        let game_two_context = local_game_position_inner().unwrap().unwrap();
        let game_two_scope = game_two_context.scope.clone().unwrap();
        assert_eq!(game_two_context.installation, before.installation);
        assert_ne!(game_two_scope, game_one_scope);
        assert_eq!(
            undo_to_checkpoint_inner(&game_one, &game_one_scope),
            Err(STALE_GAME_CHECKPOINT.into())
        );
        assert_eq!(trusted_checkpoint_json(), game_two);

        // A legacy raw checkpoint with no match-phase field defaults to
        // InGame. The saved sideboard prompt still bars its restoration.
        let mut legacy =
            serde_json::from_str::<serde_json::Value>(&between).unwrap()["state"].clone();
        legacy.as_object_mut().unwrap().remove("match_phase");
        assert_eq!(
            undo_to_checkpoint_inner(&legacy.to_string(), &game_two_scope),
            Err(STALE_GAME_CHECKPOINT.into())
        );
        let mut terminal = legacy;
        terminal["waiting_for"] = serde_json::json!({
            "type": "GameOver",
            "data": { "winner": 1 },
        });
        assert_eq!(
            undo_to_checkpoint_inner(&terminal.to_string(), &game_two_scope),
            Err(STALE_GAME_CHECKPOINT.into())
        );
        let game_two_raw =
            serde_json::from_str::<serde_json::Value>(&game_two).unwrap()["state"].to_string();
        assert_eq!(
            eligible_local_checkpoints_inner(&[
                game_one.clone(),
                game_two.clone(),
                game_two_raw,
                terminal.to_string(),
                "invalid".to_string(),
            ])
            .unwrap(),
            vec![1, 2]
        );
        undo_to_checkpoint_inner(&game_two, &game_two_scope)
            .expect("a game-two checkpoint is still live");
        assert_eq!(
            with_installed_state(|state| state.match_score.p1_wins).unwrap(),
            1
        );

        restore_game_state_inner(&game_two).expect("ordinary restore installs another lineage");
        let replacement = local_game_position_inner().unwrap().unwrap();
        assert_ne!(replacement.installation, game_two_context.installation);
        assert_eq!(replacement.game_number, game_two_context.game_number);
        assert_eq!(
            undo_to_checkpoint_inner(&game_two, &game_two_scope),
            Err(STALE_GAME_CHECKPOINT.into())
        );
        MULTIPLAYER_MODE.with(|mode| mode.set(true));
        assert!(local_game_position_inner().unwrap().is_none());
        assert!(capture_local_checkpoint_inner(None).is_err());
        MULTIPLAYER_MODE.with(|mode| mode.set(false));

        clear_game_state();
        assert_eq!(
            undo_to_checkpoint_inner(&game_two, &game_two_scope),
            Err(STALE_GAME_CHECKPOINT.into())
        );
        restore_game_state_inner(&game_one).expect("the explicit saved-game restore still loads");
        assert_eq!(with_installed_state(|state| state.game_number).unwrap(), 1);
    }

    /// Whether any of `entries` carries `text`.
    fn logs_text(entries: &[engine::types::log::GameLogEntry], text: &str) -> bool {
        entries.iter().any(|entry| {
            entry.segments.iter().any(|segment| {
                matches!(segment, engine::types::log::LogSegment::Text(shown) if shown.contains(text))
            })
        })
    }

    /// The user message a built request sends.
    fn user_prompt_of(built: &serde_json::Value) -> String {
        let body: serde_json::Value =
            serde_json::from_str(built["request"]["body"].as_str().expect("a request body"))
                .expect("the body is JSON");
        body["messages"][0]["content"]
            .as_str()
            .expect("a user message")
            .to_string()
    }

    /// A best-of-three moves on to its next game without a new-game boundary:
    /// the public restart (`ChoosePlayDraw`) replaces the game in place, and
    /// the client's log runs on across it. The seat's first game-2 decision
    /// creates a new thread, and that thread is shown game 2's history only.
    #[test]
    fn the_next_game_of_a_match_starts_a_fresh_thread_with_its_own_history() {
        let seat = PlayerId(1);
        let mut log = start_a_best_of_three(Some(0));
        open_a_thread_in_game_one(seat, &log);
        end_game_one(&mut log);
        let game_two_from = log.len();
        submit_logged(
            &mut log,
            PlayerId(0),
            GameAction::ChoosePlayDraw { play_first: true },
        );
        let game_number = with_state(|state| state.game_number).expect("the game is installed");
        assert_eq!(game_number, 2);

        // Both games log their start; only game 1 logs its end.
        let (game_one, game_two) = log.split_at(game_two_from);
        assert!(logs_text(game_one, "Game started") && logs_text(game_two, "Game started"));
        assert!(logs_text(game_one, "Game over") && !logs_text(game_two, "Game over"));

        // Nothing between the games touched the seat's thread: only the game
        // number keeps game 2's first decision from continuing it.
        assert!(has_open_llm_thread(seat), "game 1's thread is still open");
        let next_game = build_llm_decision(seat, &log);
        assert_eq!(
            thread_of(&next_game),
            serde_json::json!({ "type": "create" })
        );
        let prompt = user_prompt_of(&next_game);
        assert_eq!(prompt.matches("Game started").count(), 1, "{prompt}");
        assert!(!prompt.contains("Game over"), "game 1 leaked: {prompt}");

        clear_game_state();
    }

    /// A seat that chooses whether to play or draw the next game makes that
    /// choice outside any game: it is today's request, which opens no thread.
    /// Its proposal is the restart, submitted the way the client submits an AI
    /// seat's action, and the next game's first decision starts a new thread.
    #[test]
    fn the_play_draw_choice_between_games_uses_no_thread() {
        let seat = PlayerId(0);
        let mut log = start_a_best_of_three(Some(0));
        open_a_thread_in_game_one(seat, &log);
        end_game_one(&mut log);

        assert!(has_open_llm_thread(seat), "game 1's thread is open");
        let play_draw = build_llm_decision(seat, &log);
        assert_eq!(
            thread_of(&play_draw),
            serde_json::Value::Null,
            "{play_draw}"
        );
        assert!(play_draw["threadTurn"].is_null(), "{play_draw}");
        assert!(
            !has_open_llm_thread(seat),
            "a decision between games ends the seat's thread"
        );
        let chosen = resolve_llm_reply(seat, &play_draw, 200, &anthropic_reply("msg_2", 0));
        let proposal = &chosen["proposal"];
        let action: GameAction =
            serde_json::from_value(proposal["action"].clone()).expect("a proposed action");
        assert!(
            matches!(action, GameAction::ChoosePlayDraw { .. }),
            "{chosen}"
        );
        let restarted = submit_ai_action_proposal_inner(
            proposal["token"].as_str().expect("a proposal token"),
            seat,
            action,
        );
        let AiProposalSubmission::Applied { result } = restarted else {
            panic!("the restart was not applied");
        };
        keep_log(&mut log, &result.log_entries);
        let game_number = with_state(|state| state.game_number).expect("the game is installed");
        assert_eq!(game_number, 2);

        let next_game = build_llm_decision(seat, &log);
        assert_eq!(
            thread_of(&next_game),
            serde_json::json!({ "type": "create" })
        );

        clear_game_state();
    }

    /// Game 1 ends at its CR 103.1 starting-player choice, where P0 concedes
    /// (CR 104.3a), so its whole log precedes any numbered turn and only the
    /// game each entry names keeps it out of game 2's first request. The
    /// sibling whose game 1 reached a numbered turn is
    /// `the_next_game_of_a_match_starts_a_fresh_thread_with_its_own_history`.
    #[test]
    fn a_game_conceded_at_its_starting_player_choice_stays_out_of_the_next_games_request() {
        let mut log = start_a_best_of_three(None);
        let waiting_for =
            with_state(|state| state.waiting_for.clone()).expect("the game is installed");
        assert!(
            matches!(waiting_for, WaitingFor::ChooseStartingPlayer { .. }),
            "game 1 rests at its starting-player choice: {waiting_for:?}"
        );

        end_game_one(&mut log);
        let game_one = log.clone();
        assert!(!game_one.is_empty());
        assert!(
            game_one.iter().all(|entry| entry.turn == 0),
            "game 1 ended before its first turn: {game_one:?}"
        );
        assert!(
            logs_text(&game_one, "loses the game: concession"),
            "{game_one:?}"
        );
        assert!(logs_text(&game_one, "Game over"), "{game_one:?}");

        // The loser's play/draw choice is made on game 1's position, so it
        // reads game 1's history.
        let play_draw = build_llm_decision(PlayerId(0), &log);
        assert!(
            user_prompt_of(&play_draw).contains("Game over"),
            "{play_draw}"
        );

        submit_logged(
            &mut log,
            PlayerId(0),
            GameAction::ChoosePlayDraw { play_first: true },
        );
        let game_number = with_state(|state| state.game_number).expect("the game is installed");
        assert_eq!(game_number, 2);

        let next_game = build_llm_decision(PlayerId(1), &log);
        assert_eq!(
            thread_of(&next_game),
            serde_json::json!({ "type": "create" })
        );
        let prompt = user_prompt_of(&next_game);
        assert_eq!(prompt.matches("Game started").count(), 1, "{prompt}");
        assert!(!prompt.contains("Game over"), "game 1 leaked: {prompt}");
        assert!(
            !prompt.contains("loses the game"),
            "game 1 leaked: {prompt}"
        );

        clear_game_state();
    }

    const EYE_TO_EYE: &str =
        "You and target creature's controller have a staring contest. If you win, destroy that creature.";
    const PLATINUM_ANGEL: &str =
        "Flying\nYou can't lose the game and your opponents can't win the game.";

    /// CR 704.3 + CR 704.5a: a host-driven contest settle runs the
    /// state-based-action check that can end the game. Platinum Angel keeps P1
    /// in the game at 0 life until Eye to Eye destroys it, so game 1 ends
    /// inside the settle, whose host logs the step with the state it left as
    /// `before` and `after` alike. Those entries are game 1's: the loser's
    /// play/draw request reads them, and game 2's first request does not.
    #[test]
    fn a_game_ended_at_a_contest_settle_keeps_its_end_in_that_game() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::log::LogSegment;
        use engine::types::match_config::MatchPhase;
        use engine::types::zones::Zone;

        clear_game_state();
        set_multiplayer_mode(false);
        let database = install_forest_database();

        let mut scenario = GameScenario::new_with_format(FormatConfig::freeform(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain).with_life(P1, 0);
        let angel = scenario
            .add_creature_from_oracle(P1, "Platinum Angel", 4, 4, PLATINUM_ANGEL)
            .as_artifact_creature()
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Eye to Eye", true, EYE_TO_EYE)
            .id();

        // A best-of-three with both seats' decks, as the initializer makes one.
        let mut runner = scenario.build();
        runner.state_mut().set_match_config(MatchConfig {
            match_type: MatchType::Bo3,
            ..MatchConfig::default()
        });
        load_and_hydrate_decks(
            runner.state_mut(),
            &resolve_deck_list(&database, &ComboTable::default(), &forest_decks()),
            Some(&*database),
        );
        engine::game::install_card_db(runner.state_mut(), Arc::clone(&database));

        runner.cast(spell).target_objects(&[angel]).resolve();
        let mut state = runner.state().clone();
        assert!(
            matches!(state.waiting_for, WaitingFor::PhysicalContest { .. }),
            "the cast parks the game on its staring contest: {:?}",
            state.waiting_for
        );

        // The local host's ticks, as `drive_contest_js` runs them. GO is at
        // 3000 and both deadlines at 5000; P0's click stamped 4999 is judged
        // before the delayed tick at 5151, so only P1 has lapsed.
        let tick = |state: &mut GameState, now: u64, clicks: Vec<ContestClickInput>| {
            run_contest_drive(
                state,
                now,
                &[],
                &[],
                clicks,
                &mut phase_ai::contest::AiContestants::default(),
                &mut ChaCha20Rng::seed_from_u64(1),
            )
        };
        let mut log = Vec::new();
        for now in [0, 3_000] {
            keep_log(&mut log, &tick(&mut state, now, Vec::new()).log_entries);
        }
        let WaitingFor::PhysicalContest { contest, .. } = &state.waiting_for else {
            panic!("the contest is running: {:?}", state.waiting_for);
        };
        let click = ContestClickInput {
            contest: contest.id,
            player: P0.0,
            seq: 1,
            at_ms: 4_999.0,
        };
        let settled = tick(&mut state, 5_151, vec![click]);
        keep_log(&mut log, &settled.log_entries);

        assert_eq!(settled.step, "Settled");
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(state.game_number, 2);
        assert_ne!(state.objects[&angel].zone, Zone::Battlefield);
        assert!(
            settled.log_entries.iter().any(|entry| matches!(
                entry.segments.as_slice(),
                [LogSegment::CardName { name, .. }, LogSegment::Text(text)]
                    if name == "Platinum Angel" && text == " is destroyed"
            )),
            "{:?}",
            settled.log_entries
        );
        assert!(
            logs_text(&settled.log_entries, "Game over"),
            "{:?}",
            settled.log_entries
        );
        assert!(
            settled
                .log_entries
                .iter()
                .all(|entry| entry.game_number == 1),
            "game 1's end is logged in game 1: {:?}",
            settled.log_entries
        );

        // The loser chooses whether to play or draw (CR 103.1), from game 1's
        // history; game 2's first request carries none of it.
        install_game_state(Some(state));
        keep_both_decks(&mut log);
        let waiting_for =
            with_state(|state| state.waiting_for.clone()).expect("the game is installed");
        assert!(
            matches!(
                waiting_for,
                WaitingFor::BetweenGamesChoosePlayDraw {
                    player: PlayerId(1),
                    ..
                }
            ),
            "P1, who lost game 1, chooses next: {waiting_for:?}"
        );
        let play_draw = build_llm_decision(PlayerId(1), &log);
        assert!(
            user_prompt_of(&play_draw).contains("Game over"),
            "{play_draw}"
        );

        submit_logged(
            &mut log,
            PlayerId(1),
            GameAction::ChoosePlayDraw { play_first: true },
        );
        let game_number = with_state(|state| state.game_number).expect("the game is installed");
        assert_eq!(game_number, 2);

        let next_game = build_llm_decision(PlayerId(1), &log);
        let prompt = user_prompt_of(&next_game);
        assert_eq!(prompt.matches("Game started").count(), 1, "{prompt}");
        assert!(!prompt.contains("Game over"), "game 1 leaked: {prompt}");
        assert!(!prompt.contains("is destroyed"), "game 1 leaked: {prompt}");

        clear_game_state();
    }

    /// Mindslaver's verbatim Oracle text.
    const MINDSLAVER: &str = "{4}, {T}, Sacrifice Mindslaver: You control target player during \
        that player's next turn. (You see all cards that player could see and make all decisions \
        for them.)";

    /// The seat the client's AI controller asks the game's next decision as:
    /// the engine's authorized submitter, `priority_player`, which is what
    /// `authorizedAiPlayer` in `aiController.ts` reads.
    fn authorized_seat() -> PlayerId {
        with_state(|state| state.priority_player).expect("the game is installed")
    }

    /// Pass priority as the authorized seat until `reached` holds of the game.
    fn pass_until(
        log: &mut Vec<engine::types::log::GameLogEntry>,
        reached: impl Fn(&GameState) -> bool,
    ) {
        for _ in 0..100 {
            if with_state(&reached).expect("the game is installed") {
                return;
            }
            submit_logged(log, authorized_seat(), GameAction::PassPriority);
        }
        panic!("the game never reached the expected point");
    }

    /// Play a three-player game, on the printed Mindslaver, up to the turn it
    /// hands to P2. P1's LLM seat opens its thread (`msg_1`); P2 activates
    /// Mindslaver targeting P1, and it resolves; P1's next decision before
    /// that turn continues the thread (`msg_2`), so the thread is open when
    /// control starts. The engine then sets `turn_decision_controller` to P2
    /// itself, at P1's turn (CR 724.1). Both AI seats use one endpoint,
    /// account and model, the case in which their requests could otherwise
    /// land in one conversation.
    fn reach_the_turn_mindslaver_controls(log: &mut Vec<engine::types::log::GameLogEntry>) {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::ability::TargetRef;
        use engine::types::mana::ManaColor;
        let p2 = PlayerId(2);

        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        // Enough to draw through the turns the tests play.
        for seat in [P0, P1, p2] {
            scenario.with_library_top(seat, &["Forest"; 10]);
        }
        // P1 can cast Lightning Bolt, so each of its decisions offers more
        // than a pass and is put to the provider.
        scenario.add_bolt_to_hand(P1);
        scenario.add_basic_land(P1, ManaColor::Red);
        let mindslaver = scenario
            .add_artifact_from_oracle(p2, "Mindslaver", MINDSLAVER)
            .id();
        for _ in 0..4 {
            scenario.add_basic_land(p2, ManaColor::White);
        }
        install_game_state(Some(scenario.build().state().clone()));

        // P0 passes, and P1 opens its thread.
        submit_logged(log, authorized_seat(), GameAction::PassPriority);
        assert_eq!(authorized_seat(), P1);
        let opened = build_llm_decision(P1, log);
        assert_eq!(thread_of(&opened), serde_json::json!({ "type": "create" }));
        let answered = resolve_llm_reply(
            P1,
            &opened,
            200,
            &anthropic_reply("msg_1", non_pass_choice(P1)),
        );
        assert!(answered["proposal"].is_object(), "{answered}");
        submit_logged(log, P1, GameAction::PassPriority);

        // P2 activates Mindslaver targeting P1, and it resolves.
        assert_eq!(authorized_seat(), p2);
        submit_logged(
            log,
            p2,
            GameAction::ActivateAbility {
                source_id: mindslaver,
                ability_index: 0,
                payment_mode: Default::default(),
            },
        );
        submit_logged(
            log,
            p2,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            },
        );
        pass_until(log, |state| state.stack.is_empty());
        let scheduled = with_state(|state| state.scheduled_turn_controls.clone())
            .expect("the game is installed");
        assert!(
            matches!(
                scheduled.as_slice(),
                [control] if control.target_player == P1 && control.controller == p2
            ),
            "P2 controls P1's next turn: {scheduled:?}"
        );

        // Until then P1's thread is open: its next decision continues it.
        pass_until(log, |state| state.priority_player == P1);
        let continued = build_llm_decision(P1, log);
        assert_eq!(
            thread_of(&continued),
            serde_json::json!({ "type": "continue", "previous_message_id": "msg_1" })
        );
        resolve_llm_reply(
            P1,
            &continued,
            200,
            &anthropic_reply("msg_2", non_pass_choice(P1)),
        );

        // P1's next turn, which the engine hands to P2 (CR 724.1).
        pass_until(log, |state| state.active_player == P1);
        let (controller, waiting_for) =
            with_state(|state| (state.turn_decision_controller, state.waiting_for.clone()))
                .expect("the game is installed");
        assert_eq!(controller, Some(p2));
        assert!(
            matches!(waiting_for, WaitingFor::Priority { player } if player == P1),
            "{waiting_for:?}"
        );
        assert!(
            has_open_llm_thread(P1),
            "P1's thread is open as control starts"
        );
    }

    /// CR 724.1 + CR 724.5, on the printed card. During the turn Mindslaver
    /// hands to P2, P2 makes P1's decisions: the client asks them as P2, the
    /// seat the engine authorizes to submit, and they go out as today's
    /// request, so P2 neither reads nor adds to P1's conversation. That one
    /// authorized build ends P1's thread, the semantic owner's, not P2's.
    /// Once control ends with that turn, P1's own next decision creates a new
    /// thread.
    #[test]
    fn a_turn_mindslaver_controls_uses_no_thread_and_its_owner_then_creates_one() {
        use engine::game::scenario::P1;
        let p2 = PlayerId(2);
        let mut log = Vec::new();
        reach_the_turn_mindslaver_controls(&mut log);

        // The client asks P1's decision as P2, and it is today's request.
        assert_eq!(authorized_seat(), p2);
        let delegated = build_llm_decision(p2, &log);
        assert_eq!(
            thread_of(&delegated),
            serde_json::Value::Null,
            "{delegated}"
        );
        assert!(delegated["threadTurn"].is_null(), "{delegated}");
        assert!(
            !has_open_llm_thread(P1),
            "the authorized build ends the thread of the seat whose decision it is"
        );
        // The reply binds to P1's decision, submitted by P2.
        let made = resolve_llm_reply(
            p2,
            &delegated,
            200,
            &anthropic_reply("msg_3", non_pass_choice(P1)),
        );
        assert_eq!(made["proposal"]["semanticOwner"], P1.0, "{made}");
        assert_eq!(made["proposal"]["actor"], p2.0, "{made}");

        // Control ends with that turn. P1's own next decision, in P2's turn,
        // starts a new thread.
        pass_until(&mut log, |state| {
            state.active_player == p2 && state.priority_player == P1
        });
        assert_eq!(
            with_state(|state| state.turn_decision_controller).expect("the game is installed"),
            None
        );
        let own = build_llm_decision(P1, &log);
        assert_eq!(thread_of(&own), serde_json::json!({ "type": "create" }));

        clear_game_state();
    }

    /// A routing probe, apart from the hand-back sequence: during the turn
    /// Mindslaver hands to P2, P1's decision asked as P1's own seat, which the
    /// controller never does, is P2's to make (CR 724.5), so P1 is asked
    /// nothing. The refused build leaves P1's thread as it was.
    #[test]
    fn a_decision_mindslaver_controls_asked_as_its_owners_seat_builds_no_request() {
        use engine::game::scenario::P1;
        let mut log = Vec::new();
        reach_the_turn_mindslaver_controls(&mut log);

        let history = serde_json::to_string(&log).expect("the log serializes");
        let as_owner = build_llm_decision_request_inner(
            "Medium",
            P1.0,
            THREADED_ENDPOINT,
            &history,
            0,
            in_step(0),
        )
        .expect("the build runs");
        assert_eq!(as_owner, serde_json::Value::Null);
        assert!(
            has_open_llm_thread(P1),
            "a refused build leaves the owner's thread open"
        );

        clear_game_state();
    }

    /// Issue #10999: a seat is asked only a decision it may make. While P1
    /// holds priority, P0 has none, so a build for P0 returns no request
    /// instead of P1's decision rendered from P1's view, P1's hand included.
    #[test]
    fn a_build_for_a_seat_with_no_decision_returns_no_request() {
        let asked = PlayerId(0);
        let acting = PlayerId(1);
        install_llm_decision(acting);

        let built = build_llm_decision_request_inner(
            "Medium",
            asked.0,
            THREADED_ENDPOINT,
            "[]",
            0,
            in_step(0),
        )
        .expect("the build runs");
        assert_eq!(built, serde_json::Value::Null);

        // Reach guard: asked as the seat that holds it, the decision builds.
        build_llm_decision(acting, &[]);

        clear_game_state();
    }

    /// Issue #10939 under CR 724.1 + CR 724.4 + CR 724.5, on the printed card: during the
    /// turn Mindslaver hands to P2, P2 casts P1's Lightning Bolt for P1, and
    /// the target choice is P1's decision, asked as P2. Its options name each
    /// target as P1's board does: P1 is "You" in both, every other seat is
    /// named by number.
    #[test]
    fn the_targets_of_a_decision_mindslaver_controls_are_named_as_its_owners_board_names_them() {
        use engine::game::scenario::P1;
        let p2 = PlayerId(2);
        let mut log = Vec::new();
        reach_the_turn_mindslaver_controls(&mut log);

        assert_eq!(authorized_seat(), p2);
        let (bolt, card_id) = with_state(|state| {
            let bolt = state.players[usize::from(P1.0)]
                .hand
                .iter()
                .copied()
                .find(|id| state.objects[id].name == "Lightning Bolt")
                .expect("P1 holds its Lightning Bolt");
            (bolt, state.objects[&bolt].card_id)
        })
        .expect("the game is installed");
        submit_logged(
            &mut log,
            p2,
            GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            },
        );

        let delegated = build_llm_decision(p2, &log);
        let body = delegated["request"]["body"]
            .as_str()
            .expect("a request body");
        assert!(body.contains("You are Player 1."), "{body}");
        for option in [
            "Choose Target (Target: Player 0)",
            "Choose Target (Target: You)",
            "Choose Target (Target: Player 2)",
        ] {
            assert!(body.contains(option), "{option}\n{body}");
        }

        clear_game_state();
    }

    /// A new game (or a cleared one) never continues the last game's thread.
    #[test]
    fn clearing_the_game_clears_llm_message_threads() {
        clear_game_state();
        let player = PlayerId(1);
        open_llm_thread(player, &GameState::new_two_player(17));
        clear_game_state();
        assert!(
            !has_open_llm_thread(player),
            "clearing the game must clear the seat's message thread"
        );
    }

    /// CR 118.12 + CR 614.17a: a staged payment parked on a recovery checkpoint
    /// carries a second executable board, and settling the payment installs
    /// it. The restore refreshes printed faces on that board as on the live
    /// one: the saved discard prompt is answered and the refreshed face is
    /// still there afterwards.
    ///
    /// The board is the one of the engine's
    /// `a_recovered_payment_reopens_through_checked_restore_and_settles`
    /// (verbatim Oracle texts): P0's draw is a Dredge prompt (Stinkweed Imp),
    /// Maralen of the Mornsong is muted by P2's Humility, and P2 concedes after
    /// the draw leg. Synthetic: the `Composite[draw, discard]` cost is no
    /// printed card's; "Test Card" is the test database's printed face, saved
    /// with Vigilance and printed with Trample.
    #[test]
    fn restore_refreshes_printed_faces_on_a_parked_payments_checkpoint() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::ability::{
            AbilityCost, CardSelectionMode, DiscardSelfScope, Effect, QuantityExpr,
            ResolvedAbility, TargetFilter,
        };
        use engine::types::keywords::Keyword;
        use engine::types::zones::Zone;

        let face = |keyword| engine::types::card::CardFace {
            name: "Test Card".to_string(),
            card_type: engine::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![engine::types::card_type::CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            },
            power: Some(engine::types::ability::PtValue::Fixed(2)),
            toughness: Some(engine::types::ability::PtValue::Fixed(2)),
            keywords: vec![keyword],
            scryfall_oracle_id: Some("oracle-1".to_string()),
            ..Default::default()
        };
        let stale = face(Keyword::Vigilance);
        let printed_faces =
            std::collections::HashMap::from([("test card".to_string(), face(Keyword::Trample))]);
        let db = std::sync::Arc::new(
            CardDatabase::from_json_str(
                &serde_json::to_string(&printed_faces).expect("the face serializes"),
            )
            .expect("the test card database deserializes"),
        );
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));

        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        // Dredge 5 needs five cards to mill.
        let library = [
            "Library 1",
            "Library 2",
            "Library 3",
            "Library 4",
            "Library 5",
            "Library 6",
        ];
        for player in 0..3 {
            scenario.with_library_top(PlayerId(player), &library);
        }
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        scenario
            .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
            .from_oracle_text(
                "Flying\nWhenever this creature deals combat damage to a creature, destroy \
                 that creature.\nDredge 5 (If you would draw a card, you may mill five cards \
                 instead. If you do, return this card from your graveyard to your hand.)",
            );
        scenario.add_creature_from_oracle(
            P1,
            "Maralen of the Mornsong",
            2,
            3,
            "Players can't draw cards.\nAt the beginning of each player's draw step, that \
             player loses 3 life, searches their library for a card, puts it into their hand, \
             then shuffles.",
        );
        scenario.add_enchantment_from_oracle(
            PlayerId(2),
            "Humility",
            "All creatures lose all abilities and have base power and toughness 1/1.",
        );
        scenario.add_card_to_hand(P0, "Hand A");
        scenario.add_card_to_hand(P0, "Hand B");
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let printed = engine::game::deck_loading::create_object_from_card_face(state, &stale, P0);
        engine::game::zones::move_to_zone(state, printed, Zone::Battlefield, &mut Vec::new());
        engine::game::layers::evaluate_layers(state);

        let root = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::EffectCost {
                            effect: Box::new(Effect::Draw {
                                count: QuantityExpr::Fixed { value: 1 },
                                target: TargetFilter::Controller,
                            }),
                        },
                        AbilityCost::Discard {
                            count: QuantityExpr::Fixed { value: 1 },
                            filter: None,
                            selection: CardSelectionMode::Chosen,
                            self_scope: DiscardSelfScope::FromHand,
                        },
                    ],
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        engine::game::effects::resolve_ability_chain(state, &root, &mut Vec::new(), 0)
            .expect("the staged payment resolves");
        apply(state, P0, GameAction::ChooseReplacement { index: 1 })
            .expect("declining Dredge accepts the draw");
        apply(
            state,
            PlayerId(2),
            GameAction::Concede {
                player_id: PlayerId(2),
            },
        )
        .expect("a player can concede at any time");
        let checkpoint = state
            .payment_transaction
            .as_ref()
            .and_then(|transaction| transaction.recovered.as_ref())
            .expect("reach: the concession parks the payment on a recovery checkpoint");
        assert!(matches!(
            checkpoint.state.waiting_for,
            WaitingFor::DiscardChoice { .. }
        ));
        assert!(
            checkpoint.state.objects[&printed]
                .base_keywords
                .contains(&Keyword::Vigilance),
            "reach: the checkpoint holds the face as saved"
        );
        let drawn = checkpoint
            .events
            .iter()
            .find_map(|event| match event {
                GameEvent::CardDrawn {
                    player_id,
                    object_id,
                    ..
                } if *player_id == P0 => Some(*object_id),
                _ => None,
            })
            .expect("the accepted prefix drew a card");

        let json = serde_json::to_string(&PersistedGameState::Raw(Box::new(state.clone())))
            .expect("the state serializes");
        let mut restored = decode_and_rehydrate_restored_game_state(&json, |_| Ok(()))
            .expect("the recovered payment restores")
            .state;
        assert!(
            restored.objects[&printed]
                .base_keywords
                .contains(&Keyword::Trample),
            "reach: the restore refreshed the live board"
        );

        apply(
            &mut restored,
            P0,
            GameAction::SelectCards { cards: vec![drawn] },
        )
        .expect("the restored prompt is answered with the prefix-drawn card");
        assert!(
            restored.payment_transaction.is_none(),
            "the payment settled"
        );
        assert!(
            restored.players[0].graveyard.contains(&drawn),
            "the drawn card was discarded"
        );
        let settled = &restored.objects[&printed];
        assert_eq!(
            (
                settled.base_keywords.contains(&Keyword::Trample),
                settled.base_keywords.contains(&Keyword::Vigilance),
            ),
            (true, false),
            "settlement keeps the refreshed face"
        );
        clear_game_state();
    }

    /// CR 613.1f + CR 616.1: a recovery checkpoint parked on a replacement
    /// choice is checked after its refreshed faces went through the layers.
    /// Humility and Hullbreacher are printed objects of the test database
    /// (verbatim Oracle texts): the face refresh gives Hullbreacher its
    /// printed replacement back until Humility is applied again, and a restore
    /// that checked the prompt before that refused the valid Dredge-only
    /// choice as leaving Hullbreacher out.
    ///
    /// Synthetic: the `Composite[draw, draw]` cost is no printed card's.
    #[test]
    fn restore_applies_layers_to_a_checkpoint_before_checking_its_prompt() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::ability::{
            AbilityCost, Effect, QuantityExpr, ResolvedAbility, TargetFilter,
        };
        use engine::types::card::{CardFace, PrintedCardRef};
        use engine::types::zones::Zone;

        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        // Dredge 5 needs five cards to mill.
        let library = [
            "Library 1",
            "Library 2",
            "Library 3",
            "Library 4",
            "Library 5",
            "Library 6",
            "Library 7",
        ];
        for player in 0..4 {
            scenario.with_library_top(PlayerId(player), &library);
        }
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        scenario
            .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
            .from_oracle_text(
                "Flying\nWhenever this creature deals combat damage to a creature, destroy \
                 that creature.\nDredge 5 (If you would draw a card, you may mill five cards \
                 instead. If you do, return this card from your graveyard to your hand.)",
            );
        let hullbreacher = scenario
            .add_creature_from_oracle(
                P1,
                "Hullbreacher",
                3,
                2,
                "Flash\nIf an opponent would draw a card except the first one they draw in \
                 each of their draw steps, instead you create a Treasure token. (It's an \
                 artifact with \"{T}, Sacrifice this token: Add one mana of any color.\")",
            )
            .id();
        let humility = scenario
            .add_enchantment_from_oracle(
                PlayerId(2),
                "Humility",
                "All creatures lose all abilities and have base power and toughness 1/1.",
            )
            .id();
        let mut runner = scenario.build();
        let state = runner.state_mut();

        // Make the two interacting permanents printed objects of the database.
        let mut printed_faces = std::collections::HashMap::new();
        for (id, oracle_id) in [
            (hullbreacher, "oracle-hullbreacher"),
            (humility, "oracle-humility"),
        ] {
            let object = state.objects.get_mut(&id).expect("the permanent exists");
            let face = CardFace {
                name: object.name.clone(),
                card_type: object.base_card_types.clone(),
                power: object
                    .copiable_base_power(Reader::Outside)
                    .map(engine::types::ability::PtValue::Fixed),
                toughness: object
                    .copiable_base_toughness(Reader::Outside)
                    .map(engine::types::ability::PtValue::Fixed),
                keywords: object.base_keywords.clone(),
                abilities: (*object.base_abilities).clone(),
                triggers: (*object.base_trigger_definitions).clone(),
                static_abilities: (*object.base_static_definitions).clone(),
                replacements: (*object.base_replacement_definitions).clone(),
                scryfall_oracle_id: Some(oracle_id.to_string()),
                ..Default::default()
            };
            object.printed_ref = Some(PrintedCardRef {
                oracle_id: oracle_id.to_string(),
                face_name: face.name.clone(),
            });
            object.base_printed_ref = object.printed_ref.clone();
            printed_faces.insert(face.name.to_lowercase(), face);
        }
        let db = std::sync::Arc::new(
            CardDatabase::from_json_str(
                &serde_json::to_string(&printed_faces).expect("the faces serialize"),
            )
            .expect("the test card database deserializes"),
        );
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));
        engine::game::layers::evaluate_layers(state);

        let draw_leg = || AbilityCost::EffectCost {
            effect: Box::new(Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            }),
        };
        let root = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Composite {
                    costs: vec![draw_leg(), draw_leg()],
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        engine::game::effects::resolve_ability_chain(state, &root, &mut Vec::new(), 0)
            .expect("the staged payment resolves");
        apply(state, P0, GameAction::ChooseReplacement { index: 1 })
            .expect("declining leg 1's Dredge accepts the draw");
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == P0),
            "reach: leg 2's Dredge is offered, got {:?}",
            state.waiting_for
        );
        apply(
            state,
            PlayerId(3),
            GameAction::Concede {
                player_id: PlayerId(3),
            },
        )
        .expect("a player can concede at any time");
        let checkpoint = state
            .payment_transaction
            .as_ref()
            .and_then(|transaction| transaction.recovered.as_ref())
            .expect("reach: the concession parks the payment on a recovery checkpoint");
        assert!(
            matches!(
                checkpoint.state.waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "reach: the checkpoint is parked on leg 2's Dredge choice"
        );
        // Reach: on the checkpoint Humility mutes Hullbreacher, and the face
        // refresh alone gives it its printed replacement back.
        let mut refreshed = (*checkpoint.state).clone();
        let functioning = |state: &GameState| {
            state.objects[&hullbreacher]
                .replacement_definitions
                .iter_all()
                .count()
        };
        assert_eq!(functioning(&refreshed), 0);
        rehydrate_game_from_card_db_with_finalization(
            &mut refreshed,
            &db,
            CardDbRehydrationFinalization::Defer,
        );
        assert_eq!(functioning(&refreshed), 1);
        let hand_before = state.players[0].hand.len();

        let json = serde_json::to_string(&PersistedGameState::Raw(Box::new(state.clone())))
            .expect("the state serializes");
        let mut restored = decode_and_rehydrate_restored_game_state(&json, |_| Ok(()))
            .expect("the Dredge-only prompt is the one the game offers under Humility")
            .state;
        apply(
            &mut restored,
            P0,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("the restored prompt is answered");
        assert!(
            restored.payment_transaction.is_none(),
            "the payment settled"
        );
        assert_eq!(
            restored.players[0].hand.len(),
            hand_before + 2,
            "both legs' cards were drawn"
        );
        assert!(
            !restored
                .objects
                .values()
                .any(|object| object.zone == Zone::Battlefield && object.name == "Treasure"),
            "Hullbreacher stayed muted"
        );
        clear_game_state();
    }
}

/// Production-restore owner pin for the Smackdown ref repair (R8-F1): the
/// engine test proves the shared decode chokepoint heals the ref, but it
/// supplies its own rehydration closure and reads the projection directly —
/// a production restore caller that skipped rehydration would still pass.
/// This test feeds the legacy Turtle Team-Up save through the actual solo
/// owner (`restore_game_state_inner`, the same body the `restore_game_state`
/// shell runs) and asserts on the FIRST SERIALIZED viewer snapshot, exactly
/// like the `exported_state_projects_ai_hand_identity_by_request`
/// precedent: the installed state is read back, projected for the local
/// seat, and asserted on the wire value.
///
/// Real card: Event: Leatherhead's Smackdown, TTMC #20. Verbatim Oracle
/// text: "As a team, the heroes choose a creature with the greatest power
/// among creatures they control. Destroy it. The bosses lose life equal to
/// that creature's power." (preset f13c9091-91b6-51b4-91d5-214180ff03ee,
/// oracle 4e7833c7-e9ff-4550-b2fd-36afe6087e0f). The old-save shape splices
/// the ORIGINAL typo'd scryfall_id (444 for 4a44, no face_name) at the
/// serialized boundary. The expectation is computed from the preset record
/// the repair itself reads, plus a pinned-literal guard — never re-typed.
///
/// Discrimination: a production restore caller that skipped the card-DB
/// rehydration — or a reverted ref repair — leaves the projected graveyard
/// Event carrying the typo'd ref, so the corrected-ref equality on the
/// serialized snapshot flips. Every concealment assertion pairs with a
/// positive reach-guard (revealed + corrected pre-serialize; piles
/// non-empty pre-serialize).
#[cfg(test)]
mod production_restore_owner_regression_tests {
    use super::*;
    use engine::game::deck_loading::{load_deck_into_state, load_horde_library, DeckPayload};
    use engine::game::token_presets::known_token_preset_by_id;
    use engine::types::format::ChallengeDeck;
    use engine::types::phase::Phase;

    fn start_basic_art_restore_fixture(player: Option<PlayerDeckList>) {
        use engine::types::card_type::{CardType, CoreType, Supertype};
        use serde_json::json;

        clear_game_state();
        set_multiplayer_mode(false);
        let forest = engine::types::card::CardFace {
            name: "Forest".into(),
            scryfall_oracle_id: Some("b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6".into()),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Forest".into()],
            },
            ..Default::default()
        };
        let control = engine::types::card::CardFace {
            name: "Control".into(),
            scryfall_oracle_id: Some("uncovered-control".into()),
            card_type: CardType {
                core_types: vec![CoreType::Land],
                ..Default::default()
            },
            ..Default::default()
        };
        let db =
            CardDatabase::from_json_str(&json!({"forest": forest, "control": control}).to_string())
                .unwrap();
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(db)));
        let seat = PlayerDeckList {
            main_deck: vec!["Forest".into(); 12],
            ..Default::default()
        };
        initialize_game_inner(
            Some(Ok(DeckList {
                player: player.clone().unwrap_or_else(|| seat.clone()),
                opponent: if player.is_some() {
                    PlayerDeckList {
                        main_deck: vec!["Control".into(); 12],
                        ..Default::default()
                    }
                } else {
                    seat
                },
                ..Default::default()
            })),
            4910,
            Some(Ok(serde_json::to_value(FormatConfig::freeform()).unwrap())),
            MatchConfig::default(),
            2,
            Some(0),
            None,
            None,
            InitSessionKind::Local,
        )
        .expect("solo Freeform game starts");
    }

    #[test]
    fn import_game_state_bounds_retained_zone_change_source_printing() {
        use engine::types::card_printing::{CardPrinting, SharedPrinting};
        use engine::types::display_only::DisplayOnly;
        use engine::types::zones::Zone;
        use serde_json::{json, Value};

        start_basic_art_restore_fixture(None);
        let id = ObjectId(1);
        let mut candidate = with_installed_state(Clone::clone).unwrap();
        let object = &candidate.objects[&id];
        let mut record = object.snapshot_for_zone_change(id, Some(object.zone), Zone::Battlefield);
        let source = record.trigger_source_context.as_mut().unwrap();
        source.printing =
            DisplayOnly::new(Some(SharedPrinting::new(CardPrinting::owner("m21", "272"))));
        let index = candidate.zone_changes_this_turn.len();
        candidate.zone_changes_this_turn.push_back(record);
        let mut saved = serde_json::to_value(TrustedGameStateEnvelope::capture(candidate)).unwrap();
        let path =
            format!("/state/zone_changes_this_turn/{index}/trigger_source_context/printing/finish");
        let finish = json!({"future": ["opaque", null]});
        let printing = &mut saved["state"]["zone_changes_this_turn"][index]
            ["trigger_source_context"]["printing"];
        assert_eq!(printing["set_code"], "m21");
        printing["finish"] = finish.clone();
        let valid = saved.to_string();
        *saved.pointer_mut(&path).unwrap() = json!("a".repeat(255));
        let invalid = saved.to_string();
        let before = export_game_state_json().unwrap();
        let reason = restore_local_game_state(&invalid, validate_saved_state_finish_bounds)
            .expect_err("the retained zone change exceeds the finish budget");
        assert!(reason.contains(&format!(
            "zone_changes_this_turn[{index}].trigger_source_context.printing.finish"
        )));
        assert_eq!(export_game_state_json().unwrap(), before);

        restore_local_game_state(&valid, validate_saved_state_finish_bounds).unwrap();
        let after: Value = serde_json::from_str(&export_game_state_json().unwrap()).unwrap();
        assert_eq!(after.pointer(&path), Some(&finish));
        restore_game_state_inner(&invalid).expect("trusted restore keeps retained finishes");
        let after: Value = serde_json::from_str(&export_game_state_json().unwrap()).unwrap();
        assert_eq!(after.pointer(&path), saved.pointer(&path));
        clear_game_state();
    }

    #[test]
    fn replay_playback_checks_finish_bounds_before_reconstruction() {
        use serde_json::json;

        start_basic_art_restore_fixture(None);
        let mut log: serde_json::Value =
            serde_json::from_str(&export_replay_log().unwrap()).unwrap();
        let finish = json!({"foil": 7});
        let rows = &mut log["header"]["deck_data"]["opponent"]["printings"];
        *rows = json!([{
            "name": "Forest", "section": "main_deck", "count": 1,
            "printing": {"set_code": "m21", "collector_number": "272", "finish": finish},
        }]);
        assert_eq!(load_replay_for_playback_inner(&log.to_string()), Ok(0));
        log["header"]["deck_data"]["opponent"]["printings"][0]["printing"]["finish"] =
            json!("a".repeat(255));
        let reason = load_replay_for_playback_inner(&log.to_string()).unwrap_err();
        assert!(reason.contains("AI opponent deck: printings[0].printing.finish"));
        REPLAY_PLAYER.with(|cell| {
            let player = cell.take().expect("accepted replay remains installed");
            let printing = &player
                .header()
                .deck_data
                .as_ref()
                .unwrap()
                .opponent
                .printings[0]
                .printing;
            assert_eq!(printing.finish.as_ref(), Some(&finish));
        });
        clear_game_state();
    }

    #[test]
    fn owner_printing_trusted_restore_preserves_saved_appearance() {
        use serde_json::{json, Value};

        start_basic_art_restore_fixture(None);
        let saved: Value = serde_json::from_str(&export_game_state_json().unwrap()).unwrap();
        let id = ObjectId(1);
        let key = id.0.to_string();
        let card_id = saved["state"]["objects"][&key]["card_id"].clone();
        assert!(!card_id.is_null());
        let stamp = json!({
            "set_code": "m21",
            "collector_number": "273",
            "automatic_art_catalog_version": 1,
        });
        for expected in [Some(&stamp), None] {
            let mut input = saved.clone();
            let object = input["state"]["objects"][&key].as_object_mut().unwrap();
            for field in ["printing", "base_printing"] {
                match expected {
                    Some(stamp) => {
                        object.insert(field.into(), stamp.clone());
                    }
                    None => {
                        object.remove(field);
                    }
                }
                assert_eq!(object.get(field), expected);
            }
            restore_game_state_inner(&input.to_string()).expect("the trusted save restores");
            let (installed, wire) = with_installed_state(|state| {
                (
                    serde_json::to_value(&state.objects[&id]).unwrap(),
                    serde_json::to_value(local_seat_client_state(state)).unwrap(),
                )
            })
            .unwrap();
            let visible = &wire["state"]["objects"][&key];
            for object in [&installed, visible] {
                assert_eq!(object["name"], "Forest");
                assert_eq!(object["card_id"], card_id);
                for field in ["printing", "base_printing"] {
                    assert_eq!(object.get(field), expected);
                }
            }
        }
        clear_game_state();
    }

    #[test]
    fn local_deck_sleeve_reaches_the_projected_seat() {
        use serde_json::json;

        for (design, expected) in [
            (Some("Panel"), Some("Panel")),
            (None, None),
            (Some("Future"), None),
        ] {
            let mut submitted = json!({
                "main_deck": vec!["Forest"; 12]
            });
            if let Some(design) = design {
                submitted["sleeve"] =
                    json!({"type": "Pattern", "pattern": design, "color": "#171e2a"});
            }
            start_basic_art_restore_fixture(Some(serde_json::from_value(submitted).unwrap()));
            let wire = with_installed_state(|state| {
                serde_json::to_value(local_seat_client_state(state)).unwrap()
            })
            .unwrap();
            assert_eq!(
                wire["state"]["players"][0]["sleeve"]["pattern"].as_str(),
                expected
            );
            assert!(wire["state"]["players"][1]["sleeve"].is_null());
            clear_game_state();
        }
    }

    #[test]
    fn owner_printing_trusted_restore_round_trips_automatic_copy_mapping() {
        use engine::types::card_printing::{CardPrinting, DeckPrinting, DeckSection};
        use serde_json::{json, Value};

        start_basic_art_restore_fixture(Some(PlayerDeckList {
            main_deck: ["Forest", "Forest", "Forest", "Control"]
                .map(str::to_string)
                .into(),
            printings: vec![DeckPrinting {
                section: DeckSection::MainDeck,
                name: "Forest".into(),
                count: 1,
                printing: CardPrinting::owner("m21", "272"),
            }],
            ..Default::default()
        }));
        let saved = export_game_state_json().unwrap();
        let envelope: Value = serde_json::from_str(&saved).unwrap();
        restore_game_state_inner(&saved).expect("the assigned game restores");
        let wire = with_installed_state(|state| {
            serde_json::to_value(local_seat_client_state(state)).unwrap()
        })
        .unwrap();
        for (id, name, stamp) in [
            (
                1,
                "Forest",
                json!({"set_code":"m21", "collector_number":"272", "automatic_art_catalog_version":1}),
            ),
            (2, "Control", Value::Null),
            (
                3,
                "Forest",
                json!({"set_code":"m21", "collector_number":"273", "automatic_art_catalog_version":1}),
            ),
            (
                4,
                "Forest",
                json!({"set_code":"m21", "collector_number":"272"}),
            ),
        ] {
            for snapshot in [&envelope, &wire] {
                let object = &snapshot["state"]["objects"][id.to_string()];
                assert_eq!(object["name"], name);
                assert_eq!(object["card_id"], id);
                for field in ["printing", "base_printing"] {
                    assert_eq!(object[field], stamp);
                }
            }
        }
        clear_game_state();
    }

    #[test]
    fn production_restore_owner_repairs_revealed_smackdown_ref_on_first_serialized_snapshot() {
        clear_game_state();
        set_multiplayer_mode(false);
        let saved_card_db = CARD_DB.with(|cell| cell.borrow().clone());
        load_minimal_test_card_database();

        // Two-seat Turtle Team-Up, mirroring `boss.rs::turtle_teamup_game`:
        // emblem plus stage-1 deploy, then the 27-card event library
        // (token-layout, so no card DB is needed for setup).
        let mut state = GameState::new(
            FormatConfig::horde(ChallengeDeck::TurtleTeamUpHorde.default_ruleset()),
            2,
            42,
        );
        let horde = state.format_config.archenemy_player().expect("Horde seat");
        assert_eq!(horde, PlayerId(0), "the Horde occupies the local seat");
        load_deck_into_state(&mut state, &DeckPayload::default());
        load_horde_library(
            &mut state,
            &CardDatabase::default(),
            horde,
            ChallengeDeck::TurtleTeamUpHorde,
        );
        let hero = state
            .players
            .iter()
            .map(|player| player.id)
            .find(|&id| id != horde)
            .expect("a survivor seat");

        // The repair's own authority for the expectation: preset identity
        // in, corrected ref out. The Smackdown preset carries its art ref,
        // so this is exactly what the in-engine repair stamps.
        let expected_smackdown_ref =
            known_token_preset_by_id("f13c9091-91b6-51b4-91d5-214180ff03ee")
                .expect("Smackdown preset resolves")
                .token_image_ref
                .clone()
                .expect("Smackdown preset carries its art ref");
        assert_eq!(
            expected_smackdown_ref.scryfall_id, "fac36345-b2fb-4a44-a499-f68bbe87e736",
            "the preset carries the corrected post-PR art ref"
        );
        assert_eq!(
            expected_smackdown_ref.preset_id, "f13c9091-91b6-51b4-91d5-214180ff03ee",
            "preset identity round-trips"
        );

        // Rig the Smackdown on top of the event deck (the established
        // `boss.rs` reveal-driver pattern).
        let library: Vec<ObjectId> = state
            .players
            .iter()
            .find(|player| player.id == horde)
            .expect("horde seat")
            .library
            .iter()
            .copied()
            .collect();
        let smackdown = library
            .into_iter()
            .find(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|object| object.name == "Event: Leatherhead's Smackdown")
            })
            .expect("the event deck must contain Leatherhead's Smackdown");
        {
            let seat = state
                .players
                .iter_mut()
                .find(|player| player.id == horde)
                .expect("horde seat");
            seat.library.retain(|id| *id != smackdown);
            seat.library.push_front(smackdown);
        }

        // Park priority with the survivor on the Horde's turn — the beat
        // after the Horde's own pass. The survivor's production pass hands
        // priority back to the Horde, and the pipeline's wave gate
        // (`player == active_player`, empty stack, positive budget) fires
        // the reveal on that same beat. This is the production action path
        // (`submit_action_inner`, the same body the live shell runs), not a
        // direct reveal call — engine-wasm cannot reach the `pub(crate)`
        // reveal driver, which is exactly why the R7 engine test had to
        // call it directly.
        state.phase = Phase::PreCombatMain;
        state.active_player = horde;
        state.priority_player = hero;
        state.waiting_for = WaitingFor::Priority { player: hero };
        state.horde_wave_remaining = 1;
        install_game_state(Some(state));
        match submit_action_inner(hero, GameAction::PassPriority) {
            Ok(SubmittedAction::Applied { .. }) => {}
            Ok(SubmittedAction::Rejected { rejection }) => {
                panic!("the survivor's pass must apply, got rejection {rejection:?}")
            }
            Err(error) => panic!("the survivor's pass must apply, got error {error:?}"),
        }

        // Positive reach-guards on the live installed state: the reveal
        // settled synchronously with no parked prompt, the Event sits in
        // the Boss graveyard carrying the corrected ref, and both hidden
        // piles are non-empty — so no later assertion passes vacuously.
        let (hidden_library, pile_boss) = with_installed_state(|state| {
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "no prompt parks on the reveal beat"
            );
            assert!(
                state
                    .players
                    .iter()
                    .find(|player| player.id == horde)
                    .expect("horde seat")
                    .graveyard
                    .contains(&smackdown),
                "the revealed Smackdown must sit in the Boss graveyard pre-serialize"
            );
            assert_eq!(
                state
                    .objects
                    .get(&smackdown)
                    .expect("revealed Event")
                    .token_image_ref,
                Some(expected_smackdown_ref.clone()),
                "precondition: the live reveal stamps the corrected ref"
            );
            (
                *state
                    .players
                    .iter()
                    .find(|player| player.id == horde)
                    .expect("horde seat")
                    .library
                    .front()
                    .expect("the event deck still holds cards after one reveal"),
                *state
                    .boss_deck
                    .front()
                    .expect("the Boss pile survives setup"),
            )
        })
        .expect("a game is installed");

        // Production envelope (`export_game_state_json` shape), then the
        // pre-PR regression spliced in AT THE SERIALIZED BOUNDARY: every
        // display route omitted, and every Smackdown ref rewritten to the
        // historical typo'd printing (444 for 4a44, no face_name).
        let json = export_game_state_json().expect("production export serializes");
        let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse the envelope");
        let objects = value
            .get_mut("state")
            .and_then(|envelope| envelope.get_mut("objects"))
            .and_then(|objects| objects.as_object_mut())
            .expect("the envelope carries the objects map");
        for obj in objects.values_mut() {
            obj.as_object_mut()
                .expect("saved object")
                .remove("display_source");
        }
        let mut rewrote = 0;
        for obj in objects.values_mut() {
            let is_smackdown = obj
                .get("token_image_ref")
                .and_then(|image_ref| image_ref.get("preset_id"))
                .and_then(serde_json::Value::as_str)
                == Some("f13c9091-91b6-51b4-91d5-214180ff03ee");
            if is_smackdown {
                obj["token_image_ref"] = serde_json::json!({
                    "scryfall_id": "fac36345-b2fb-444-a499-f68bbe87e736",
                    "scryfall_oracle_id": "4e7833c7-e9ff-4550-b2fd-36afe6087e0f",
                    "preset_id": "f13c9091-91b6-51b4-91d5-214180ff03ee",
                });
                rewrote += 1;
            }
        }
        assert!(
            rewrote >= 1,
            "the boundary splice must regress at least the revealed Smackdown"
        );
        let stripped = serde_json::to_string(&value).expect("re-serialize the old save");
        assert!(
            !stripped.contains("display_source"),
            "precondition: the old save omits every display route"
        );

        // Through THE ACTUAL OWNER: the solo restore caller with its own
        // rehydrate wiring, not a test-supplied closure.
        assert!(!is_multiplayer_mode(), "restore runs as the solo owner");
        restore_game_state_inner(&stripped).expect("the production owner restores the old save");

        // FIRST SERIALIZED viewer snapshot, exactly like the hand-disclosure
        // precedent: installed state, local-seat (Horde-seat) projection,
        // then assertions on the wire value.
        let wire = with_installed_state(|state| {
            serde_json::to_value(local_seat_client_state(state)).expect("client state serializes")
        })
        .expect("a game is installed");
        let shown = &wire["state"]["objects"][smackdown.0.to_string()];
        assert_eq!(
            shown["name"].as_str(),
            Some("Event: Leatherhead's Smackdown"),
            "the graveyard Event keeps its name"
        );
        assert_eq!(
            shown["display_visible_to_viewer"].as_bool(),
            Some(true),
            "the revealed Event is visible to the viewer"
        );
        assert_eq!(
            shown["display_source"].as_str(),
            Some("Token"),
            "routing repaired through the production owner"
        );
        // THE discriminating assertion: a production restore caller that
        // skipped rehydration leaves the typo'd ref here, so this flips.
        assert_eq!(
            shown["token_image_ref"]["scryfall_id"].as_str(),
            Some(expected_smackdown_ref.scryfall_id.as_str()),
            "the first serialized snapshot must show the corrected ref for the graveyard Event"
        );
        assert_eq!(
            shown["token_image_ref"]["preset_id"].as_str(),
            Some("f13c9091-91b6-51b4-91d5-214180ff03ee"),
            "preset identity survives the owner restore"
        );

        // Both hidden piles stay concealed in the Horde-seat snapshot: the
        // remaining event library and the face-down Boss pile.
        for (id, what) in [(hidden_library, "library card"), (pile_boss, "pile Boss")] {
            let hidden = &wire["state"]["objects"][id.0.to_string()];
            assert_eq!(
                hidden["name"].as_str(),
                Some("Hidden Card"),
                "{what} name concealed"
            );
            assert!(
                !hidden["display_visible_to_viewer"]
                    .as_bool()
                    .unwrap_or(false),
                "{what} visibility concealed"
            );
            // `Card` is the skip-serialized default: the concealed routing
            // rides the wire as an absent key (the same shape as the
            // pre-PR omission, which deserializes back to `Card`).
            assert!(
                hidden.get("display_source").is_none(),
                "{what} routing concealed"
            );
            assert!(
                hidden.get("token_image_ref").is_none(),
                "{what} art ref concealed"
            );
            assert!(
                !hidden
                    .get("is_horde_deck_token")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                "{what} Horde flag concealed"
            );
        }

        CARD_DB.with(|cell| *cell.borrow_mut() = saved_card_db);
        clear_game_state();
        set_multiplayer_mode(false);
    }

    /// CR 805.5b + CR 810.4: a genuine pre-fix-writer export of the stuck team
    /// window — `Priority { P0 }` with `{P0, P2, P3}` recorded and P1 owing —
    /// loads through the production loader; P0's re-pass exposes P1 with the
    /// spell pending, and P1's pass completes the round so the pending printed
    /// Bolt resolves for 3 (CR 120.3a: damage ⇒ life loss, shared per CR 810.4).
    ///
    /// Fixture provenance: captured at writer commit
    /// `29f1e649934af1ec943d923b4a6ae04d560006a9` (parent of the `09978cc7b`
    /// rotation fix) by driving the same witness (2HG seed 42, P2 Bolts P0,
    /// P2/P3/P0 pass) and exporting via `export_game_state_json`:
    /// `cargo test -p engine-wasm --lib capture_stuck_window_prefixed_bolt_for_fixture`
    /// with `PHASE_CAPTURE_OUT` naming the output file (temporary driver, never
    /// committed). Committed UNCHANGED as
    /// `crates/engine-wasm/tests/fixtures/stuck_window_prefixed_bolt_29f1e64.json`
    /// (SHA-256 `E1E62DCC30FECD7D1F70F53BF02316E52FAF0187C0668BBE413157C8B8D38EC0`,
    /// re-checkable with `Get-FileHash`); the test feeds `include_str!` output
    /// directly to `restore_game_state_inner` with no splice or edit.
    #[test]
    fn old_writer_stuck_window_restores_and_teammate_pass_resolves_bolt() {
        use engine::game::players::team_life_total;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::ability::TargetRef;
        use engine::types::game_state::StackEntryKind;
        use engine::types::mana::{ManaCostShard, ManaType, ManaUnit};
        use serde_json::json;

        const P2: PlayerId = PlayerId(2);
        const P3: PlayerId = PlayerId(3);
        const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

        clear_game_state();
        set_multiplayer_mode(false);
        let saved_card_db = CARD_DB.with(|cell| cell.borrow().clone());
        load_minimal_test_card_database();

        // 2HG on P0's team turn: P2 holds a printed Bolt (verbatim Oracle,
        // printed {R} cost) plus exactly the red to cast it.
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let bolt = scenario
            .add_spell_to_hand_from_oracle(P2, "Lightning Bolt", true, LIGHTNING_BOLT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .id();
        scenario.with_mana_pool(
            P2,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        runner.state_mut().active_player = P0;
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

        // Reach the cast window through production passes: the active team
        // passes across the table to the opposing representative.
        apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
        apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P2
            ),
            "P2 must hold priority to cast, got {:?}",
            runner.state().waiting_for
        );

        // P2 casts at P0 through the cast pipeline. The commit leaves the
        // spell pending on the stack — `.resolve()` would drive every pass
        // and resolve it, and the pending window below is the point.
        let _committed = runner.cast(bolt).target_player(P0).commit();
        assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
        // A cast clears recorded passes, so the pre-cast P0/P1 passes are
        // gone and the round below starts clean.
        assert!(
            runner.state().priority_passes.is_empty(),
            "a cast must clear recorded passes"
        );
        assert!(
            runner.state().players[2].mana_pool.is_empty(),
            "the printed {{R}} cost must spend P2's pool exactly"
        );
        // Liveness: the pending entry is P2's Bolt spell aimed at P0.
        let pending = runner.state().stack.back().expect("the Bolt is pending");
        assert_eq!(pending.controller, P2);
        assert_eq!(runner.state().objects[&pending.id].name, "Lightning Bolt");
        let StackEntryKind::Spell {
            ability: Some(ability),
            ..
        } = &pending.kind
        else {
            panic!("the pending Bolt must carry its resolving ability");
        };
        assert_eq!(ability.targets, vec![TargetRef::Player(P0)]);

        // CR 805.5b: the caster's team passes back across the table. The
        // window rotates P2 → P3 → P0 → P1 instead of parking on a passed
        // representative.
        apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P3
            ),
            "rotation must hand the window to P3, got {:?}",
            runner.state().waiting_for
        );
        apply(runner.state_mut(), P3, GameAction::PassPriority).expect("P3 passes");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P0
            ),
            "the opposing team complete, priority must return to P0, got {:?}",
            runner.state().waiting_for
        );
        apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");

        // Rotation proof: post-rotation the live window names P1 — the
        // teammate who still owes — with P2/P3/P0 recorded. The P0-parked
        // shape loaded from the pre-fix fixture below is unproducible by this code.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P1
            ),
            "rotation must hand the live window to P1, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner
                .state()
                .priority_passes
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from([P0, P2, P3]),
            "P2/P3/P0 recorded, P1 owing"
        );
        let life_before = team_life_total(runner.state(), P0);

        // The old-writer artifact: a genuine pre-fix-writer export, fed UNCHANGED
        // into the production loader — no splice, no edit.
        let stuck = include_str!("../tests/fixtures/stuck_window_prefixed_bolt_29f1e64.json");
        let value: serde_json::Value =
            serde_json::from_str(stuck).expect("parse the fixture envelope");
        let saved = value.get("state").expect("the envelope carries the state");
        // Provenance: the live drive above names P1 (its rotation assert is the
        // unproducibility witness). The waiting-seat and priority-cursor asserts
        // below reject a current-writer substitution; the pass records and the
        // pending Bolt target are the same on both writers.
        assert_eq!(
            saved["waiting_for"]["data"]["player"],
            json!(0),
            "fixture provenance: the pre-fix export parks the window on P0"
        );
        assert_eq!(
            saved["priority_player"],
            json!(0),
            "fixture provenance: the pre-fix export parks the cursor on P0"
        );
        assert_eq!(
            saved["priority_passes"],
            json!([0, 2, 3]),
            "fixture provenance: the pre-fix export records P2/P3/P0 with P1 owing"
        );
        let back = saved["stack"]
            .as_array()
            .and_then(|stack| stack.last())
            .expect("the Bolt is pending in the fixture");
        assert_eq!(
            back["kind"]["type"],
            json!("Spell"),
            "fixture provenance: the pending entry is a spell"
        );
        assert_eq!(
            back["kind"]["data"]["ability"]["targets"],
            json!([{"Player": 0}]),
            "fixture provenance: the pending Bolt targets P0"
        );

        // Through THE ACTUAL OWNER: the solo restore caller with its own
        // rehydrate wiring, not a test-supplied closure.
        assert!(!is_multiplayer_mode(), "restore runs as the solo owner");
        restore_game_state_inner(stuck).expect("the production owner restores the old save");

        // The stuck shape survives the restore: parked P0 window, stuck
        // records, pending Bolt.
        with_installed_state(|state| {
            assert!(
                matches!(
                    state.waiting_for,
                    WaitingFor::Priority { player } if player == P0
                ),
                "the stuck window must survive the restore, got {:?}",
                state.waiting_for
            );
            assert_eq!(state.priority_player, P0, "the stuck cursor must survive");
            for seat in [P0, P2, P3] {
                assert!(
                    state.priority_passes.contains(&seat),
                    "the stuck pass record for {seat:?} must survive"
                );
            }
            assert!(
                !state.priority_passes.contains(&P1),
                "P1 must still owe after the restore"
            );
            let entry = state.stack.back().expect("the Bolt must still be pending");
            assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));
            assert_eq!(state.objects[&entry.id].name, "Lightning Bolt");
            assert_eq!(
                team_life_total(state, P0),
                life_before,
                "witness equivalence: the restored game is the same legal game as the live drive"
            );
        })
        .expect("a game is installed");

        // CR 805.5b: the parked teammate re-passes on the restored window and
        // rotation exposes P1 — the teammate who still owes — with the Bolt
        // still pending (CR 117.4: the round is not yet complete, so nothing
        // resolves).
        with_installed_state_mut(|state| {
            apply(state, P0, GameAction::PassPriority)
                .expect("the parked teammate's re-pass is accepted")
        })
        .expect("a game is installed");

        with_installed_state(|state| {
            assert!(
                matches!(
                    state.waiting_for,
                    WaitingFor::Priority { player } if player == P1
                ),
                "rotation must expose P1, got {:?}",
                state.waiting_for
            );
            assert_eq!(
                state.priority_player, P1,
                "the cursor must follow the window to P1"
            );
            for seat in [P0, P2, P3] {
                assert!(
                    state.priority_passes.contains(&seat),
                    "the pass record for {seat:?} must survive the re-pass"
                );
            }
            assert!(
                !state.priority_passes.contains(&P1),
                "P1 must still owe after the re-pass"
            );
            let entry = state.stack.back().expect("the Bolt must still be pending");
            assert_eq!(state.objects[&entry.id].name, "Lightning Bolt");
            let StackEntryKind::Spell {
                ability: Some(ability),
                ..
            } = &entry.kind
            else {
                panic!("the pending Bolt must carry its resolving ability");
            };
            assert_eq!(ability.targets, vec![TargetRef::Player(P0)]);
        })
        .expect("a game is installed");

        // CR 805.5b: P1 — exposed by the rotation above — passes on the live
        // window; every living member has now passed in succession, so the
        // pass resolves the top of the stack (CR 117.4).
        let _completion = with_installed_state_mut(|state| {
            apply(state, P1, GameAction::PassPriority)
                .expect("P1's pass completes the round on the rotated window")
        })
        .expect("a game is installed");

        with_installed_state(|state| {
            assert!(state.stack.is_empty(), "P1's pass must resolve the Bolt");
            assert_eq!(
                team_life_total(state, P0),
                life_before - 3,
                "Bolt deals 3 to P0's team (CR 120.3a + CR 810.4)"
            );
            assert!(
                matches!(
                    state.waiting_for,
                    WaitingFor::Priority { player } if player == P0
                ),
                "priority must return to the active player, got {:?}",
                state.waiting_for
            );
            assert_eq!(state.phase, Phase::PreCombatMain);
            assert!(
                state.priority_passes.is_empty(),
                "passes reset after the round resolves"
            );
        })
        .expect("a game is installed");

        CARD_DB.with(|cell| *cell.borrow_mut() = saved_card_db);
        clear_game_state();
        set_multiplayer_mode(false);
    }
}

#[cfg(test)]
mod combat_prompt_restore_tests {
    use super::*;
    use std::collections::HashSet;

    use engine::game::combat::{build_declare_attackers_waiting_for, AttackTarget};
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::PtValue;
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::game_state::WaitingFor;
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    #[test]
    fn restore_rebuilds_an_empty_declare_attackers_target_snapshot() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::DeclareAttackers);
        let pyrogoyf = scenario.add_creature(P0, "Pyrogoyf", 2, 3).id();
        let guide_of_souls = scenario.add_creature(P0, "Guide of Souls", 2, 2).id();
        let mut runner = scenario.build();
        runner.state_mut().waiting_for =
            build_declare_attackers_waiting_for(runner.state(), runner.state().active_player);
        let WaitingFor::DeclareAttackers {
            player,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &mut runner.state_mut().waiting_for
        else {
            panic!("scenario must enter DeclareAttackers");
        };
        // A saved owner that disagrees with the active player: the rebuilt
        // prompt names the active player, and the submitter has to follow it.
        *player = P1;
        valid_attack_targets.clear();
        *valid_attack_targets_by_attacker = Some(std::collections::HashMap::from([
            (pyrogoyf, Vec::new()),
            (guide_of_souls, Vec::new()),
        ]));

        let json = serde_json::to_string(runner.state())
            .expect("stale externally exported prompt serializes");
        restore_game_state_inner(&json).expect("external restore succeeds");

        with_state(|state| assert_eq!(state.priority_player, P0))
            .expect("restored state remains available");
        with_state(|state| match &state.waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attack_targets,
                valid_attack_targets_by_attacker: Some(by_attacker),
                ..
            } => {
                assert_eq!(valid_attack_targets, &vec![AttackTarget::Player(P1)]);
                assert_eq!(
                    valid_attack_targets.iter().copied().collect::<HashSet<_>>(),
                    by_attacker.values().flatten().copied().collect(),
                    "aggregate targets remain the union of per-attacker support"
                );
                assert_eq!(
                    by_attacker.get(&pyrogoyf),
                    Some(&vec![AttackTarget::Player(P1)]),
                    "Pyrogoyf regains its engine-authored attack target after restore"
                );
                assert_eq!(
                    by_attacker.get(&guide_of_souls),
                    Some(&vec![AttackTarget::Player(P1)]),
                    "the restored prompt rebuilds every selected attacker's target support"
                );
            }
            waiting_for => panic!("expected DeclareAttackers after restore, got {waiting_for:?}"),
        })
        .expect("restored state remains available");
        with_state_mut(|state| {
            apply(
                state,
                P0,
                GameAction::DeclareAttackers {
                    attacks: vec![
                        (pyrogoyf, AttackTarget::Player(P1)),
                        (guide_of_souls, AttackTarget::Player(P1)),
                    ],
                    bands: vec![],
                },
            )
        })
        .expect("restored state remains available")
        .expect("restored target choices reach the declaration reducer");
        clear_game_state();
    }

    /// CR 805.10b: a WASM save of a reopened declaration reloads with the
    /// displayed reason intact. The restore rebuilds the prompt from the
    /// board, and the builder always parks a fresh `None` — without the
    /// same-declarer carry-over the reloaded prompt would lose the
    /// explanation the team must rebuild around.
    #[test]
    fn reopened_declaration_reload_preserves_its_reason() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::DeclareAttackers);
        scenario.add_creature(P0, "Pyrogoyf", 2, 3);
        let mut runner = scenario.build();
        runner.state_mut().waiting_for =
            build_declare_attackers_waiting_for(runner.state(), runner.state().active_player);
        let WaitingFor::DeclareAttackers {
            player,
            reopened_reason,
            ..
        } = &mut runner.state_mut().waiting_for
        else {
            panic!("scenario must enter DeclareAttackers");
        };
        assert_eq!(*player, P0);
        *reopened_reason =
            Some("Declaration obeys 0 attack requirement(s) but 1 are obtainable".to_string());

        let json =
            serde_json::to_string(runner.state()).expect("a reopened declaration serializes");
        restore_game_state_inner(&json).expect("a reopened save restores");

        with_state(|state| match &state.waiting_for {
            WaitingFor::DeclareAttackers {
                player,
                reopened_reason: Some(reason),
                ..
            } => {
                assert_eq!(*player, P0);
                assert!(
                    reason.contains("attack requirement(s)"),
                    "the reload must preserve the displayed reason, got {reason:?}"
                );
            }
            waiting_for => panic!("the reload must keep the reopened prompt, got {waiting_for:?}"),
        })
        .expect("restored state remains available");
        clear_game_state();
    }

    #[test]
    fn restore_refuses_an_exhausted_journal_before_and_after_the_declaration_rebuild() {
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::DeclareAttackers);
        let attacker = scenario.add_creature(P0, "Pyrogoyf", 2, 3).id();
        let mut runner = scenario.build();
        runner.state_mut().waiting_for =
            build_declare_attackers_waiting_for(runner.state(), runner.state().active_player);
        let WaitingFor::DeclareAttackers {
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } = &mut runner.state_mut().waiting_for
        else {
            panic!("scenario must enter DeclareAttackers");
        };
        valid_attack_targets.clear();
        *valid_attack_targets_by_attacker =
            Some(std::collections::HashMap::from([(attacker, Vec::new())]));
        let save = serde_json::to_value(runner.state())
            .expect("stale externally exported prompt serializes");

        let save_at = |next_command: u64| {
            let mut save = save.clone();
            let slot = save
                .get_mut("resolved_rules_journal")
                .and_then(|journal| journal.get_mut("next_command_ordinal"))
                .expect("the save carries its journal");
            *slot = serde_json::json!(next_command);
            save.to_string()
        };

        // Reach guard: at the last admitted ordinal the engine restore accepts this
        // save and writes nothing, so only the check after the rebuild can refuse it.
        let last_admitted = u64::MAX - engine::types::resolved_commands::RESTORE_ORDINAL_RESERVE;
        let admitted = prepare_restored_game_state(&save_at(last_admitted))
            .expect("the engine restore prepares the save")
            .state
            .finalize_after_rehydration(|state| {
                rehydrate_restored_state_from_card_db(state)?;
                state.rehydrate_rng();
                Ok(())
            })
            .expect("the engine restore admits the save");
        assert_eq!(
            admitted.resolved_rules_journal.next_command_ordinal().0,
            last_admitted
        );

        for next_command in [u64::MAX, last_admitted] {
            clear_game_state();
            let error = restore_game_state_inner(&save_at(next_command))
                .expect_err("an exhausted journal is refused");
            assert!(
                error.contains("resolved-rules journal is exhausted"),
                "{next_command}: {error}"
            );
        }
        clear_game_state();
    }

    #[test]
    fn restore_rebuilds_an_empty_declare_blockers_target_snapshot() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::DeclareAttackers);
        let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
        let blocker = scenario.add_creature(P1, "Blocker", 2, 2).id();
        let mut runner = scenario.build();
        runner.state_mut().waiting_for =
            build_declare_attackers_waiting_for(runner.state(), runner.state().active_player);
        runner
            .act(GameAction::DeclareAttackers {
                attacks: vec![(attacker, AttackTarget::Player(P1))],
                bands: vec![],
            })
            .expect("attacker enters combat before the blocker prompt");
        runner.pass_both_players();
        let WaitingFor::DeclareBlockers {
            valid_blocker_ids,
            valid_block_targets,
            ..
        } = &mut runner.state_mut().waiting_for
        else {
            panic!("combat must enter DeclareBlockers");
        };
        valid_blocker_ids.clear();
        valid_block_targets.clear();

        let json = serde_json::to_string(runner.state())
            .expect("stale externally exported blocker prompt serializes");
        restore_game_state(&json).expect("external restore succeeds");

        with_state(|state| match &state.waiting_for {
            WaitingFor::DeclareBlockers {
                valid_blocker_ids,
                valid_block_targets,
                ..
            } => {
                assert_eq!(valid_blocker_ids, &vec![blocker]);
                assert_eq!(valid_block_targets.get(&blocker), Some(&vec![attacker]));
            }
            waiting_for => panic!("expected DeclareBlockers after restore, got {waiting_for:?}"),
        })
        .expect("restored state remains available");
        with_state_mut(|state| {
            apply(
                state,
                P1,
                GameAction::DeclareBlockers {
                    assignments: vec![(blocker, attacker)],
                },
            )
        })
        .expect("restored state remains available")
        .expect("restored blocker choices reach the declaration reducer");
        clear_game_state();
    }

    #[test]
    fn restore_rebuilds_blocker_offer_after_layers_settle() {
        clear_game_state();
        set_multiplayer_mode(false);

        const HIGH_GROUND: &str =
            "Each creature you control can block an additional creature each combat.";
        const JUMP: &str = "Target creature gains flying until end of turn.";
        let high_ground = CardFace {
            name: "High Ground".into(),
            mana_cost: ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::White],
            },
            card_type: CardType {
                core_types: vec![CoreType::Enchantment],
                ..Default::default()
            },
            oracle_text: Some(HIGH_GROUND.into()),
            static_abilities: parse_oracle_text(
                HIGH_GROUND,
                "High Ground",
                &[],
                &["Enchantment".into()],
                &[],
            )
            .statics,
            scryfall_oracle_id: Some("b59053d5-b5f2-44aa-a29c-7f3908d86577".into()),
            ..Default::default()
        };
        let bears = CardFace {
            name: "Grizzly Bears".into(),
            mana_cost: ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            },
            card_type: CardType {
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".into()],
                ..Default::default()
            },
            power: Some(PtValue::Fixed(2)),
            toughness: Some(PtValue::Fixed(2)),
            oracle_text: Some(String::new()),
            scryfall_oracle_id: Some("14c8f55d-d177-4c25-a931-ebeb9e6062a0".into()),
            ..Default::default()
        };
        let db = CardDatabase::from_json_str(
            &serde_json::json!({ "high ground": high_ground, "grizzly bears": bears }).to_string(),
        )
        .expect("printed battlefield faces deserialize");

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let [first_ground, second_ground, flyer] = std::array::from_fn(|_| {
            scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db)
        });
        let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, &db);
        scenario.add_real_card(P1, "High Ground", Zone::Battlefield, &db);
        let jump = scenario
            .add_spell_to_hand_from_oracle(P0, "Jump", true, JUMP)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            })
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
        );
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(db)));

        let mut runner = scenario.build();
        let _ = runner.cast(jump).target_object(flyer).resolve();
        runner.advance_to_combat();
        runner
            .act(GameAction::DeclareAttackers {
                attacks: [first_ground, second_ground, flyer]
                    .into_iter()
                    .map(|attacker| (attacker, AttackTarget::Player(P1)))
                    .collect(),
                bands: vec![],
            })
            .expect("all three creatures enter combat");
        runner.pass_both_players();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ));
        assert!(runner.state().objects[&flyer].has_keyword(&Keyword::Flying));

        let json = serde_json::to_string(runner.state()).expect("blocker prompt serializes");
        restore_game_state_inner(&json).expect("external restore succeeds");

        with_state(|state| match &state.waiting_for {
            WaitingFor::DeclareBlockers {
                valid_block_targets,
                block_capacities,
                block_draft_rooms,
                ..
            } => {
                assert_eq!(block_capacities[&blocker], Some(2));
                let targets = &valid_block_targets[&blocker];
                assert_eq!(targets.len(), 2, "Jump's target cannot be blocked");
                assert!(targets.contains(&first_ground) && targets.contains(&second_ground));
                assert_eq!(block_draft_rooms[&blocker].as_slice(), &[2, 1]);
            }
            waiting_for => panic!("expected DeclareBlockers after restore, got {waiting_for:?}"),
        })
        .expect("restored state remains available");
        clear_game_state();
    }
}

/// CR 400.7 + CR 603.7c: released v0.128.0 saves whose triggered ability names its damage
/// recipient by event context, saved before event-referent identity pins existed.
#[cfg(test)]
mod legacy_event_referent_restore_tests {
    use std::io::Read;

    use super::*;
    use engine::types::actions::GameAction;
    use engine::types::zones::Zone;

    /// A save written by the released v0.128.0 engine; see `v0_128_0.provenance`.
    macro_rules! v128 {
        ($name:literal) => {{
            let mut json = String::new();
            flate2::read::GzDecoder::new(
                &include_bytes!(concat!(
                    "../../engine/tests/fixtures/legacy_saves/v0_128_0/",
                    $name,
                    ".json.gz"
                ))[..],
            )
            .read_to_string(&mut json)
            .expect("the fixture inflates");
            json
        }};
    }

    /// Restores through the production decoder and resolves the pending Hunter trigger.
    fn resolve_saved_trigger(json: &str) -> Zone {
        assert!(
            !json.contains("target_incarnations"),
            "reach: the released save carries no event-referent pin"
        );
        load_minimal_test_card_database();
        let mut state = decode_and_rehydrate_restored_game_state(json, |_| Ok(()))
            .expect("the released save restores")
            .state;
        let dino = state
            .objects
            .iter()
            .find(|(_, o)| o.name == "Colossal Dreadmaw")
            .map(|(id, _)| *id)
            .expect("the Dreadmaw is in the save");
        assert_eq!(state.stack.len(), 1, "reach: Hunter's trigger is pending");
        while !state.stack.is_empty() {
            let actor = state
                .waiting_for
                .acting_player()
                .expect("a player holds priority");
            engine::game::engine::apply(&mut state, actor, GameAction::PassPriority)
                .expect("pass priority");
        }
        state.objects[&dino].zone
    }

    #[test]
    fn released_save_hunter_trigger_still_destroys() {
        assert_eq!(
            resolve_saved_trigger(&v128!("hunter_trigger_pending")),
            Zone::Graveyard
        );
    }

    /// CR 400.7: the blinked Dreadmaw is a new object; the saved trigger can't find it.
    #[test]
    fn released_save_hunter_trigger_spares_blinked_dreadmaw() {
        assert_eq!(
            resolve_saved_trigger(&v128!("hunter_trigger_pending_after_blink")),
            Zone::Battlefield
        );
    }

    const RECTOR: &str = "When this creature dies, you may exile it. If you do, search your library for an enchantment card, put that card onto the battlefield, then shuffle.";

    /// CR 603.10a + CR 608.2c: Academy Rector's trigger parks at "you may exile it"; the save
    /// taken there restores through the decoder with the dead Rector's event pin, and accepting
    /// exiles that Rector and fetches the enchantment.
    #[test]
    fn parked_optional_rector_survives_save_and_resume() {
        use engine::game::scenario::{GameRunner, GameScenario, P0};
        use engine::types::card_type::CoreType;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let rector = scenario
            .add_creature_from_oracle(P0, "Academy Rector", 1, 2, RECTOR)
            .id();
        let shock = scenario
            .add_spell_to_hand_from_oracle(P0, "Shock", true, "Shock deals 2 damage to any target.")
            .id();
        let anthem = scenario.add_card_to_library_top(P0, "Glorious Anthem");
        let mut runner = scenario.build();
        let card = runner.state_mut().objects.get_mut(&anthem).unwrap();
        card.card_types.core_types.push(CoreType::Enchantment);
        card.base_card_types = card.card_types.clone();
        runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
        runner.cast(shock).target_objects(&[rector]).commit();
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "reach: the Rector prompt is parked: {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&rector].zone, Zone::Graveyard);
        let pin = engine::types::identifiers::ObjectIncarnationRef::of(
            rector,
            runner.state().objects[&rector].incarnation,
        );

        let mut state = runner.state().clone();
        state.capture_rng_word_pos();
        let json = serde_json::to_string(&TrustedGameStateEnvelope::capture(state))
            .expect("the host exports its state");
        load_minimal_test_card_database();
        let restored = decode_and_rehydrate_restored_game_state(&json, |_| Ok(()))
            .expect("the save restores")
            .state;
        assert!(
            restored
                .active_optional_effect_frame()
                .expect("the parked optional frame restores")
                .ability
                .target_incarnations
                .contains(&pin),
            "the parked ability keeps the Rector's event pin after reload"
        );
        assert!(matches!(
            restored.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));

        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("P0 accepts");
        for _ in 0..8 {
            if let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for {
                assert_eq!(cards, &vec![anthem], "reach: the enchantment is offered");
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![anthem],
                    })
                    .expect("P0 fetches the enchantment");
                continue;
            }
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                || runner.state().stack.is_empty()
            {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert_eq!(runner.state().objects[&rector].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&anthem].zone, Zone::Battlefield);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
    }
}

#[cfg(test)]
mod legacy_pending_shortcut_take_restore_tests {
    use std::io::Read;

    use super::*;
    use engine::types::game_state::LEGACY_PENDING_SHORTCUT_TAKE_RESTORE_ERROR;

    /// A save written by the released v0.143.0 engine; see `v0_143_0.provenance`.
    macro_rules! v143 {
        ($name:literal) => {{
            let mut json = String::new();
            flate2::read::GzDecoder::new(
                &include_bytes!(concat!(
                    "../../engine/tests/fixtures/legacy_saves/v0_143_0/",
                    $name,
                    ".json.gz"
                ))[..],
            )
            .read_to_string(&mut json)
            .expect("the fixture inflates");
            json
        }};
    }

    /// CR 733.2c: the IndexedDB restore refuses a save that still owes an accepted shortcut's
    /// repetitions and restores the same game saved after they were performed.
    #[test]
    fn released_save_owing_an_accepted_take_is_refused_by_the_wasm_restore() {
        load_minimal_test_card_database();
        let error =
            decode_and_rehydrate_restored_game_state(&v143!("sprout_swarm_take_pending"), |_| {
                Ok(())
            })
            .expect_err("the save owing the take is refused");
        assert!(
            error.contains(LEGACY_PENDING_SHORTCUT_TAKE_RESTORE_ERROR),
            "{error}"
        );

        let restored =
            decode_and_rehydrate_restored_game_state(&v143!("sprout_swarm_after_collapse"), |_| {
                Ok(())
            })
            .expect("the save after the collapse restores");
        assert!(matches!(
            restored.state.waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// `QuantityRef::SinglePlayerCounter` reads in an imported save: an unsupported
/// player scope is refused, and legacy and current reads resolve.
#[cfg(test)]
mod single_player_counter_restore_tests {
    use super::*;
    use engine::game::object_reads::Reader;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::types::ability::{AggregateFunction, PlayerScope};
    use engine::types::game_state::CastPaymentMode;
    use engine::types::mana::{ManaColor, ManaCostShard};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;
    use serde_json::{json, Value};

    const CORRUPTED_RESOLVE: &str = "Counter target spell if its controller is poisoned.";
    const PHYRESIS_OUTBREAK: &str = "Each opponent gets a poison counter. Then each creature your opponents control gets -1/-1 until end of turn for each poison counter its controller has.";

    /// More priority passes than any stack in these tests needs.
    const MAX_PASSES: usize = 8;

    fn reset_engine() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
    }

    /// The native body of `import_game_state`.
    fn import(save: &str) -> Result<(), String> {
        restore_local_game_state(save, validate_saved_state_finish_bounds)
    }

    fn imported_game(save: &str) -> GameRunner {
        import(save).expect("the save imports");
        GameRunner::from_state(with_installed_state(Clone::clone).expect("a game is installed"))
    }

    fn save_game(runner: &mut GameRunner) -> String {
        serialize_trusted_game_state(runner.state_mut()).expect("the game saves")
    }

    fn set_poison(runner: &mut GameRunner, player: PlayerId, count: u32) {
        runner.state_mut().players[player.0 as usize].poison_counters = count;
    }

    fn poison(runner: &GameRunner, player: PlayerId) -> u32 {
        runner.state().players[player.0 as usize].poison_counters
    }

    fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
        let object = &runner.state().objects[&id];
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside),
        )
    }

    /// Casts `spell` and leaves it on the stack.
    fn cast(runner: &mut GameRunner, spell: ObjectId) {
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the spell is cast");
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the cast is complete, got {:?}",
            runner.state().waiting_for
        );
    }

    /// Passes priority until the stack is empty.
    fn resolve_stack(runner: &mut GameRunner) {
        for _ in 0..MAX_PASSES {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt {:?}",
                runner.state().waiting_for
            );
            if runner.state().stack.is_empty() {
                return;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        panic!("the stack did not empty: {:?}", runner.state().stack);
    }

    /// JSON pointers to every single-player counter read below `value`.
    fn counter_read_paths(value: &Value, path: &str) -> Vec<String> {
        match value {
            Value::Object(fields) => {
                let is_read =
                    fields.get("type").and_then(Value::as_str) == Some("SinglePlayerCounter");
                let own = is_read.then(|| path.to_string());
                own.into_iter()
                    .chain(fields.iter().flat_map(|(key, child)| {
                        let key = key.replace('~', "~0").replace('/', "~1");
                        counter_read_paths(child, &format!("{path}/{key}"))
                    }))
                    .collect()
            }
            Value::Array(items) => items
                .iter()
                .enumerate()
                .flat_map(|(index, child)| counter_read_paths(child, &format!("{path}/{index}")))
                .collect(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
        }
    }

    /// Applies `rewrite` to every single-player counter read in `save`, at
    /// least one of which belongs to an object on the stack.
    fn rewrite_counter_reads(save: &str, rewrite: impl Fn(&mut Value)) -> String {
        let mut saved: Value = serde_json::from_str(save).expect("the save is JSON");
        let paths = counter_read_paths(&saved, "");
        assert!(
            paths.iter().any(|path| path.starts_with("/state/stack/")),
            "no counter read on the saved stack: {paths:?}"
        );
        for path in &paths {
            rewrite(saved.pointer_mut(path).expect("the read is in the save"));
        }
        saved.to_string()
    }

    /// P0's Grizzly Bears on the stack with P1's Corrupted Resolve targeting it.
    /// Returns the save and the Bears.
    fn corrupted_resolve_save(p0_poison: u32) -> (String, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario
            .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        let resolve = scenario
            .add_spell_to_hand_from_oracle(P1, "Corrupted Resolve", true, CORRUPTED_RESOLVE)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            })
            .id();
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Green);
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let mut runner = scenario.build();
        set_poison(&mut runner, P0, p0_poison);

        cast(&mut runner, bears);
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        cast(&mut runner, resolve);
        assert_eq!(runner.state().stack.len(), 2);
        (save_game(&mut runner), bears)
    }

    #[test]
    fn import_refuses_a_counter_read_with_an_unsupported_player_scope() {
        reset_engine();
        let (save, _) = corrupted_resolve_save(1);
        install_game_state(Some(GameState::new_two_player(17)));
        let before = export_game_state_json().unwrap();

        for player in [
            PlayerScope::Target,
            PlayerScope::Controller,
            PlayerScope::ScopedPlayer,
            PlayerScope::SourceChosenPlayer,
            PlayerScope::Opponent {
                aggregate: AggregateFunction::Max,
            },
            PlayerScope::AllPlayers {
                aggregate: AggregateFunction::Sum,
                exclude: None,
            },
            PlayerScope::AnyTurn,
            PlayerScope::SpecificPlayer { id: P1 },
        ] {
            let scope = serde_json::to_value(&player).unwrap();
            let edited = rewrite_counter_reads(&save, |read| read["player"] = scope.clone());
            let error = import(&edited).expect_err("an unsupported scope is refused");
            assert!(
                error.contains(&format!(
                    "SinglePlayerCounter does not support the player scope {player:?}"
                )),
                "{error}"
            );
            assert_eq!(
                export_game_state_json().unwrap(),
                before,
                "the installed game is unchanged"
            );
        }

        import(&save).expect("the save imports without the edit");
        clear_game_state();
    }

    /// CR 122.1f + CR 109.4: Corrupted Resolve counters the Bears only if their
    /// controller, P0, has a poison counter. The legacy tag reads the same player.
    #[test]
    fn import_restores_legacy_and_current_target_controller_counter_reads() {
        reset_engine();
        for (p0_poison, expected) in [(1, Zone::Graveyard), (0, Zone::Battlefield)] {
            let (current, bears) = corrupted_resolve_save(p0_poison);
            let legacy = rewrite_counter_reads(&current, |read| {
                assert_eq!(read["kind"], "Poison");
                *read = json!({"type": "TargetControllerCounter", "kind": "Poison"});
            });
            for (form, save) in [("current", &current), ("legacy", &legacy)] {
                let mut runner = imported_game(save);
                assert_eq!(runner.state().stack.len(), 2);
                assert_eq!(poison(&runner, P0), p0_poison);
                resolve_stack(&mut runner);
                assert_eq!(
                    runner.state().objects[&bears].zone,
                    expected,
                    "{form} read, P0 has {p0_poison} poison"
                );
            }
        }
        clear_game_state();
    }

    /// CR 608.2c + CR 109.4: P1 gets a third poison counter, then P1's creature
    /// gets -1/-1 for each of them. P0's creature is not affected.
    #[test]
    fn import_restores_a_recipient_controller_counter_read() {
        reset_engine();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let outbreak = scenario
            .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Black],
            })
            .id();
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let p0_bronto = scenario.add_creature(P0, "Ancient Brontodon", 9, 9).id();
        let p1_bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
        let mut runner = scenario.build();
        set_poison(&mut runner, P0, 1);
        set_poison(&mut runner, P1, 2);
        cast(&mut runner, outbreak);
        let save = save_game(&mut runner);

        let mut runner = imported_game(&save);
        assert_eq!(runner.state().objects[&outbreak].zone, Zone::Stack);
        assert_eq!(pt(&runner, p1_bronto), (Some(9), Some(9)));
        resolve_stack(&mut runner);

        assert_eq!(poison(&runner, P1), 3);
        assert_eq!(poison(&runner, P0), 1);
        assert_eq!(pt(&runner, p1_bronto), (Some(6), Some(6)));
        assert_eq!(
            pt(&runner, p0_bronto),
            (Some(9), Some(9)),
            "a leak would read P0's 1 poison and give 8/8"
        );
        clear_game_state();
    }
}

#[cfg(test)]
mod legacy_pending_cast_timing_restore_tests {
    use engine::game::object_reads::Reader;
    use std::io::Read;

    use super::*;
    use engine::game::scenario::{GameRunner, P0, P1};
    use engine::types::ability::{AbilityCost, AdditionalCost};
    use engine::types::actions::GameAction;
    use engine::types::counter::CounterType;
    use engine::types::game_state::{
        CastPaymentMode, CastTimingRoute, SpellAlternativeCostElection,
    };
    use engine::types::mana::ManaCostShard;
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    /// A save written by the released v0.124.0 engine; see `v0_124_0.provenance`.
    macro_rules! v124 {
        ($name:literal) => {
            inflate(include_bytes!(concat!(
                "../../engine/tests/fixtures/legacy_saves/v0_124_0/",
                $name,
                ".json.gz"
            )))
        };
    }

    fn inflate(bytes: &[u8]) -> String {
        let mut json = String::new();
        flate2::read::GzDecoder::new(bytes)
            .read_to_string(&mut json)
            .expect("the fixture inflates");
        json
    }

    fn raw(json: &str) -> serde_json::Value {
        serde_json::from_str(json).expect("the fixture is JSON")
    }

    const LEGACY_ROUTE: &str = "\"cast_timing_permission\":\"AsThoughHadFlash\"";
    const LEGACY_GRANT: &str = "{\"CastWithKeyword\":{\"keyword\":\"Flash\"}}";

    fn restore(json: &str) -> GameState {
        load_minimal_test_card_database();
        decode_and_rehydrate_restored_game_state(json, |_| Ok(()))
            .expect("the legacy save restores")
            .state
    }

    /// Restores a save whose pending cast carries only the legacy timing value.
    fn restore_legacy_cast(json: &str) -> GameState {
        assert!(json.contains(LEGACY_ROUTE));
        restore(json)
    }

    fn object_named(state: &GameState, name: &str) -> ObjectId {
        let mut ids = state
            .objects
            .iter()
            .filter(|(_, object)| object.name == name)
            .map(|(id, _)| *id);
        let id = ids.next().expect("the object is in the save");
        assert!(ids.next().is_none(), "one {name}");
        id
    }

    fn pending(state: &GameState) -> &engine::types::game_state::PendingCast {
        state
            .waiting_for
            .pending_cast_ref()
            .or(state.pending_cast.as_deref())
            .expect("a cast is pending")
    }

    fn pending_route(state: &GameState) -> Option<CastTimingRoute> {
        pending(state).cast_timing_permission
    }

    fn energy(state: &GameState) -> u32 {
        state.players[P0.0 as usize].energy
    }

    fn pool(state: &GameState) -> usize {
        state.players[P0.0 as usize].mana_pool.total()
    }

    fn hand(state: &GameState) -> usize {
        state.players[P0.0 as usize].hand.len()
    }

    fn assert_restored_at_target_selection(state: &GameState, route: CastTimingRoute) {
        assert!(
            matches!(state.waiting_for, WaitingFor::TargetSelection { .. }),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(pending_route(state), Some(route));
    }

    fn assert_kept_paying(restored: &GameState, spell: ObjectId) {
        assert!(
            matches!(restored.waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            restored.waiting_for
        );
        let pending = restored.pending_cast.as_deref().expect("the cast is kept");
        assert_eq!(pending.object_id, spell);
        assert_eq!(
            pending.cast_timing_permission,
            Some(CastTimingRoute::Permission)
        );
    }

    fn assert_reversed(restored: &GameState, spell: ObjectId, pool_after: usize) {
        assert!(
            matches!(restored.waiting_for, WaitingFor::Priority { player } if player == P0),
            "{:?}",
            restored.waiting_for
        );
        assert_eq!(restored.objects[&spell].zone, Zone::Hand);
        assert!(restored.stack.is_empty());
        assert!(restored.pending_cast.is_none());
        assert_eq!(pool(restored), pool_after);
    }

    // CR 601.3d: only Timely Ward's own option is open, so that route is recovered.
    #[test]
    fn legacy_pending_cast_recovers_the_spells_own_flash_option() {
        let restored = restore_legacy_cast(&v124!("ward_spell_option"));
        assert_restored_at_target_selection(&restored, CastTimingRoute::SpellOption);
    }

    // CR 601.3: with Leyline's permission and the spell's own option both open, the permission a
    // cast proposal records first is recovered.
    #[test]
    fn legacy_pending_cast_recovers_the_first_open_route() {
        let restored = restore_legacy_cast(&v124!("ward_leyline"));
        assert_restored_at_target_selection(&restored, CastTimingRoute::Permission);
    }

    // CR 601.2a: Azula's permission belongs to its caster, not to the exiled card's controller.
    #[test]
    fn legacy_pending_cast_recovers_the_casters_route() {
        let restored = restore_legacy_cast(&v124!("azula_ward"));
        assert_restored_at_target_selection(&restored, CastTimingRoute::Permission);
        let ward = object_named(&restored, "Timely Ward");
        assert_eq!(restored.objects[&ward].controller, P1);
        assert_eq!(pending(&restored).ability.controller, P0);
    }

    // CR 601.3 + CR 734.1: with Leyline gone, nothing lets a bestowed Nimbus Naiad begin in the
    // upkeep, so its open proposal is reversed.
    #[test]
    fn legacy_proposal_without_an_open_route_is_reversed() {
        let restored = restore_legacy_cast(&v124!("naiad_bestow_without_leyline"));
        assert_reversed(&restored, object_named(&restored, "Nimbus Naiad"), 5);
    }

    // CR 601.6: Wispmare's evoke cost is already being paid, so losing Leyline does not make the
    // cast illegal.
    #[test]
    fn legacy_cast_paying_its_costs_keeps_going_without_an_open_route() {
        let restored = restore_legacy_cast(&v124!("wispmare_evoke_without_leyline"));
        assert_kept_paying(&restored, object_named(&restored, "Wispmare"));
        assert_eq!(pool(&restored), 1);
        assert_eq!(energy(&restored), 2);
    }

    // CR 304.1 + CR 601.6: Opt is an instant, so its cast never depended on Leyline.
    #[test]
    fn legacy_instant_paying_its_costs_keeps_going() {
        let restored = restore_legacy_cast(&v124!("opt_paying_without_leyline"));
        assert_kept_paying(&restored, object_named(&restored, "Opt"));
        assert_eq!(pool(&restored), 1);
    }

    // CR 304.1: Shock's proposal stays open after Leyline leaves, because an instant may begin in
    // the upkeep anyway.
    #[test]
    fn legacy_instant_proposal_keeps_going() {
        let restored = restore_legacy_cast(&v124!("shock_targeting_without_leyline"));
        assert_restored_at_target_selection(&restored, CastTimingRoute::Permission);
    }

    // CR 601.2d + CR 734.1: dividing Arc Lightning's damage is still part of its proposal, so
    // with Leyline gone the sorcery's cast is reversed.
    #[test]
    fn legacy_proposal_at_its_division_is_reversed() {
        let restored = restore_legacy_cast(&v124!("arc_lightning_division_without_leyline"));
        assert_reversed(&restored, object_named(&restored, "Arc Lightning"), 3);
    }

    // CR 601.2b + CR 734.1: announcing Blaze's X is part of its proposal, so with Leyline gone the
    // sorcery's cast is reversed.
    #[test]
    fn legacy_proposal_at_its_x_announcement_is_reversed() {
        let restored = restore_legacy_cast(&v124!("blaze_x_without_leyline"));
        assert_reversed(&restored, object_named(&restored, "Blaze"), 3);
    }

    // CR 601.2b + CR 734.1: Defiler of Vigor's optional life payment is announced in the
    // proposal, so with Leyline gone the creature spell's cast is reversed.
    #[test]
    fn legacy_proposal_at_its_defiler_payment_is_reversed() {
        let restored = restore_legacy_cast(&v124!("defiler_payment_without_leyline"));
        assert_reversed(&restored, object_named(&restored, "Grizzly Bears"), 4);
        assert_eq!(restored.players[P0.0 as usize].life, 20);
    }

    fn assert_at_kicker(state: &GameState) {
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OptionalCostChoice {
                    cost: AdditionalCost::Kicker { .. },
                    ..
                }
            ),
            "{:?}",
            state.waiting_for
        );
    }

    /// Kicks the restored Gnarlid Colony and finishes paying only the kicker's {2}{G}, asserting
    /// no further cost prompt.
    fn kick_and_finish(restored: GameState) -> GameState {
        let gnarlid = object_named(&restored, "Gnarlid Colony");
        let before = pool(&restored);
        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("P0 kicks Gnarlid Colony");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("P0 finishes paying");
        let state = runner.state().clone();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(state.objects[&gnarlid].zone, Zone::Stack);
        assert_eq!(pool(&state), before - 3);
        state
    }

    /// Resolves the kicked Gnarlid Colony and asserts it entered with two +1/+1 counters.
    fn assert_resolves_kicked(finished: GameState, gnarlid: ObjectId) {
        let mut runner = GameRunner::from_state(finished);
        runner.resolve_top();
        let gnarlid = &runner.state().objects[&gnarlid];
        assert_eq!(gnarlid.zone, Zone::Battlefield);
        assert_eq!(
            gnarlid
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&2)
        );
    }

    /// The release spent Primal Prayers' {E} at announcement, then offered it again.
    fn assert_released_second_offer(json: &str) {
        assert!(json.contains("\"alternative_cost_election\":\"Offered\""));
        assert!(
            json.contains(
                "[{\"amount\":{\"type\":\"Fixed\",\"value\":1},\"type\":\"PayEnergy\"},\
                 {\"cost\":{\"type\":\"NoCost\"},\"type\":\"Mana\"}],\"type\":\"Choice\""
            ),
            "the {{E}} is offered"
        );
        assert_eq!(raw(json)["state"]["players"][0]["energy"], 1);
    }

    fn assert_elected(state: &GameState, route: CastTimingRoute) {
        assert_eq!(pending_route(state), Some(route));
        assert_eq!(
            pending(state).alternative_cost_election,
            SpellAlternativeCostElection::Accepted
        );
    }

    // CR 601.2b + CR 601.3c: the paid {E} spent P0's last energy, so it alone shows Primal
    // Prayers' alternative cost was elected.
    #[test]
    fn legacy_cast_that_spent_its_last_energy_keeps_its_alternative_cost() {
        let restored = restore_legacy_cast(&v124!("prayers_gnarlid_energy1"));
        assert_at_kicker(&restored);
        assert_elected(&restored, CastTimingRoute::AlternativeCost);
        let gnarlid = object_named(&restored, "Gnarlid Colony");
        let finished = kick_and_finish(restored);
        assert_eq!(energy(&finished), 0);
        assert!(matches!(
            finished.objects[&gnarlid].cast_timing_permission,
            Some((
                engine::types::ability::CastTimingPermission::AsThoughHadFlash,
                _
            ))
        ));
        assert_resolves_kicked(finished, gnarlid);
    }

    // CR 118.9a + CR 601.2b: the release's second offer of Primal Prayers' paid {E} is retired, so
    // Gnarlid Colony is kicked without a second {E}.
    #[test]
    fn legacy_cast_with_paid_alternative_cost_keeps_its_election() {
        let json = v124!("prayers_gnarlid_energy2");
        assert_released_second_offer(&json);
        let restored = restore_legacy_cast(&json);
        assert_at_kicker(&restored);
        assert_elected(&restored, CastTimingRoute::AlternativeCost);
        assert_eq!(energy(&restored), 1);
        let gnarlid = object_named(&restored, "Gnarlid Colony");

        let finished = kick_and_finish(restored);
        assert_eq!(energy(&finished), 1);
        assert_resolves_kicked(finished, gnarlid);
    }

    // CR 118.9d + CR 702.33a: the restored cast still owes only the kicker's {2}{G}, so exactly
    // that much mana kicks it.
    #[test]
    fn legacy_cast_with_paid_alternative_cost_is_kicked_with_only_the_kicker_mana() {
        let mut save = raw(&v124!("prayers_gnarlid_energy2"));
        save["state"]["players"][0]["mana_pool"]["mana"]
            .as_array_mut()
            .expect("the save floats mana")
            .truncate(3);
        let restored = restore_legacy_cast(&save.to_string());
        assert_eq!(pool(&restored), 3);
        assert_at_kicker(&restored);
        let gnarlid = object_named(&restored, "Gnarlid Colony");
        let finished = kick_and_finish(restored);
        assert_eq!(pool(&finished), 0);
        assert_eq!(energy(&finished), 1);
        assert_resolves_kicked(finished, gnarlid);
    }

    // CR 601.2b + CR 601.3: with Leyline's permission also open, the paid {E} is still Primal
    // Prayers' election.
    #[test]
    fn legacy_permission_cast_with_paid_alternative_cost_keeps_its_election() {
        let json = v124!("leyline_prayers_gnarlid_energy2");
        assert_released_second_offer(&json);
        let restored = restore_legacy_cast(&json);
        assert_at_kicker(&restored);
        assert_elected(&restored, CastTimingRoute::Permission);
        assert_eq!(energy(&restored), 1);
        assert_eq!(energy(&kick_and_finish(restored)), 1);
    }

    // CR 601.2g: nothing is left to decide after Primal Prayers' {E}, so the Grizzly Bears cast
    // waits at its mana-payment window and Beast Whisperer sees it cast there.
    #[test]
    fn legacy_cast_with_nothing_left_to_decide_finishes_in_the_pipeline() {
        let json = v124!("prayers_bears_whisperer_energy2");
        assert_released_second_offer(&json);
        let restored = restore_legacy_cast(&json);
        assert!(
            matches!(restored.waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            restored.waiting_for
        );
        assert_elected(&restored, CastTimingRoute::AlternativeCost);
        assert_eq!(energy(&restored), 1);
        let bears = object_named(&restored, "Grizzly Bears");
        let whisperer = object_named(&restored, "Beast Whisperer");

        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::PassPriority)
            .expect("P0 finishes the cast");
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(state.objects[&bears].zone, Zone::Stack);
        assert_eq!(state.stack.len(), 2);
        assert_eq!(
            state.stack.last().map(|entry| entry.source_id),
            Some(whisperer)
        );
        assert_eq!(energy(state), 1);
        let before = hand(state);
        runner.resolve_top();
        assert_eq!(hand(runner.state()), before + 1);
    }

    // CR 118.9a + CR 601.2b: Fist of Suns' offer was never paid, so it stays to be answered.
    #[test]
    fn legacy_unpaid_alternative_cost_offer_stays_answerable() {
        let json = v124!("leyline_fist_of_suns_offered");
        let restored = restore_legacy_cast(&json);
        let wubrg = ManaCost::Cost {
            shards: vec![
                ManaCostShard::White,
                ManaCostShard::Blue,
                ManaCostShard::Black,
                ManaCostShard::Red,
                ManaCostShard::Green,
            ],
            generic: 0,
        };
        let printed = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        };
        match &restored.waiting_for {
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Choice(costs),
                ..
            } => {
                let (alt, cost) = match costs.as_slice() {
                    [AbilityCost::Mana { cost: alt }, AbilityCost::Mana { cost }] => (alt, cost),
                    other => panic!("expected Fist of Suns' mana alternatives, got {other:?}"),
                };
                assert_eq!((alt, cost), (&wubrg, &printed))
            }
            other => panic!("expected Fist of Suns' offer, got {other:?}"),
        }
        assert_eq!(pending_route(&restored), Some(CastTimingRoute::Permission));
        assert_eq!(
            pending(&restored).alternative_cost_election,
            SpellAlternativeCostElection::Offered
        );

        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("P0 accepts Fist of Suns' cost");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(pending(runner.state()).cost, wubrg);
    }

    // CR 601.2b: Primal Prayers is unpayable without energy, so nothing elected it.
    #[test]
    fn legacy_cast_without_an_energy_payment_leaves_the_alternative_undecided() {
        let restored = restore_legacy_cast(&v124!("leyline_prayers_gnarlid_energy0"));
        assert_at_kicker(&restored);
        assert_eq!(pending_route(&restored), Some(CastTimingRoute::Permission));
        assert_eq!(
            pending(&restored).alternative_cost_election,
            SpellAlternativeCostElection::Undecided
        );
    }

    // CR 601.2b: Defiler of Vigor's paid life is not Primal Prayers' {E}.
    #[test]
    fn legacy_cast_with_another_paid_cost_leaves_the_alternative_undecided() {
        let restored = restore_legacy_cast(&v124!("leyline_prayers_defiler_life_paid"));
        assert!(
            matches!(restored.waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            restored.waiting_for
        );
        assert_eq!(pending_route(&restored), Some(CastTimingRoute::Permission));
        assert_eq!(restored.players[P0.0 as usize].life, 18);
        let pending = pending(&restored);
        assert_eq!(
            pending.alternative_cost_election,
            SpellAlternativeCostElection::Undecided
        );
        assert!(!pending.ability.context.alternative_mana_cost_paid);
    }

    // CR 601.3 + CR 734.1: no cost has been paid at Gnarlid Colony's kicker choice, so with
    // Leyline gone its proposal is reversed.
    #[test]
    fn legacy_proposal_at_its_kicker_choice_is_reversed() {
        let restored = restore_legacy_cast(&v124!("gnarlid_kicker_without_leyline"));
        assert_reversed(&restored, object_named(&restored, "Gnarlid Colony"), 6);
    }

    /// Casts `spell` from the restored `state` and returns the state once it is on the stack.
    fn cast_after_restore(state: GameState, spell: ObjectId) -> GameState {
        let mut runner = GameRunner::from_state(state);
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Manual,
            })
            .expect("the cast is announced");
        runner
            .act(GameAction::PassPriority)
            .expect("P0 finishes paying");
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
        runner.state().clone()
    }

    fn cast_with_flash(state: &GameState, spell: ObjectId) -> bool {
        state.objects[&spell]
            .cast_spell_keywords
            .contains(&engine::types::keywords::Keyword::Flash)
    }

    /// Resolves the restored save's Borne Upon a Wind, asserting it asks nothing and draws a card.
    fn resolve_borne_on_the_stack() -> GameState {
        let json = v124!("borne_on_the_stack");
        let ability = &raw(&json)["state"]["stack"][0]["kind"]["data"]["ability"];
        assert_eq!(ability["optional"], true);
        assert!(ability["effect"].to_string().contains(LEGACY_GRANT));
        let restored = restore(&json);
        let before = hand(&restored);
        let mut runner = GameRunner::from_state(restored);
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes");
        }
        let state = runner.state().clone();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
            "{:?}",
            state.waiting_for
        );
        assert!(state.stack.is_empty());
        assert_eq!(hand(&state), before + 1);
        state
    }

    // CR 601.3 + CR 608.2d + CR 609.4: a released Borne Upon a Wind still on the stack grants its
    // permission without asking, and Grizzly Bears cast under it doesn't have flash.
    #[test]
    fn legacy_as_though_flash_grant_on_the_stack_does_not_give_flash() {
        let state = resolve_borne_on_the_stack();
        let bears = object_named(&state, "Grizzly Bears");
        let state = cast_after_restore(state, bears);
        assert!(!cast_with_flash(&state, bears));
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.phase, Phase::Upkeep);
    }

    // CR 702.8a: Ambush Viper's own flash survives the old grant, and Slitherwisp sees it.
    #[test]
    fn legacy_as_though_flash_grant_on_the_stack_keeps_printed_flash() {
        let state = resolve_borne_on_the_stack();
        let viper = object_named(&state, "Ambush Viper");
        let state = cast_after_restore(state, viper);
        assert!(cast_with_flash(&state, viper));
        assert_eq!(state.stack.len(), 2);
    }

    // CR 608.2d: Crawling Barrens' "you may have it become a creature" is chosen while it
    // resolves, so its saved choice stays.
    #[test]
    fn legacy_unrelated_optional_ability_keeps_its_choice() {
        let json = v124!("crawling_barrens_on_the_stack");
        assert!(json.contains("\"optional\":true"));
        assert!(!json.contains(LEGACY_GRANT));
        let restored = restore(&json);
        let barrens = object_named(&restored, "Crawling Barrens");
        let mut runner = GameRunner::from_state(restored);
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner.state().objects[&barrens]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&2)
        );
    }

    // CR 609.4: a save paused at the release's resolution prompt restores there, and accepting it
    // grants the permission without flash.
    #[test]
    fn legacy_as_though_flash_grant_prompt_stays_answerable() {
        let json = v124!("borne_resolving_optional_prompt");
        assert!(json.contains(LEGACY_GRANT));
        let restored = restore(&json);
        assert!(
            matches!(
                restored.waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "{:?}",
            restored.waiting_for
        );
        let before = hand(&restored);
        let bears = object_named(&restored, "Grizzly Bears");
        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("P0 accepts");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(hand(runner.state()), before + 1);
        let state = cast_after_restore(runner.state().clone(), bears);
        assert!(!cast_with_flash(&state, bears));
    }

    // CR 609.4 + CR 702.8a: an old save's resolved Borne Upon a Wind grant lets Grizzly Bears be
    // cast as though it had flash, without giving the spell flash, so Slitherwisp does not
    // trigger.
    #[test]
    fn legacy_as_though_flash_grant_does_not_give_flash() {
        let restored = restore_legacy_cast(&v124!("borne_resolved_bears_paying"));
        assert!(
            matches!(restored.waiting_for, WaitingFor::ManaPayment { .. }),
            "{:?}",
            restored.waiting_for
        );
        assert_eq!(pending_route(&restored), Some(CastTimingRoute::Permission));
        let bears = object_named(&restored, "Grizzly Bears");
        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::PassPriority)
            .expect("P0 finishes paying");
        let state = runner.state();
        assert_eq!(state.objects[&bears].zone, Zone::Stack);
        assert!(!cast_with_flash(state, bears));
        assert_eq!(state.stack.len(), 1);
    }

    // CR 702.8a: Chea's "Familiar spells you cast have flash" survives the old save.
    #[test]
    fn legacy_as_though_flash_grant_keeps_granted_flash() {
        let json = v124!("borne_resolved_chea");
        assert!(json.contains(LEGACY_GRANT));
        let restored = restore(&json);
        let lions = object_named(&restored, "Savannah Lions");
        let state = cast_after_restore(restored, lions);
        assert!(cast_with_flash(&state, lions));
    }

    // CR 107.3c: an old save paused at Nourishing Shoal's pitch takes X from the exiled card.
    #[test]
    fn legacy_shoal_pitch_prompt_binds_x_from_the_pitched_card() {
        let restored = restore(&v124!("shoal_pitch_prompt"));
        let courser = object_named(&restored, "Centaur Courser");
        let life_before = restored.players[P0.0 as usize].life;
        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::SelectCards {
                cards: vec![courser],
            })
            .expect("P0 pitches Centaur Courser");
        let Some(engine::types::game_state::StackEntryKind::Spell {
            ability: Some(ability),
            ..
        }) = runner.state().stack.last().map(|entry| &entry.kind)
        else {
            panic!("expected Nourishing Shoal on the stack");
        };
        assert_eq!(ability.chosen_x, Some(3));
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().players[P0.0 as usize].life, life_before + 3);
        assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    }

    // CR 601.2b: a pitch prompt whose cast did not elect the alternative cost recovers no cost.
    #[test]
    fn legacy_pitch_prompt_without_an_elected_alternative_keeps_its_resume() {
        let json = v124!("shoal_pitch_prompt");
        let accepted = "\"alternative_cost_election\":\"Accepted\"";
        assert_eq!(json.matches(accepted).count(), 1);
        assert!(matches!(
            restore(&json).waiting_for,
            WaitingFor::PayCost {
                resume: engine::types::game_state::CostResume::SpellCost { .. },
                ..
            }
        ));
        let restored =
            restore(&json.replace(accepted, "\"alternative_cost_election\":\"Declined\""));
        assert!(
            matches!(
                &restored.waiting_for,
                WaitingFor::PayCost {
                    resume: engine::types::game_state::CostResume::Spell { .. },
                    ..
                }
            ),
            "{:?}",
            restored.waiting_for
        );
    }
}

#[cfg(test)]
mod legacy_debug_permission_restore_tests {
    use super::*;

    fn legacy_save_without_debug_permissions(state: GameState) -> String {
        let mut serialized = serde_json::to_value(PersistedGameState::capture(state))
            .expect("persisted test state must serialize");
        serialized
            .get_mut("state")
            .and_then(serde_json::Value::as_object_mut)
            .expect("trusted persisted state must contain a state object")
            .remove("debug_permitted");
        serde_json::to_string(&serialized).expect("legacy persisted test state must serialize")
    }

    #[test]
    fn legacy_sandbox_save_backfills_every_seat() {
        let json = legacy_save_without_debug_permissions(GameState::new(
            FormatConfig::standard().with_sandbox(),
            2,
            42,
        ));

        let mut restored = decode_restored_game_state(&json).expect("legacy save must decode");
        assert!(!restored.debug_permitted_was_serialized);
        backfill_legacy_debug_permissions(&mut restored.state, false, false);

        assert_eq!(
            restored.state.debug_permitted,
            [PlayerId(0), PlayerId(1)].into_iter().collect(),
            "legacy sandbox saves predate per-seat grants and must retain sandbox access"
        );
    }

    #[test]
    fn current_empty_sandbox_permission_set_remains_revoked() {
        let mut state = GameState::new(FormatConfig::standard().with_sandbox(), 2, 42);
        state.debug_permitted.clear();
        let json = serde_json::to_string(&PersistedGameState::capture(state))
            .expect("current persisted state must serialize");

        let mut restored = decode_restored_game_state(&json).expect("current save must decode");
        assert!(restored.debug_permitted_was_serialized);
        backfill_legacy_debug_permissions(&mut restored.state, true, false);

        assert!(
            restored.state.debug_permitted.is_empty(),
            "an explicit empty set records intentional sandbox revocation"
        );
    }

    #[test]
    fn legacy_normal_p2p_save_does_not_gain_debug_access() {
        let json =
            legacy_save_without_debug_permissions(GameState::new(FormatConfig::standard(), 2, 42));

        let mut restored = decode_restored_game_state(&json).expect("legacy save must decode");
        backfill_legacy_debug_permissions(&mut restored.state, false, true);

        assert!(
            restored.state.debug_permitted.is_empty(),
            "normal P2P restores must not gain a debug projection"
        );
    }
}

#[cfg(test)]
mod pre_entry_onset_restore_tests {
    use super::*;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::actions::GameAction;
    use engine::types::game_state::{WaitingFor, ABILITY_ONSET_RECORD_FIELD};

    /// Rise from the Grave {4}{B} Sorcery — verbatim Oracle text.
    const RISE_FROM_THE_GRAVE: &str = "Put target creature card from a graveyard onto the \
         battlefield under your control. That creature is a black Zombie in addition to its \
         other colors and types.";

    /// Rise from the Grave paused at its entrant's as-enters colour choice (Voice of All's
    /// clause, verbatim): the parked continuation holds the "is" rider stamped `WithEntry`.
    fn rise_paused_at_entry_choice() -> GameState {
        let mut scenario = GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let chooser = scenario
            .add_creature_to_graveyard(P1, "Color Chooser", 2, 2)
            .from_oracle_text("As this creature enters, choose a color.")
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Rise from the Grave", false, RISE_FROM_THE_GRAVE)
            .id();
        let mut runner = scenario.build();
        let mut commit = runner.cast(spell).target_object(chooser).commit();
        for _ in 0..10 {
            match &commit.state().waiting_for {
                WaitingFor::NamedChoice { .. } => return commit.state().clone(),
                WaitingFor::Priority { .. } => {
                    commit
                        .act(GameAction::PassPriority)
                        .expect("priority passes");
                }
                other => panic!("unexpected prompt {other:?}"),
            }
        }
        panic!("the resolution did not pause at the entry choice");
    }

    /// The same save as a pre-onset engine wrote it: no record and no `entry_onset` keys.
    fn as_pre_onset_writer(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                object.remove(ABILITY_ONSET_RECORD_FIELD);
                object.remove("entry_onset");
                object.values_mut().for_each(as_pre_onset_writer);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(as_pre_onset_writer),
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }

    /// R4 — CR 611.2e: the engine-wasm restore surfaces the persisted onset refusal for a save
    /// written before onsets were recorded; the same save written now decodes.
    #[test]
    fn pre_onset_save_is_refused_by_the_wasm_restore() {
        let current =
            serde_json::to_value(PersistedGameState::capture(rise_paused_at_entry_choice()))
                .expect("the persisted save serializes");
        decode_restored_game_state(&current.to_string()).expect("the current save decodes");

        let mut legacy = current;
        as_pre_onset_writer(&mut legacy);
        let error = decode_restored_game_state(&legacy.to_string())
            .expect_err("the pre-onset save is refused");
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET:"),
            "{error}"
        );
    }
}

#[cfg(test)]
mod exact_attack_authority_restore_tests {
    use super::*;
    use engine::game::combat::AttackTarget;
    use engine::game::object_reads::Reader;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
    use engine::game::zones;
    use engine::types::actions::GameAction;
    use engine::types::counter::CounterType;
    use engine::types::events::GameEvent;
    use engine::types::game_state::WaitingFor;
    use engine::types::identifiers::ObjectId;
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    const SPHERE: &str = "When this creature enters, create four 1/1 colorless Myr artifact creature tokens.\nWhenever this creature attacks, you may tap X untapped Myr you control. If you do, this creature gets +X/+0 until end of turn and deals X damage to the player or planeswalker it's attacking.";

    fn paused_sphere(pay: bool, blink: bool) -> (GameState, ObjectId, ObjectId, Vec<ObjectId>) {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        for _ in 0..10 {
            sc.add_card_to_library_top(P0, "Plains");
            sc.add_card_to_library_top(P1, "Plains");
        }
        let sphere = sc
            .add_creature_from_oracle(P0, "Myr Battlesphere", 4, 7, SPHERE)
            .with_subtypes(vec!["Myr", "Construct"])
            .id();
        let myr: Vec<_> = (0..4)
            .map(|_| {
                sc.add_creature(P0, "Myr", 1, 1)
                    .with_subtypes(vec!["Myr"])
                    .id()
            })
            .collect();
        let walker = sc
            .add_planeswalker_from_oracle(P1, "Test Walker", "Test", 5, "+1: You gain 1 life.")
            .as_planeswalker_with_loyalty("Test", 5)
            .id();
        let mut r = sc.build();
        assert_eq!(r.state().objects[&walker].base_loyalty, Some(5));
        assert_eq!(r.state().objects[&walker].loyalty(Reader::Outside), Some(5));
        assert_eq!(
            r.state().objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
            5
        );
        r.advance_to_combat();
        r.declare_attackers(&[(sphere, AttackTarget::Planeswalker(walker))])
            .unwrap();
        let pin = r.state().combat.as_ref().unwrap().attacked_permanents[&sphere];
        assert_eq!(pin.object_id, walker);
        if blink {
            // Typed lifecycle fixture; real printed Flicker casting/retirement
            // is covered by the engine integration cases before this boundary.
            blink_through_zone_pipeline(r.state_mut(), walker);
            assert_ne!(r.state().objects[&walker].incarnation, pin.incarnation);
            assert_eq!(r.state().objects[&walker].base_loyalty, Some(5));
            assert_eq!(r.state().objects[&walker].loyalty(Reader::Outside), Some(5));
            assert_eq!(
                r.state().objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
                5
            );
            assert!(r
                .state()
                .combat
                .as_ref()
                .unwrap()
                .attacked_permanents
                .is_empty());
        }
        let mut optional_seen = false;
        for _ in 0..24 {
            match r.state().waiting_for {
                WaitingFor::OptionalEffectChoice { .. } => {
                    optional_seen = true;
                    if !pay {
                        break;
                    }
                    r.act(GameAction::DecideOptionalEffect { accept: true })
                        .unwrap();
                }
                WaitingFor::PayCost { .. } if pay => break,
                WaitingFor::Priority { .. } => {
                    r.act(GameAction::PassPriority).unwrap();
                }
                ref other => panic!("expected printed optional/tap pause: {other:?}"),
            }
        }
        assert!(optional_seen);
        assert!(if pay {
            matches!(r.state().waiting_for, WaitingFor::PayCost { .. })
        } else {
            matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            )
        });
        (r.state().clone(), sphere, walker, myr)
    }

    /// CR 400.7 + CR 122.2 + CR 306.5b: Exile and return `id` through the
    /// replacement-aware zone pipeline. The raw zone primitive clears counters
    /// without applying the intrinsic entry replacement, so only this path gives
    /// the returned new object loyalty counters equal to its printed loyalty.
    fn blink_through_zone_pipeline(state: &mut GameState, id: ObjectId) {
        let mut events = Vec::new();
        assert!(!move_object_for_test(
            state,
            ZoneMoveRequest::effect(id, Zone::Exile, id),
            &mut events,
        ));
        assert!(!move_object_for_test(
            state,
            ZoneMoveRequest::effect(id, Zone::Battlefield, id),
            &mut events,
        ));
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
    }

    fn wire(state: &GameState, trusted: bool) -> String {
        serde_json::to_string(&if trusted {
            PersistedGameState::capture(state.clone())
        } else {
            PersistedGameState::Raw(Box::new(state.clone()))
        })
        .unwrap()
    }

    fn finish(
        mut r: GameRunner,
        sphere: ObjectId,
        walker: ObjectId,
        myr: &[ObjectId],
        blink: bool,
    ) {
        let mut events = Vec::new();
        for _ in 0..24 {
            let result = match r.state().waiting_for.clone() {
                WaitingFor::OptionalEffectChoice { .. } => {
                    r.act(GameAction::DecideOptionalEffect { accept: true })
                }
                WaitingFor::PayCost { choices, .. } => {
                    assert_eq!(choices.len(), 4);
                    r.act(GameAction::SelectCards {
                        cards: myr[..2].to_vec(),
                    })
                }
                WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => r.act(GameAction::PassPriority),
                other => panic!("unexpected restored resolution: {other:?}"),
            };
            events.extend(result.unwrap().events);
        }
        assert_eq!(
            myr.iter()
                .filter(|id| r.state().objects[*id].tapped)
                .count(),
            2
        );
        if r.state().objects[&sphere].zone == Zone::Battlefield {
            assert_eq!(r.state().objects[&sphere].power(Reader::Outside), Some(6));
        } else {
            assert_eq!(r.state().objects[&sphere].zone, Zone::Graveyard);
        }
        assert_eq!(
            r.state().objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
            if blink { 5 } else { 3 }
        );
        assert_eq!(
            (r.state().players[0].life, r.state().players[1].life),
            (20, 20)
        );
        let damage: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    ..
                } if *source_id == sphere => Some((target.clone(), *amount)),
                _ => None,
            })
            .collect();
        assert_eq!(
            damage,
            if blink {
                vec![]
            } else {
                vec![(engine::types::ability::TargetRef::Object(walker), 2)]
            }
        );
        assert!(events.iter().any(|event| matches!(event, GameEvent::EffectResolved { source_id, kind: engine::types::ability::EffectKind::DealDamage, .. } if *source_id == sphere)));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn raw_and_trusted_restore_printed_optional_and_tap_payment_then_resolve() {
        for pay in [false, true] {
            for blink in [false, true] {
                let (state, sphere, walker, myr) = paused_sphere(pay, blink);
                for trusted in [false, true] {
                    let json = wire(&state, trusted);
                    let restored = decode_restored_game_state(&json)
                        .expect("exact attack authority is playable");
                    assert_eq!(
                        restored.state.combat.as_ref().unwrap().attacked_permanents,
                        state.combat.as_ref().unwrap().attacked_permanents
                    );
                    finish(
                        GameRunner::from_state(restored.state),
                        sphere,
                        walker,
                        &myr,
                        blink,
                    );
                }
            }
        }
    }

    #[test]
    fn production_restore_preserves_the_paid_attack_recipient() {
        let (state, sphere, walker, myr) = paused_sphere(true, false);
        for trusted in [false, true] {
            clear_game_state();
            set_multiplayer_mode(false);
            load_minimal_test_card_database();
            restore_game_state_inner(&wire(&state, trusted))
                .expect("production restore finalizes with database");
            let restored = with_state(Clone::clone).unwrap();
            finish(
                GameRunner::from_state(restored),
                sphere,
                walker,
                &myr,
                false,
            );
            clear_game_state();
        }
    }

    #[test]
    fn restore_refuses_missing_attack_map_without_guessing_a_live_pin() {
        let (state, _, _, _) = paused_sphere(true, false);
        for trusted in [false, true] {
            let mut value: serde_json::Value =
                serde_json::from_str(&wire(&state, trusted)).unwrap();
            let payload = if trusted {
                &mut value["state"]
            } else {
                &mut value
            };
            payload["combat"]
                .as_object_mut()
                .unwrap()
                .remove("attacked_permanents");
            let error = decode_restored_game_state(&value.to_string())
                .expect_err("unproven authority is refused");
            assert!(error.contains("RESTORE_INCOMPATIBLE_ATTACK_AUTHORITY"));
            assert!(
                decode_restored_game_state(&wire(&state, trusted)).is_ok(),
                "populated positive uses the same ingress/prompt"
            );
        }
    }

    #[test]
    fn departed_source_restore_keeps_departure_time_recipient_through_both_tap_pauses() {
        for pay in [false, true] {
            for timing in 0..4 {
                let (mut state, sphere, walker, myr) = paused_sphere(pay, false);
                // Typed lifetime setup around a real printed optional/payment
                // pause. Engine integration tests independently cast the actual
                // control-change and blink spells in these orderings.
                if timing == 2 {
                    let object = state.objects.get_mut(&walker).unwrap();
                    object.controller = P0;
                    object.base_controller = Some(P0);
                    engine::game::effects::remove_from_combat::remove_object_from_combat(
                        &mut state, walker,
                    );
                }
                zones::move_to_zone(&mut state, sphere, Zone::Graveyard, &mut Vec::new());
                let departure = state
                    .zone_changes_this_turn
                    .iter()
                    .rev()
                    .find(|row| row.object_id == sphere && row.from_zone == Some(Zone::Battlefield))
                    .unwrap()
                    .combat_status;
                assert_eq!(departure.attack_target_identity.is_none(), timing == 2);
                if timing == 1 {
                    blink_through_zone_pipeline(&mut state, walker);
                    assert_ne!(
                        state.objects[&walker].incarnation,
                        departure.attack_target_identity.unwrap().incarnation
                    );
                    assert_eq!(state.objects[&walker].base_loyalty, Some(5));
                    assert_eq!(state.objects[&walker].loyalty(Reader::Outside), Some(5));
                    assert_eq!(
                        state.objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
                        5
                    );
                } else if timing == 3 {
                    let object = state.objects.get_mut(&walker).unwrap();
                    object.controller = P0;
                    object.base_controller = Some(P0);
                    engine::game::effects::remove_from_combat::remove_object_from_combat(
                        &mut state, walker,
                    );
                }
                assert_eq!(
                    state
                        .zone_changes_this_turn
                        .iter()
                        .rev()
                        .find(|row| row.object_id == sphere
                            && row.from_zone == Some(Zone::Battlefield))
                        .unwrap()
                        .combat_status,
                    departure,
                    "later recipient changes never edit departure LKI"
                );
                for trusted in [false, true] {
                    let restored = decode_restored_game_state(&wire(&state, trusted))
                        .expect("exact departure is playable across either ingress");
                    finish(
                        GameRunner::from_state(restored.state),
                        sphere,
                        walker,
                        &myr,
                        timing == 1 || timing == 2,
                    );
                }
            }
        }
    }
}

// ── Replay system ───────────────────────────────────────────────────────
//
// Recording: `initialize_game` auto-starts a `ReplayLog` (REPLAY_LOG) and
// `submit_action` appends every successfully-applied action to it. See
// `engine::types::replay` and `engine::game::replay` for the reconstruction
// model — a replay carries no per-turn snapshots, only the inputs needed to
// reconstruct the starting state plus the ordered action sequence.
//
// Playback: entirely separate from the live game. `load_replay_for_playback`
// parses an exported log into a `ReplayPlayer` (REPLAY_PLAYER) that the
// Replay Viewer scrubs with `replay_seek_js`. Loading or seeking a replay
// never touches GAME_STATE / REPLAY_LOG.

/// Whether the current game has an in-progress replay recording. `false`
/// before any game has started, or after the recording was invalidated by
/// undo/restore (see `restore_game_state`).
#[wasm_bindgen]
pub fn has_replay_recording() -> bool {
    REPLAY_LOG.with(|cell| {
        let log = cell.take();
        let present = log.is_some();
        cell.set(log);
        present
    })
}

/// Serialize the current game's replay recording to a JSON string — the
/// format `load_replay_for_playback` reads back. Errors if no game has been
/// initialized in this worker (or the recording was invalidated by undo).
#[wasm_bindgen]
pub fn export_replay_log() -> Result<String, JsValue> {
    REPLAY_LOG.with(|cell| {
        let log = cell.take();
        let result = match &log {
            Some(log) => serde_json::to_string(log)
                .map_err(|e| JsValue::from_str(&format!("Failed to serialize replay log: {e}"))),
            None => Err(JsValue::from_str(
                "No replay recording available. Start a game first, or it was \
                 invalidated by an undo/restore.",
            )),
        };
        cell.set(log);
        result
    })
}

/// Load a replay log (the JSON produced by `export_replay_log`) for
/// scrubbing/playback. Independent of the live `GAME_STATE` — does not
/// require, and does not affect, an active game. Uses the loaded `CARD_DB`
/// to resolve the recorded deck list when reconstructing the starting
/// state — and errors (rather than silently reconstructing empty
/// libraries) if the replay carries deck data but no card database is
/// loaded; see `ReplayError::MissingCardDatabase`. Returns the total number
/// of recorded actions; valid `replay_seek_js` targets are `0..=length`.
#[wasm_bindgen]
pub fn load_replay_for_playback(json_str: &str) -> Result<u32, JsValue> {
    load_replay_for_playback_inner(json_str).map_err(|error| JsValue::from_str(&error))
}

fn load_replay_for_playback_inner(json_str: &str) -> Result<u32, String> {
    let log: ReplayLog =
        serde_json::from_str(json_str).map_err(|e| format!("Failed to parse replay log: {e}"))?;
    if let Some(reasons) = log
        .header
        .deck_data
        .as_ref()
        .and_then(deck_list_printings_violations)
    {
        return Err(reasons.join("\n"));
    }
    let player = CARD_DB
        .with(|cell| {
            let db = cell.borrow();
            with_combo_table(|combos| ReplayPlayer::load(log, db.as_ref(), combos))
        })
        .map_err(|e| format!("Engine error: {e}"))?;
    let len = player.len();
    REPLAY_PLAYER.with(|cell| cell.set(Some(player)));
    Ok(len)
}

/// Total number of recorded actions in the loaded replay, or `0` if none is loaded.
#[wasm_bindgen]
pub fn replay_length_js() -> u32 {
    REPLAY_PLAYER.with(|cell| {
        let player = cell.take();
        let len = player.as_ref().map(ReplayPlayer::len).unwrap_or(0);
        cell.set(player);
        len
    })
}

/// The loaded replay's header (format/match config, player count, seed,
/// deck data), or `null` if none is loaded. Lets the viewer show "vs. <deck>"
/// chrome without re-deriving it from the action sequence.
#[wasm_bindgen]
pub fn replay_header_js() -> JsValue {
    REPLAY_PLAYER.with(|cell| {
        let player = cell.take();
        let header = player
            .as_ref()
            .map(|p| to_js(p.header()))
            .unwrap_or(JsValue::NULL);
        cell.set(player);
        header
    })
}

/// Seek the loaded replay to `target` (clamped to the recording's length) and
/// return the reconstructed state at that point, wrapped the same way
/// `get_game_state` wraps the live state. Returns `Ok(null)` only when no
/// replay is loaded — a reconstruction desync (`ReplayError::Desync`, an
/// engine-version mismatch between recording and playback, not a rules
/// outcome) is a real failure and must not be silently swallowed into the
/// same null the caller uses for "nothing loaded"; it throws instead, like
/// every other fallible engine entry point that returns `Result<_, JsValue>`.
#[wasm_bindgen]
pub fn replay_seek_js(target: u32) -> Result<JsValue, JsValue> {
    REPLAY_PLAYER.with(|cell| {
        let mut player = cell.take();
        let result = match player.as_mut() {
            Some(player) => match player.seek(target) {
                Ok(state) => Ok(to_js(
                    &engine::game::derived_views::ClientGameStateRef::wrap(
                        state,
                        Some(PlayerId(0)),
                    ),
                )),
                Err(e) => Err(JsValue::from_str(&format!("Engine error: {e}"))),
            },
            None => Ok(JsValue::NULL),
        };
        cell.set(player);
        result
    })
}

/// Discard the loaded replay (if any). Safe to call even when none is loaded.
#[wasm_bindgen]
pub fn clear_replay_playback() {
    REPLAY_PLAYER.with(|cell| cell.set(None));
}

/// Mint an opaque, authority-bound proposal for the AI's next action.
///
/// Callers must submit it through [`submit_ai_action_proposal`]. The registry
/// is local to this live WASM instance and is cleared
/// on every successful state mutation, restore, resume, reset, and new game.
#[wasm_bindgen]
pub fn get_ai_action_proposal(difficulty: &str, player_id: u8) -> Result<JsValue, JsValue> {
    let ai_difficulty = AiDifficulty::from_label(difficulty);
    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        // The caller identifies the AI configuration to use, but never the
        // decision slot. The live prompt is the sole authority for semantic
        // ownership; this matters when control effects make its authorized
        // submitter a different player.
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let config =
            create_config_for_players(ai_difficulty, Platform::Wasm, state.players.len() as u8);
        let mut rng = rand::rng();
        let session = ai_session_for(state);
        let Some(action) =
            choose_action_with_issued_contract(state, &config, &mut rng, &session, &contract)
        else {
            return Ok(JsValue::NULL);
        };

        Ok(mint_ai_action_proposal(
            state,
            semantic_owner,
            contract,
            action,
        ))
    })?
}

/// Mint a proposal for the loop-recording key one of `seats` (the caller's AI seats) is due to
/// report, or `null` when none is.
#[wasm_bindgen]
pub fn get_ai_loop_key_proposal(seats: Vec<u8>) -> Result<JsValue, JsValue> {
    let proposal = ai_loop_key_proposal(&seats).map_err(|error| JsValue::from_str(&error))?;
    Ok(proposal.map_or(JsValue::NULL, |proposal| to_js(&proposal)))
}

/// The natively callable body of [`get_ai_loop_key_proposal`].
fn ai_loop_key_proposal(seats: &[u8]) -> Result<Option<serde_json::Value>, String> {
    with_installed_state(|state| {
        let ai_players: std::collections::HashSet<PlayerId> =
            seats.iter().copied().map(PlayerId).collect();
        let (seat, action) = phase_ai::auto_play::due_loop_recording_key(state, &ai_players)?;
        let contract = AiDecisionContract::for_preference(state, seat, action.clone());
        ai_action_proposal(state, seat, contract, action)
    })
}

/// Mint a proposal using the existing tactical floor without entering
/// rollout search. This is the engine-owned escape for a timed-out optional
/// scorer; it still issues and validates the current decision contract.
#[wasm_bindgen]
pub fn get_ai_tactical_action_proposal(
    difficulty: &str,
    player_id: u8,
) -> Result<JsValue, JsValue> {
    let ai_difficulty = AiDifficulty::from_label(difficulty);
    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let mut config =
            create_config_for_players(ai_difficulty, Platform::Wasm, state.players.len() as u8);
        // A pre-expired search deadline selects the established tactical floor
        // while retaining the same engine-owned candidate and contract checks.
        config.search.time_budget_ms = Some(0);
        let mut rng = rand::rng();
        let session = ai_session_for(state);
        let Some(action) =
            choose_action_with_issued_contract(state, &config, &mut rng, &session, &contract)
        else {
            return Ok(JsValue::NULL);
        };
        Ok(mint_ai_action_proposal(
            state,
            semantic_owner,
            contract,
            action,
        ))
    })?
}

/// Mint an ordinary opaque proposal together with a local-only diagnostic
/// receipt. The receipt is an observation of the minted capability, never an
/// additional action-selection API.
#[wasm_bindgen]
pub fn get_ai_action_proposal_with_diagnostics(
    difficulty: &str,
    player_id: u8,
) -> Result<JsValue, JsValue> {
    let ai_difficulty = AiDifficulty::from_label(difficulty);
    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let config =
            create_config_for_players(ai_difficulty, Platform::Wasm, state.players.len() as u8);
        let mut rng = rand::rng();
        let session = ai_session_for(state);
        let selection =
            choose_action_with_session_diagnostic(state, &config, &mut rng, &session, &contract);
        let Some(action) = selection.action else {
            return Ok(JsValue::NULL);
        };
        if !contract.contains_action(state, &action) {
            return Ok(JsValue::NULL);
        }
        let actor = contract.authorized_actor;
        let mut receipt = selection
            .receipt
            .expect("diagnostic chooser must observe its selected action");
        attach_receipt_object_names(state, &mut receipt);
        let Some(token) = issue_ai_proposal_token(contract) else {
            return Ok(JsValue::NULL);
        };
        Ok(to_js(&serde_json::json!({
            "proposal": { "token": token, "semanticOwner": semantic_owner.0, "actor": actor.0, "action": action },
            "receipt": receipt,
        })))
    })?
}

/// Diagnostic counterpart of [`get_ai_tactical_action_proposal`].
#[wasm_bindgen]
pub fn get_ai_tactical_action_proposal_with_diagnostics(
    difficulty: &str,
    player_id: u8,
) -> Result<JsValue, JsValue> {
    let ai_difficulty = AiDifficulty::from_label(difficulty);
    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let mut config =
            create_config_for_players(ai_difficulty, Platform::Wasm, state.players.len() as u8);
        config.search.time_budget_ms = Some(0);
        let mut rng = rand::rng();
        let session = ai_session_for(state);
        let selection =
            choose_action_with_session_diagnostic(state, &config, &mut rng, &session, &contract);
        let Some(action) = selection.action else {
            return Ok(JsValue::NULL);
        };
        if !contract.contains_action(state, &action) {
            return Ok(JsValue::NULL);
        }
        let actor = contract.authorized_actor;
        let mut receipt = selection
            .receipt
            .expect("diagnostic chooser must observe its selected action");
        attach_receipt_object_names(state, &mut receipt);
        let Some(token) = issue_ai_proposal_token(contract) else {
            return Ok(JsValue::NULL);
        };
        Ok(to_js(&serde_json::json!({
            "proposal": { "token": token, "semanticOwner": semantic_owner.0, "actor": actor.0, "action": action },
            "receipt": receipt,
        })))
    })?
}

/// Score one parallel-worker sample against the thread-local state.
///
/// Split out of [`get_ai_scored_candidates`] so native tests can drive the real
/// scoring path: the `#[wasm_bindgen]` shell returns through `to_js`, which calls
/// the real `JSON.parse` binding and panics outside a wasm32 runtime (same reason
/// `scored_candidates_inner` exists).
fn scored_candidates_inner(
    state: &mut GameState,
    difficulty: AiDifficulty,
    ai_player: PlayerId,
    rng_seed: u64,
) -> Vec<(GameAction, f64)> {
    engine::game::layers::flush_layers(state);

    // A pool worker scores on its OWN entropy stream so root-parallel samples
    // diverge (`AiWorkerPool` passes `baseSeed + index`); `score_candidates_with_session`
    // names this the WASM divergence channel.
    state.rng_seed = rng_seed;
    state.rng = engine::types::game_state::GameRng::seed_from_u64(rng_seed);

    let config = create_config_for_players(difficulty, Platform::Wasm, state.players.len() as u8);
    let session = ai_session_for(state);
    score_candidates_for_parallel_worker(state, ai_player, &config, Some(&session))
}

/// Score candidates inside an isolated AI worker. These are plain,
/// serializable hints rather than capabilities: they cannot cross the action
/// boundary until the live main engine reissues an exact proposal.
#[wasm_bindgen]
pub fn get_ai_scored_candidates(
    difficulty: &str,
    player_id: u8,
    rng_seed: u64,
) -> Result<JsValue, JsValue> {
    let difficulty = AiDifficulty::from_label(difficulty);
    let scores = with_state_mut(|state| {
        scored_candidates_inner(state, difficulty, PlayerId(player_id), rng_seed)
    })?;
    Ok(to_js(&scores))
}

/// Convert score-only worker output into an authority-bound proposal.
///
/// The worker state may be old, from another game, or maliciously altered.
/// Consequently this endpoint always derives a new decision contract from the
/// main WASM state, discards every score whose action is not an exact member,
/// and only then mints an opaque proposal. There is intentionally no public
/// score-to-`GameAction` endpoint.
#[wasm_bindgen]
pub fn get_ai_action_proposal_from_scores(
    scores_json: &str,
    difficulty: &str,
    player_id: u8,
    rng_seed: u64,
) -> Result<JsValue, JsValue> {
    let scored: Vec<(GameAction, f64)> = serde_json::from_str(scores_json)
        .map_err(|error| JsValue::from_str(&format!("Failed to deserialize AI scores: {error}")))?;
    let difficulty = AiDifficulty::from_label(difficulty);

    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let requested_ai = PlayerId(player_id);
        let Some(semantic_owner) = ai_semantic_owner(state, requested_ai) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let config =
            create_config_for_players(difficulty, Platform::Wasm, state.players.len() as u8);
        let mut rng = ChaCha20Rng::seed_from_u64(rng_seed);
        let Some(action) = select_from_worker_scores(
            state,
            &ai_session_for(state),
            &contract,
            scored,
            config.temperature,
            &mut rng,
            false,
        )
        .action
        else {
            return Ok(JsValue::NULL);
        };
        Ok(mint_ai_action_proposal(
            state,
            semantic_owner,
            contract,
            action,
        ))
    })?
}

/// Diagnostic counterpart of score-worker proposal rebinding. It preserves the
/// existing authority filter and selector; the returned receipt is local WASM
/// observability data bound to the same opaque token.
#[wasm_bindgen]
pub fn get_ai_action_proposal_from_scores_with_diagnostics(
    scores_json: &str,
    difficulty: &str,
    player_id: u8,
    rng_seed: u64,
) -> Result<JsValue, JsValue> {
    let scored: Vec<(GameAction, f64)> = serde_json::from_str(scores_json)
        .map_err(|error| JsValue::from_str(&format!("Failed to deserialize AI scores: {error}")))?;
    let difficulty = AiDifficulty::from_label(difficulty);
    with_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let requested_ai = PlayerId(player_id);
        let Some(semantic_owner) = ai_semantic_owner(state, requested_ai) else {
            return Ok(JsValue::NULL);
        };
        let contract = AiDecisionContract::issue(state, semantic_owner);
        let config =
            create_config_for_players(difficulty, Platform::Wasm, state.players.len() as u8);
        let mut rng = ChaCha20Rng::seed_from_u64(rng_seed);
        let selection = select_from_worker_scores(
            state,
            &ai_session_for(state),
            &contract,
            scored,
            config.temperature,
            &mut rng,
            true,
        );
        let Some(action) = selection.action else {
            return Ok(JsValue::NULL);
        };
        let actor = contract.authorized_actor;
        let mut receipt = selection
            .receipt
            .expect("a diagnostic selection must observe its selected action");
        attach_receipt_object_names(state, &mut receipt);
        let Some(token) = issue_ai_proposal_token(contract) else {
            return Ok(JsValue::NULL);
        };
        Ok(to_js(&serde_json::json!({
            "proposal": { "token": token, "semanticOwner": semantic_owner.0, "actor": actor.0, "action": action },
            "receipt": receipt,
        })))
    })?
}

// ── LLM-driven AI seats ──────────────────────────────────────────────────────
//
// Strictly opt-in: nothing below runs unless a player has configured an LLM
// endpoint in Settings AND bound it to an AI seat. Every failure path returns
// `null`, which the caller treats as "use the heuristic AI for this decision" —
// an LLM seat can therefore degrade to an ordinary AI seat mid-game without
// stalling it.
//
// The split into two calls is forced by the network round trip sitting between
// them. `build_llm_decision_request` renders the engine-issued option domain and
// stamps it with a fingerprint; `get_ai_action_proposal_from_llm_response`
// re-issues the contract from LIVE state, re-derives the fingerprint, and mints
// a proposal only when the two agree. A decision that moved on while the request
// was in flight is refused, never applied to a different option list.

/// The engine-owned LLM provider catalog: vendors, default endpoints, and
/// suggested model ids for the settings UI. The display layer renders exactly
/// this rather than carrying a list of its own.
#[wasm_bindgen(js_name = llmProviderCatalog)]
pub fn llm_provider_catalog() -> JsValue {
    to_js(phase_llm::catalog::provider_catalog())
}

/// Build the connection-probe request for an endpoint.
///
/// Stateless by design: a player configures a provider in Settings, usually
/// with no game running, and a test that required a live board would be
/// untestable exactly when it is most needed. The request is built in the shape
/// a real decision's first request takes (`phase_llm::build_probe_request`:
/// a message-thread create for a profile on threads), so a probe that succeeds
/// proves the endpoint, credential, model and request shape the game path will
/// use.
#[wasm_bindgen(js_name = buildLlmProbeRequest)]
pub fn build_llm_probe_request(endpoint_json: &str) -> Result<JsValue, JsValue> {
    let endpoint: phase_llm::LlmEndpointConfig = serde_json::from_str(endpoint_json)
        .map_err(|error| JsValue::from_str(&format!("Invalid LLM endpoint config: {error}")))?;
    match phase_llm::build_probe_request(&endpoint) {
        Ok(request) => Ok(to_js(&serde_json::json!({ "request": request }))),
        Err(error) => Ok(to_js(&serde_json::json!({ "error": error.to_string() }))),
    }
}

/// Validate a probe response through the engine's own extraction and decoding.
///
/// The transport deliberately returns non-2xx bodies rather than rejecting, so
/// that a vendor's error message survives to be shown. That makes "bytes came
/// back" a meaningless success signal -- a rejected key and an unknown model
/// both arrive as well-formed bodies. This is the authority that says whether a
/// reply is one the game path could actually use.
#[wasm_bindgen(js_name = validateLlmProbeResponse)]
pub fn validate_llm_probe_response(
    provider_label: &str,
    status: u16,
    response_body: &str,
) -> JsValue {
    let provider = phase_llm::LlmProvider::from_label(provider_label);
    match phase_llm::validate_probe_response(provider, status, response_body) {
        Ok(()) => to_js(&serde_json::json!({ "ok": true })),
        Err(error) => to_js(&serde_json::json!({
            "ok": false,
            "error": error.to_string(),
            "errorKind": error,
        })),
    }
}

/// Build the HTTP request for one LLM-driven AI decision.
///
/// `endpoint_json` is the player's configured `LlmEndpointConfig`. `history_json`
/// is the engine-authored game log the caller has accumulated from prior
/// `ActionResult`s — engine data handed back for rendering, not a client
/// derivation.
///
/// `settings_revision` numbers the requesting seat's own provider settings:
/// the AI controller advances it at every change the player makes to them,
/// the message-thread toggle included, and the seat's message thread is kept
/// only under the revision it was opened under
/// ([`phase_llm::LlmThreadMemory::observe_settings_revision`]). `wall_ms` and
/// `monotonic_ms` are the caller's wall clock (`Date.now()`) and monotonic
/// clock (`performance.now()`) as the request is built, which goes out no
/// earlier. A message thread expires after five idle minutes of real time,
/// counted from its last request, and the engine counts an idle time only
/// where both clocks agree on it ([`phase_llm::ClockReading`]).
///
/// Returns `null` when the seat has no decision to make; throws only on a
/// malformed argument, which is a programming error rather than a runtime
/// outcome.
#[wasm_bindgen(js_name = buildLlmDecisionRequest)]
pub fn build_llm_decision_request(
    difficulty: &str,
    player_id: u8,
    endpoint_json: &str,
    history_json: &str,
    settings_revision: u32,
    wall_ms: f64,
    monotonic_ms: f64,
) -> Result<JsValue, JsValue> {
    build_llm_decision_request_inner(
        difficulty,
        player_id,
        endpoint_json,
        history_json,
        settings_revision,
        phase_llm::ClockReading {
            wall_ms: wall_ms.max(0.0) as u64,
            monotonic_ms: monotonic_ms.max(0.0) as u64,
        },
    )
    .map(|built| to_js(&built))
    .map_err(|error| JsValue::from_str(&error))
}

/// The natively-callable body of [`build_llm_decision_request`].
fn build_llm_decision_request_inner(
    difficulty: &str,
    player_id: u8,
    endpoint_json: &str,
    history_json: &str,
    settings_revision: u32,
    now: phase_llm::ClockReading,
) -> Result<serde_json::Value, String> {
    let endpoint: phase_llm::LlmEndpointConfig = serde_json::from_str(endpoint_json)
        .map_err(|error| format!("Invalid LLM endpoint config: {error}"))?;
    // An absent or unparsable history is a degraded prompt, never a failed
    // decision: the position alone is enough to choose an action.
    let history: Vec<engine::types::log::GameLogEntry> =
        serde_json::from_str(history_json).unwrap_or_default();
    let ai_difficulty = AiDifficulty::from_label(difficulty);

    with_installed_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            return serde_json::Value::Null;
        };
        let contract = phase_llm::llm_decision_contract(state, semantic_owner);
        // Only the seat the engine authorizes to submit this decision is asked
        // it: its owner, or the owner's controller (CR 724.5). The `None`
        // short-circuit above already refuses every seat with no binding, so
        // the actor half of this guard is now defense-in-depth; the empty
        // domain half still fires. Refused before the standing pass and the
        // thread memory are consulted, so a refused build changes nothing.
        if contract.authorized_actor != PlayerId(player_id) || contract.candidates.is_empty() {
            return serde_json::Value::Null;
        }
        // A follow-up the seat's session owes is played before anything else is minted, as on
        // every proposal route; the client plays the returned proposal without asking.
        let owed = phase_ai::take_session_follow_up(state, &ai_session_for(state), &contract)
            .map(|action| (action, "Session follow-up: the next step of a chosen line"));
        let standing_pass = || {
            LLM_DECISION_MEMORY
                .with(|cell| {
                    cell.borrow()
                        .standing_pass_available(semantic_owner, state, &contract)
                })
                .then_some((
                    GameAction::PassPriority,
                    "Standing pass: no new information since previous pass decision",
                ))
        };
        if let Some((action, reasoning)) = owed.or_else(standing_pass) {
            let actor = contract.authorized_actor;
            let Some(token) = issue_ai_proposal_token(contract) else {
                return serde_json::Value::Null;
            };
            return serde_json::json!({
                "proposal": {
                    "token": token,
                    "semanticOwner": semantic_owner.0,
                    "actor": actor.0,
                    "action": action,
                },
                "reasoning": reasoning,
            });
        }
        let request = CARD_DB.with(|cell| {
            let db = cell.borrow();
            phase_llm::build_game_decision_prompt(
                state,
                &contract,
                ai_difficulty,
                db.as_deref(),
                &history,
            )
        });
        let request = match request {
            Ok(request) => request,
            // The kind rides along so a forced move (one legal option, which is
            // never put to a provider) reads as `unsupportedDecision` — the
            // heuristic plays it — rather than as a failure charged to the seat.
            Err(error) => {
                return serde_json::json!({ "error": error.to_string(), "errorKind": error })
            }
        };
        // A profile that opted into message threads continues the seat's
        // thread when it can; every other profile gets today's request.
        let http = LLM_THREAD_MEMORY.with(|cell| {
            let mut memory = cell.borrow_mut();
            // The revision numbers the requesting seat's own settings, so it
            // is noted against that seat, whichever seat owns the decision.
            memory.observe_settings_revision(PlayerId(player_id), settings_revision);
            memory.decision_request(semantic_owner, &endpoint, &request, &history, now)
        });
        let http = match http {
            Ok(http) => http,
            // The kind rides along so the caller can tell "this provider cannot
            // be asked this decision" (a forced move put to Jev) from a
            // misconfigured endpoint, and only count the latter against the seat.
            Err(error) => {
                return serde_json::json!({ "error": error.to_string(), "errorKind": error })
            }
        };
        serde_json::json!({
            "fingerprint": request.fingerprint,
            "optionCount": request.option_count,
            // Prompt size, so the effect of history compaction (and of a
            // message thread's smaller continues) can be measured for every
            // provider, including those that report no token counts.
            "promptChars": http.prompt_chars,
            "request": http.request,
            // Handed back with the reply, so the reply is recorded against
            // the request that produced it and no other.
            "threadTurn": http.thread_turn,
        })
    })
}

/// Convert an LLM completion into an authority-bound proposal.
///
/// Mirrors `get_ai_action_proposal_from_scores`: the model's reply is an
/// untrusted hint, so a fresh contract is derived from the live state and the
/// selected action is admitted only if that contract contains it. There is
/// intentionally no endpoint by which model text becomes a `GameAction` without
/// this check.
///
/// `thread_turn` is the `threadTurn` the request was built with
/// ([`build_llm_decision_request`]), absent for a self-contained request.
/// `wall_ms` and `monotonic_ms` are the same two clocks as the reply arrived.
/// The API read the request no later, so a thread the reply reports lost is
/// judged by how long it had idled by then, whatever the clocks read when the
/// request was built: a sleep since the thread's last request is counted, or
/// leaves the two clocks apart, which reads as a thread that may have
/// expired.
// The wasm-bindgen shell takes the two clocks as plain numbers.
#[allow(clippy::too_many_arguments)]
#[wasm_bindgen(js_name = getAiActionProposalFromLlmResponse)]
pub fn get_ai_action_proposal_from_llm_response(
    player_id: u8,
    fingerprint: &str,
    thread_turn: Option<u32>,
    provider_label: &str,
    status: u16,
    response_body: &str,
    wall_ms: f64,
    monotonic_ms: f64,
) -> Result<JsValue, JsValue> {
    get_ai_action_proposal_from_llm_response_inner(
        player_id,
        fingerprint,
        thread_turn,
        provider_label,
        status,
        response_body,
        phase_llm::ClockReading {
            wall_ms: wall_ms.max(0.0) as u64,
            monotonic_ms: monotonic_ms.max(0.0) as u64,
        },
    )
    .map(|resolved| to_js(&resolved))
    .map_err(|error| JsValue::from_str(&error))
}

/// The natively-callable body of [`get_ai_action_proposal_from_llm_response`].
fn get_ai_action_proposal_from_llm_response_inner(
    player_id: u8,
    fingerprint: &str,
    thread_turn: Option<u32>,
    provider_label: &str,
    status: u16,
    response_body: &str,
    now: phase_llm::ClockReading,
) -> Result<serde_json::Value, String> {
    let reply = phase_llm::LlmReply {
        provider: phase_llm::LlmProvider::from_label(provider_label),
        status,
        body: response_body,
    };
    // What the provider reports having spent, whether or not the reply is
    // usable: a refused reply still consumed the prompt. Reported for
    // measurement; the thread memory reads its own copy from the reply.
    let usage = phase_llm::token_usage(reply.provider, response_body);
    with_installed_state_mut(|state| {
        engine::game::layers::flush_layers(state);
        let Some(semantic_owner) = ai_semantic_owner(state, PlayerId(player_id)) else {
            // No decision for this seat: refuse without touching the thread
            // memory, so no reply is recorded against another seat's decision.
            return llm_failure(&phase_llm::LlmError::StaleDecision, usage);
        };
        let admitted = admit_llm_reply(state, semantic_owner, fingerprint, reply);
        // The engine's verdict decides where the seat's message thread goes
        // next: on from this reply, dropped after a thread error or a stored
        // reply it refused, or left at its last answered turn.
        LLM_THREAD_MEMORY.with(|cell| {
            cell.borrow_mut().record_reply(
                semantic_owner,
                thread_turn.map(phase_llm::ThreadTurnId),
                reply,
                admitted.as_ref().map(|_| ()),
                now,
            )
        });
        match admitted {
            Ok(proposal) => serde_json::json!({
                "proposal": proposal.proposal,
                "reasoning": proposal.reasoning,
                "usage": usage,
            }),
            Err(error) => llm_failure(&error, usage),
        }
    })
}

/// An LLM reply the engine admitted, bound to an opaque proposal token.
struct AdmittedLlmReply {
    proposal: serde_json::Value,
    /// The model's reasoning: local diagnostic data bound to the same opaque
    /// token. The engine never reads it back.
    reasoning: Option<String>,
}

/// Admit `reply` as `semantic_owner`'s answer to the decision `fingerprint`
/// names, or say why it cannot be.
///
/// Mirrors `get_ai_action_proposal_from_scores`: the model's reply is an
/// untrusted hint, so a fresh contract is derived from the live state and the
/// selected action is admitted only if that contract contains it.
fn admit_llm_reply(
    state: &mut GameState,
    semantic_owner: PlayerId,
    fingerprint: &str,
    reply: phase_llm::LlmReply<'_>,
) -> Result<AdmittedLlmReply, phase_llm::LlmError> {
    let contract = phase_llm::llm_decision_contract(state, semantic_owner);
    // Status-aware: a non-2xx response is refused however its body parses,
    // so a gateway or proxy error cannot masquerade as a decision. The reply
    // is read against the options THIS contract issues, never against
    // whatever the provider claims it was offered.
    let selection = phase_llm::select_action_from_response(state, &contract, fingerprint, reply)?;
    // Same admission check `mint_ai_action_proposal` performs, inlined so the
    // reasoning can ride alongside the proposal in one payload.
    if !contract.contains_action(state, &selection.action) {
        return Err(phase_llm::LlmError::StaleDecision);
    }
    LLM_DECISION_MEMORY.with(|cell| {
        cell.borrow_mut()
            .record_decision(semantic_owner, &selection.action, state, &contract);
    });
    let actor = contract.authorized_actor;
    let token = issue_ai_proposal_token(contract).ok_or(phase_llm::LlmError::StaleDecision)?;
    Ok(AdmittedLlmReply {
        proposal: serde_json::json!({
            "token": token,
            "semanticOwner": semantic_owner.0,
            "actor": actor.0,
            "action": selection.action,
        }),
        reasoning: selection.reasoning,
    })
}

/// The tagged failure an LLM decision returns so the caller can both fall back
/// and tell the player why.
fn llm_failure(
    error: &phase_llm::LlmError,
    usage: Option<phase_llm::TokenUsage>,
) -> serde_json::Value {
    serde_json::json!({
        "proposal": serde_json::Value::Null,
        "error": error.to_string(),
        "errorKind": error,
        "usage": usage,
    })
}

/// Submit an action selected from an engine-issued AI proposal.
///
/// A stale or foreign proposal is a normal race outcome and is returned as a
/// tagged value. Rejected actions leave the proposal live for diagnostics or a
/// retry; only a successful apply invalidates the authority generation.
#[wasm_bindgen]
pub fn submit_ai_action_proposal(token: &str, actor: u8, action: JsValue) -> JsValue {
    let action: GameAction = match serde_wasm_bindgen::from_value(action) {
        Ok(action) => action,
        Err(_) => {
            return to_js(&AiProposalSubmission::Rejected {
                rejection: ActionRejection::new(ActionRejectionCode::InvalidAction),
            });
        }
    };
    to_js(&submit_ai_action_proposal_inner(
        token,
        PlayerId(actor),
        action,
    ))
}

/// The natively-callable body of [`submit_ai_action_proposal`]. A hosted ledger
/// observes an applied AI transition; AI actions are never takeback points.
fn submit_ai_action_proposal_inner(
    token: &str,
    actor: PlayerId,
    action: GameAction,
) -> AiProposalSubmission {
    let Some(proposal) = AI_PROPOSALS.with(|registry| registry.borrow().proposal(token).cloned())
    else {
        return AiProposalSubmission::Stale {
            reason: "unknown_or_invalidated_token",
        };
    };

    // Un-card (no CR entry): this bridge hosts the AI, so its clock stamps a
    // spoken saying at submission; the replay records the stamped action.
    let submitted_at_ms = engine::util::host_clock::epoch_ms();
    match with_installed_state_mut(|state| {
        let priority_owner = priority_window_holder(state)
            .is_some()
            .then_some(proposal.contract.semantic_owner);
        let application = apply_ai_action_proposal(
            state,
            &proposal.contract,
            actor,
            action.clone(),
            submitted_at_ms,
        );
        let settled = match &application {
            AiProposalApplication::AppliedStackPass { result }
            | AiProposalApplication::AppliedAction { result } => {
                with_hosted_takeback(|hosted| {
                    hosted.ledger.observe_transition(&result.events, state)
                });
                Some(SubmissionOutcome::Applied(&action))
            }
            AiProposalApplication::Rejected { .. } => Some(SubmissionOutcome::Rejected),
            AiProposalApplication::Stale => None,
        };
        if let Some(outcome) = settled {
            ai_session_for(state).settle_owed_steps(proposal.contract.semantic_owner, outcome);
        }
        (application, priority_owner)
    }) {
        Ok((AiProposalApplication::AppliedStackPass { result }, _)) => {
            record_verified_ai_priority_pass(
                actor,
                proposal.contract.semantic_owner,
                &result.events,
            );
            invalidate_ai_proposals();
            AiProposalSubmission::Applied {
                result: Box::new(result),
            }
        }
        Ok((AiProposalApplication::AppliedAction { result }, priority_owner)) => {
            record_owned_action(
                actor,
                priority_owner,
                action.stamped_by_host(submitted_at_ms),
                &result.events,
            );
            invalidate_ai_proposals();
            AiProposalSubmission::Applied {
                result: Box::new(result),
            }
        }
        Ok((AiProposalApplication::Stale, _)) => AiProposalSubmission::Stale {
            reason: "decision_changed_or_action_outside_issued_bounds",
        },
        Ok((AiProposalApplication::Rejected { rejection }, _)) => {
            AiProposalSubmission::Rejected { rejection }
        }
        Err(_) => AiProposalSubmission::Stale {
            reason: "state_unavailable",
        },
    }
}

// ── Takeback (GH #1507) ──────────────────────────────────────────────────────
//
// The browser P2P host's takeback votes, ruled by the engine's `TakebackLedger`.
// **Security contract** for every `actor` below, as for `submit_action`: it must
// be the transport-authenticated `PlayerId` of the caller, never UI or wire
// payload data. `ai_players` are the seats the host runs as AI.

/// `actor` asks to take back their own most recent action. Throws
/// `NOT_INITIALIZED` when no game is installed.
#[wasm_bindgen]
pub fn request_takeback_js(actor: u8, ai_players: Vec<u8>) -> Result<JsValue, JsValue> {
    request_takeback_inner(
        PlayerId(actor),
        ai_players.into_iter().map(PlayerId).collect(),
    )
    .map(|reply| to_js(&reply))
    .map_err(|error| JsValue::from_str(&error))
}

/// `actor` approves or declines the open takeback vote.
#[wasm_bindgen]
pub fn respond_takeback_js(
    actor: u8,
    approve: bool,
    ai_players: Vec<u8>,
) -> Result<JsValue, JsValue> {
    respond_takeback_inner(
        PlayerId(actor),
        approve,
        ai_players.into_iter().map(PlayerId).collect(),
    )
    .map(|reply| to_js(&reply))
    .map_err(|error| JsValue::from_str(&error))
}

/// `actor` withdraws their own open takeback request.
#[wasm_bindgen]
pub fn cancel_takeback_js(actor: u8) -> Result<JsValue, JsValue> {
    cancel_takeback_inner(PlayerId(actor))
        .map(|reply| to_js(&reply))
        .map_err(|error| JsValue::from_str(&error))
}

/// The open takeback vote, or `null`, for replay to a reconnecting guest.
#[wasm_bindgen]
pub fn pending_takeback_js() -> JsValue {
    to_js(&pending_takeback_inner())
}

fn request_takeback_inner(
    actor: PlayerId,
    ai_seats: Vec<PlayerId>,
) -> Result<TakebackReply, String> {
    with_installed_state_mut(|state| {
        with_hosted_takeback(|hosted| {
            hosted.ai_seats = ai_seats;
            // The browser ledger has no turn ring, so a request is always `LastAction`.
            match hosted
                .ledger
                .request(state, actor, RewindTarget::LastAction, &hosted.ai_seats)
            {
                Ok(TakebackOutcome::Pending) => {
                    // A token minted before the vote must not apply during it.
                    invalidate_ai_proposals();
                    TakebackReply::Requested(
                        hosted
                            .ledger
                            .pending_vote(state, &hosted.ai_seats)
                            .expect("a pending request leaves its vote open"),
                    )
                }
                Ok(TakebackOutcome::Resolved(resolution)) => {
                    TakebackReply::Resolved(conclude_takeback(state, resolution, None))
                }
                Err(reason) => TakebackReply::Rejected { reason },
            }
        })
        .unwrap_or_else(not_hosting_takeback)
    })
}

fn respond_takeback_inner(
    actor: PlayerId,
    approve: bool,
    ai_seats: Vec<PlayerId>,
) -> Result<TakebackReply, String> {
    with_installed_state_mut(|state| {
        with_hosted_takeback(|hosted| {
            hosted.ai_seats = ai_seats;
            match hosted
                .ledger
                .respond(state, actor, approve, &hosted.ai_seats)
            {
                Ok(TakebackOutcome::Pending) => TakebackReply::Recorded,
                Ok(TakebackOutcome::Resolved(resolution)) => {
                    TakebackReply::Resolved(conclude_takeback(state, resolution, Some(actor)))
                }
                Err(reason) => TakebackReply::Rejected { reason },
            }
        })
        .unwrap_or_else(not_hosting_takeback)
    })
}

fn cancel_takeback_inner(actor: PlayerId) -> Result<TakebackReply, String> {
    with_installed_state(|_| {
        with_hosted_takeback(|hosted| match hosted.ledger.cancel(actor) {
            Ok(()) => TakebackReply::Resolved(TakebackNotice {
                resolution: TakebackResolution::Cancelled,
                resolved_by: Some(actor),
            }),
            Err(reason) => TakebackReply::Rejected { reason },
        })
        .unwrap_or_else(not_hosting_takeback)
    })
}

fn pending_takeback_inner() -> Option<TakebackVote> {
    with_installed_state(|state| {
        with_hosted_takeback(|hosted| hosted.ledger.pending_vote(state, &hosted.ai_seats))
    })
    .ok()
    .flatten()
    .flatten()
}

fn not_hosting_takeback() -> TakebackReply {
    TakebackReply::Rejected {
        reason: TAKEBACK_NOT_HOSTED.to_string(),
    }
}

/// The seat-setup deck resolver for local + P2P games (the single
/// `DeckChoice::Random` site on this transport). Carries the lobby's format so
/// a Random AI seat draws from the format-legal pool — Star draws the four
/// mono-colour starters, never Azorius. Owned `Copy` format, no lifetime.
struct WasmDeckResolver {
    format: GameFormat,
}

impl DeckResolver for WasmDeckResolver {
    fn resolve(&self, choice: &DeckChoice) -> Result<PlayerDeckList, String> {
        let deck_data = match choice {
            DeckChoice::Random => starter_decks::random_starter_deck_for_format(self.format),
            DeckChoice::Named(name) => starter_decks::find_starter_deck(name)
                .ok_or_else(|| format!("Starter deck not found: {name}"))?,
            DeckChoice::DeckList(deck) => deck.as_ref().clone(),
        };
        // Stay at the name-only layer — `wasm.initialize_game` re-resolves
        // against `CARD_DB` when the game actually starts, so resolving
        // here would be wasted work and would force a name-vs-resolved
        // shape coercion at every JS boundary. Every field, the declared
        // bracket tier, the combo-barometer answer and the printings sidecar
        // included, is carried by the engine's conversion.
        Ok(PlayerDeckList::from(deck_data))
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SeatMutationResult {
    state: SeatState,
    delta: seat_reducer::types::SeatDelta,
}

/// Apply a seat mutation to a seat state, using the TLS card database for deck
/// resolution. Both arguments are JSON strings; returns `{ state, delta }` on
/// success, or the reason string on failure. The `#[wasm_bindgen]` wrapper is
/// a JsValue conversion over this function, so native tests exercise the same
/// production path.
fn apply_seat_mutation_inner(
    state_json: &str,
    mutation_json: &str,
) -> Result<SeatMutationResult, String> {
    let mut state =
        decode_persisted_seat_state(state_json).map_err(|e| format!("Invalid SeatState: {e}"))?;
    let mut mutation: SeatMutation =
        serde_json::from_str(mutation_json).map_err(|e| format!("Invalid SeatMutation: {e}"))?;
    if let SeatMutation::SetKind {
        kind:
            seat_reducer::types::SeatKind::Ai {
                deck: DeckChoice::DeckList(deck),
                ..
            },
        ..
    } = &mut mutation
    {
        validate_deck_printings_bounds("mutation.kind.ai.deck.printings", &deck.printings)?;
        admit_validated_deck_printings(&mut deck.printings);
    }

    let resolver = WasmDeckResolver {
        format: state.format.format,
    };
    let ctx = ReducerCtx {
        platform: Platform::Wasm,
        deck_resolver: &resolver,
    };

    let delta = seat_reducer::apply(&mut state, mutation, &ctx).map_err(|e| format!("{e:?}"))?;
    Ok(SeatMutationResult { state, delta })
}

/// Apply a seat mutation to a seat state, using the TLS card database for deck
/// resolution. Both arguments are JSON strings; returns `{ state, delta }` as
/// a JS object on success, or a JS error string on failure.
#[wasm_bindgen]
pub fn apply_seat_mutation(state_json: &str, mutation_json: &str) -> Result<JsValue, JsValue> {
    match apply_seat_mutation_inner(state_json, mutation_json) {
        Ok(result) => Ok(to_js(&result)),
        Err(reason) => Err(JsValue::from_str(&reason)),
    }
}

#[cfg(test)]
mod star_starter_pool_tests {
    use std::collections::BTreeMap;

    use super::*;
    use engine::game::deck_validation::validate_player_deck_for_format;
    use seat_reducer::types::SeatKind;

    /// A color-faithful starter database: every starter card name resolves
    /// with its true color — spells via a one-shard mana cost, basics via
    /// their subtype. Colors derive from the starters' own indices (0..4 =
    /// R/W/U/G monos) plus the four Azorius-only names' true colors; a
    /// reach-guard fails the build if a starter edit adds an uncovered name.
    /// Honest here because these rows discriminate the DRAW FILTER, not
    /// color derivation (P1 owns derivation on real cards); the server's
    /// real-fixture row anchors the pool contents.
    fn color_faithful_starter_db() -> CardDatabase {
        let mut colors: BTreeMap<&str, &str> = BTreeMap::new();
        for (index, color) in ["Red", "White", "Blue", "Green"].iter().enumerate() {
            for (name, _) in starter_decks::STARTER_DECKS[index].main_deck {
                colors.insert(name, color);
            }
        }
        for (name, color) in [
            ("Suntail Hawk", "White"),
            ("Serra Angel", "White"),
            ("Favorable Winds", "Blue"),
            ("Warden of Evos Isle", "Blue"),
        ] {
            colors.insert(name, color);
        }
        for deck in starter_decks::STARTER_DECKS {
            for (name, _) in deck.main_deck {
                assert!(
                    colors.contains_key(name),
                    "the color table must cover every starter name, missing {name}"
                );
            }
        }
        let entries: serde_json::Map<String, serde_json::Value> = colors
            .into_iter()
            .map(|(name, color)| {
                let is_basic =
                    matches!(name, "Plains" | "Island" | "Swamp" | "Mountain" | "Forest");
                let (mana_cost, card_type) = if is_basic {
                    (
                        serde_json::json!({ "type": "NoCost" }),
                        serde_json::json!({
                            "supertypes": ["Basic"],
                            "core_types": ["Land"],
                            "subtypes": [name],
                        }),
                    )
                } else {
                    (
                        serde_json::json!({ "type": "Cost", "shards": [color], "generic": 0 }),
                        serde_json::json!({
                            "supertypes": [],
                            "core_types": ["Creature"],
                            "subtypes": [],
                        }),
                    )
                };
                (
                    name.to_lowercase(),
                    serde_json::json!({
                        "name": name,
                        "mana_cost": mana_cost,
                        "card_type": card_type,
                        "power": null,
                        "toughness": null,
                        "loyalty": null,
                        "defense": null,
                        "oracle_text": null,
                        "abilities": [],
                        "triggers": [],
                        "static_abilities": [],
                        "replacements": [],
                        "keywords": [],
                        "legalities": {}
                    }),
                )
            })
            .collect();
        CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
            .expect("fixture database parses")
    }

    fn star_lobby() -> SeatState {
        SeatState {
            seats: vec![
                SeatKind::HostHuman,
                SeatKind::WaitingHuman,
                SeatKind::WaitingHuman,
                SeatKind::WaitingHuman,
                SeatKind::WaitingHuman,
            ],
            tokens: vec![
                "host-token".to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
            format: FormatConfig::star(),
            game_started: false,
        }
    }

    fn set_ai_random(seat_index: u8) -> SeatMutation {
        SeatMutation::SetKind {
            seat_index,
            kind: SeatKind::Ai {
                difficulty: AiDifficulty::Easy,
                deck: DeckChoice::Random,
            },
            expected_kind: None,
        }
    }

    fn assert_star_legal(db: &CardDatabase, deck: &PlayerDeckList) {
        validate_player_deck_for_format(
            db,
            deck.clone(),
            &[],
            &FormatConfig::star(),
            Some(MatchType::Bo1),
            5,
        )
        .expect("a Star Random draw must validate Star-legal");
    }

    /// Production entry: seating a Random AI in a Star lobby through the
    /// JSON boundary resolves a Star-legal mono deck — one of the four
    /// monos by full list, never Azorius.
    #[test]
    fn star_random_ai_seat_draws_a_legal_mono_deck() {
        let db = color_faithful_starter_db();
        let state_json = serde_json::to_string(&star_lobby()).expect("lobby json");
        let mutation_json = serde_json::to_string(&set_ai_random(1)).expect("mutation json");
        let result =
            apply_seat_mutation_inner(&state_json, &mutation_json).expect("the seat seats");
        assert!(
            matches!(&result.state.seats[1], SeatKind::Ai { .. }),
            "seat 1 must be an AI seat, got {:?}",
            result.state.seats[1]
        );
        // The seat keeps the submitted `Random` choice; the resolved deck
        // rides the delta's `new_ai` record.
        let [(seat_index, _, resolved)] = result.delta.new_ai.as_slice() else {
            panic!(
                "one Random seat must resolve exactly one deck, got {:?}",
                result.delta.new_ai.len()
            );
        };
        assert_eq!(*seat_index, 1);
        assert_star_legal(&db, resolved);
        let monos: Vec<Vec<String>> = starter_decks::STARTER_DECKS[0..4]
            .iter()
            .map(|deck| {
                deck.main_deck
                    .iter()
                    .flat_map(|(name, count)| {
                        std::iter::repeat_n(name.to_string(), *count as usize)
                    })
                    .collect()
            })
            .collect();
        assert!(
            monos.contains(&resolved.main_deck),
            "a Star draw must be one of the four monos"
        );
    }

    /// Direct resolver volume: 200 Star draws all validate Star-legal, none
    /// is Azorius, and every mono appears (the filter narrows the pool, it
    /// does not collapse it to one deck). An unfiltered draw yields Azorius
    /// within 200 with probability ~1, so this is revert-failing.
    #[test]
    fn star_resolver_draw_volume_stays_mono_and_covers_all_four() {
        let db = color_faithful_starter_db();
        let resolver = WasmDeckResolver {
            format: GameFormat::Star,
        };
        let azorius: Vec<String> = starter_decks::STARTER_DECKS[4]
            .main_deck
            .iter()
            .flat_map(|(name, count)| std::iter::repeat_n(name.to_string(), *count as usize))
            .collect();
        let mut seen = [false; 4];
        for _ in 0..200 {
            let resolved = resolver
                .resolve(&DeckChoice::Random)
                .expect("Random resolves");
            assert_star_legal(&db, &resolved);
            assert_ne!(
                resolved.main_deck, azorius,
                "a Star draw must never be Azorius Flyers"
            );
            let index = starter_decks::STARTER_DECKS[0..4]
                .iter()
                .position(|deck| {
                    deck.main_deck
                        .iter()
                        .flat_map(|(name, count)| {
                            std::iter::repeat_n(name.to_string(), *count as usize)
                        })
                        .collect::<Vec<_>>()
                        == resolved.main_deck
                })
                .expect("a Star draw must be one of the four monos");
            seen[index] = true;
        }
        assert_eq!(
            seen, [true; 4],
            "200 Star draws must cover all four monos (p(all-miss) ~ 0)"
        );
    }

    /// The Star arm only filters Random: a Named starter resolves to exactly
    /// that starter (Azorius included — downstream validation owns legality),
    /// and an explicit list passes through byte-identical.
    #[test]
    fn star_resolver_leaves_named_and_list_choices_untouched() {
        let resolver = WasmDeckResolver {
            format: GameFormat::Star,
        };
        let named = resolver
            .resolve(&DeckChoice::Named("Azorius Flyers".to_string()))
            .expect("a named starter resolves");
        let azorius = starter_decks::find_starter_deck("Azorius Flyers").expect("Azorius exists");
        assert_eq!(named.main_deck, azorius.main_deck);

        let list = PlayerDeckList {
            main_deck: vec!["Mountain".to_string(); 60],
            ..Default::default()
        };
        let resolved = resolver
            .resolve(&DeckChoice::DeckList(Box::new(
                engine::starter_decks::DeckData {
                    main_deck: list.main_deck.clone(),
                    ..Default::default()
                },
            )))
            .expect("a list passes through");
        assert_eq!(resolved.main_deck, list.main_deck);
    }

    /// Structural pin on the pool the filter assumes: five starters with
    /// Azorius present elsewhere — and a non-Star Random draw still resolves
    /// a 60-card list through the same resolver.
    #[test]
    fn non_star_pool_structural_pin() {
        assert_eq!(starter_decks::STARTER_DECKS.len(), 5);
        assert!(
            starter_decks::STARTER_DECKS
                .iter()
                .any(|deck| deck.name == "Azorius Flyers"),
            "Azorius Flyers must remain in the non-Star pool"
        );
        let resolver = WasmDeckResolver {
            format: GameFormat::Standard,
        };
        let resolved = resolver
            .resolve(&DeckChoice::Random)
            .expect("non-Star Random resolves");
        assert_eq!(resolved.main_deck.len(), 60);
    }

    /// The resolver honors unknown names honestly: the pre-existing error
    /// for an unresolvable name survives the format field.
    #[test]
    fn unknown_starter_name_still_errors() {
        let resolver = WasmDeckResolver {
            format: GameFormat::Star,
        };
        let reason = resolver
            .resolve(&DeckChoice::Named("No Such Deck".to_string()))
            .expect_err("an unknown name must still fail");
        assert!(
            reason.contains("Starter deck not found"),
            "unexpected reason: {reason}"
        );
    }
}

/// Project an authoritative seat view from Rust so frontend transports do not
/// need to understand format topology details.
#[wasm_bindgen]
pub fn project_seat_view(state_json: &str) -> Result<JsValue, JsValue> {
    let state = decode_persisted_seat_state(state_json)
        .map_err(|e| JsValue::from_str(&format!("Invalid SeatState: {e}")))?;
    Ok(to_js(&state.to_view()))
}

#[cfg(test)]
mod deck_signals_tests {
    use super::*;
    use engine::analysis::deck_signals::DeckSignalKind;

    fn db_with_counterspell() -> CardDatabase {
        CardDatabase::from_json_str(
            r#"{
                "counterspell": {
                    "name": "Counterspell",
                    "mana_cost": { "type": "Cost", "shards": ["Blue", "Blue"], "generic": 0 },
                    "card_type": { "supertypes": [], "core_types": ["Instant"], "subtypes": [] },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": "Counter target spell.",
                    "abilities": [{
                        "kind": "Spell",
                        "effect": {
                            "type": "Counter",
                            "target": { "type": "StackSpell" }
                        },
                        "cost": null,
                        "sub_ability": null,
                        "duration": null,
                        "description": "Counter target spell.",
                        "target_prompt": null,
                        "condition": null,
                        "optional_targeting": false,
                        "optional": false,
                        "forward_result": false
                    }],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": []
                }
            }"#,
        )
        .expect("counterspell database parses")
    }

    #[test]
    fn deck_signals_inner_returns_none_with_no_db() {
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
        let deck = PlayerDeckList {
            commander: vec!["Counterspell".into()],
            ..Default::default()
        };

        assert!(deck_signals_inner(&deck).is_none());
    }

    #[test]
    fn deck_signals_inner_counts_a_counterspell() {
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(db_with_counterspell()));
        });
        let deck = PlayerDeckList {
            commander: vec!["Counterspell".into()],
            ..Default::default()
        };

        let signals = deck_signals_inner(&deck).expect("signals present");

        assert_eq!(signals.readings[&DeckSignalKind::Counterspells].count, 1);
        assert_eq!(
            signals.readings[&DeckSignalKind::Counterspells].contributing,
            ["Counterspell"]
        );
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
    }
}

#[cfg(test)]
mod bracket_estimate_tests {
    use super::*;
    use std::collections::BTreeSet;

    use engine::database::{
        BracketLists, CardDatabase, ComboCoverage, ComboEntry, ComboFilterCounts, ComboOmission,
        ComboOutcome, ComboPiece, ComboPieceZone, ComboProvenance, ComboRelevance, ComboResource,
        ComboSetup, ComboTableDoc,
    };
    use engine::game::bracket_estimate::{BracketAxis, CommanderBracketTier, DeclarationVerdict};
    use engine::game::deck_loading::PlayerDeckList;

    fn db_with_one_game_changer() -> CardDatabase {
        CardDatabase::from_json_str(
            r#"{
                "smothering tithe": {
                    "name": "Smothering Tithe",
                    "mana_cost": { "type": "NoCost" },
                    "card_type": { "supertypes": [], "core_types": ["Enchantment"], "subtypes": [] },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": [],
                    "bracket_signals": {
                        "game_changer": true,
                        "mass_land_denial": false,
                        "extra_turn": false,
                        "efficient_tutor": false
                    }
                }
            }"#,
        )
        .unwrap()
        .with_bracket_lists(BracketLists::from_json_str(r#"{"version":"t"}"#).unwrap())
    }

    fn reset_bracket_thread_locals() {
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
        COMBO_TABLE.with(|cell| *cell.borrow_mut() = None);
    }

    fn one_row_combo_table_json() -> String {
        let piece = |name: &str| ComboPiece {
            key: name.to_lowercase(),
            display: name.to_owned(),
            zone: ComboPieceZone::Anywhere,
        };
        serde_json::to_string(&ComboTableDoc {
            provenance: ComboProvenance {
                snapshot_date: "2026-09-27".to_owned(),
                table_version: "wasm-test-v1".to_owned(),
                attribution: "Commander Spellbook test fixture".to_owned(),
                card_pool_version: "wasm-test-pool".to_owned(),
                filtered: ComboFilterCounts {
                    kept: 1,
                    ..ComboFilterCounts::default()
                },
                omitted: vec![
                    ComboOmission::PrerequisiteText,
                    ComboOmission::ResultText,
                    ComboOmission::UnmodeledResultClasses,
                ],
            },
            entries: vec![ComboEntry {
                pieces: [piece("Devoted Druid"), piece("Vizier of Remedies")],
                relevance: ComboRelevance::Standalone,
                setup: ComboSetup::AsPrinted,
                mana_value_needed: 2,
                assemble_cost: 6,
                popularity: 1,
                outcomes: BTreeSet::from([ComboOutcome::Unbounded(ComboResource::Mana)]),
                axes: BTreeSet::new(),
            }],
        })
        .expect("combo table fixture serializes")
    }

    fn combo_request() -> BracketEstimateRequest {
        BracketEstimateRequest {
            deck: PlayerDeckList {
                commander: vec!["Test Commander".into()],
                main_deck: vec!["Devoted Druid".into(), "Vizier of Remedies".into()],
                ..Default::default()
            },
            declared_tier: None,
        }
    }

    #[test]
    fn estimate_bracket_inner_returns_b3_for_one_game_changer() {
        reset_bracket_thread_locals();
        let db = db_with_one_game_changer();
        CARD_DB.with(|c| *c.borrow_mut() = Some(std::sync::Arc::new(db)));

        let deck = PlayerDeckList {
            commander: vec!["Atraxa, Praetors' Voice".into()],
            main_deck: vec!["Smothering Tithe".into(), "Forest".into()],
            sideboard: vec![],
            ..Default::default()
        };
        let request = BracketEstimateRequest {
            deck,
            declared_tier: None,
        };
        let result = estimate_bracket_inner(&request);
        let est = result.expect("estimate present");
        assert_eq!(est.tier, CommanderBracketTier::Upgraded);

        // Reset to avoid leaking state to other tests in this module.
        reset_bracket_thread_locals();
    }

    #[test]
    fn estimate_bracket_inner_returns_none_with_no_db() {
        reset_bracket_thread_locals();
        let deck = PlayerDeckList {
            commander: vec!["Cmdr".into()],
            main_deck: vec!["Forest".into()],
            sideboard: vec![],
            ..Default::default()
        };
        let request = BracketEstimateRequest {
            deck,
            declared_tier: None,
        };
        assert!(estimate_bracket_inner(&request).is_none());
    }

    #[test]
    fn estimate_bracket_inner_reconciles_declared_tier() {
        reset_bracket_thread_locals();
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(db_with_one_game_changer()))
        });
        let request = BracketEstimateRequest {
            deck: PlayerDeckList {
                commander: vec!["Atraxa, Praetors' Voice".into()],
                main_deck: vec!["Smothering Tithe".into()],
                ..Default::default()
            },
            declared_tier: Some(CommanderBracketTier::Core),
        };

        let estimate = estimate_bracket_inner(&request).expect("estimate present");
        assert_eq!(
            estimate.declaration,
            Some(DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Upgraded,
                raised_by: vec![BracketAxis::GameChangers],
                raised_by_combo_floor: None,
            })
        );

        reset_bracket_thread_locals();
    }

    #[test]
    fn estimate_bracket_inner_reports_unmeasured_without_a_combo_table() {
        reset_bracket_thread_locals();
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(db_with_one_game_changer()))
        });

        let estimate = estimate_bracket_inner(&combo_request()).expect("estimate present");
        assert_eq!(estimate.combo_coverage, ComboCoverage::Unmeasured);

        reset_bracket_thread_locals();
    }

    #[test]
    fn load_combo_table_makes_estimate_bracket_inner_measured() {
        reset_bracket_thread_locals();
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(db_with_one_game_changer()))
        });

        let count = load_combo_table(&one_row_combo_table_json()).expect("combo table loads");
        assert_eq!(count, 1);
        let estimate = estimate_bracket_inner(&combo_request()).expect("estimate present");
        assert_eq!(estimate.combo_coverage, ComboCoverage::Measured);
        assert_eq!(estimate.combos.len(), 1);

        reset_bracket_thread_locals();
    }

    #[test]
    fn resolve_player_deck_list_uses_the_loaded_combo_table() {
        reset_bracket_thread_locals();
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(db_with_one_game_changer()))
        });
        let list = combo_request().deck;

        let unmeasured = CARD_DB.with(|cell| {
            let db = cell.borrow();
            let db = db.as_ref().expect("card database loaded");
            with_combo_table(|combos| resolve_player_deck_list(db, combos, &list))
        });
        assert_eq!(
            unmeasured.estimated_bracket_tier,
            Some(CommanderBracketTier::Core)
        );

        load_combo_table(&one_row_combo_table_json()).expect("combo table loads");
        let measured = CARD_DB.with(|cell| {
            let db = cell.borrow();
            let db = db.as_ref().expect("card database loaded");
            with_combo_table(|combos| resolve_player_deck_list(db, combos, &list))
        });
        assert_eq!(
            measured.estimated_bracket_tier,
            Some(CommanderBracketTier::Optimized)
        );

        reset_bracket_thread_locals();
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use engine::game::object_reads::Reader;
    use std::sync::Arc;

    use engine::game::deck_loading::create_object_from_card_face;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ChoiceType, ChosenAttribute,
        ContinuousModification, Duration, Effect, QuantityExpr, QuantityRef, ResolvedAbility,
        TargetFilter, TargetRef,
    };
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::counter::{CounterMatch, CounterType};
    use engine::types::game_state::{
        MulliganDecisionEntry, MulliganDecisionPhase, NamedChoiceSource, NamedChoiceSourceBinding,
        OpponentGuessOwner, OpponentGuessSource, PromptSourceBinding, StackEntry, StackEntryKind,
        WaitingFor,
    };
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::player::PlayerId;

    use engine::types::zones::Zone;

    fn deal_damage_to_any(amount: i32) -> Effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        }
    }

    fn proposal_outcome(token: &str, actor: PlayerId, action: &GameAction) -> serde_json::Value {
        serde_wasm_bindgen::from_value(submit_ai_action_proposal(token, actor.0, to_js(action)))
            .expect("proposal outcome must serialize")
    }

    #[test]
    fn initialize_game_returns_error_for_malformed_format_config_without_standard_fallback() {
        clear_game_state();
        let malformed_format_config = serde_wasm_bindgen::to_value(&serde_json::json!(42))
            .expect("malformed JSON value converts to a JS input");

        let result = initialize_game(
            JsValue::NULL,
            Some(42.0),
            malformed_format_config,
            JsValue::NULL,
            Some(2),
            None,
        );
        let error: serde_json::Value =
            serde_wasm_bindgen::from_value(result).expect("initializer error is a JS object");

        assert_eq!(error["error"], true);
        assert!(error["reasons"][0]
            .as_str()
            .expect("error reason is a string")
            .contains("Format config deserialization failed"));
        assert!(GAME_STATE.with(|cell| cell.replace(None).is_none()));
    }

    /// Installs a real engine state and returns the production finite decision
    /// domain for `semantic_owner`. Tests must never fabricate a contract: the
    /// contract is the authority that derives every bound from `WaitingFor`.
    fn issue_contract(state: GameState, semantic_owner: PlayerId) -> AiDecisionContract {
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(state)));
        with_state(|state| AiDecisionContract::issue(state, semantic_owner))
            .expect("test state must remain installed")
    }

    /// Registers a production-issued contract only after proving `action` is
    /// within its engine-issued bounds. This mirrors the public proposal
    /// endpoint's issuance path without hand-authoring candidate metadata.
    fn install_issued_candidate(
        state: GameState,
        semantic_owner: PlayerId,
        action: &GameAction,
    ) -> String {
        let contract = issue_contract(state, semantic_owner);
        assert!(
            with_state(|state| contract.contains_action(state, action))
                .expect("test state must remain installed"),
            "action must come from the engine-issued domain: {action:?}"
        );
        AI_PROPOSALS.with(|registry| registry.borrow_mut().insert(contract))
    }

    fn install_issued_contract(state: GameState, semantic_owner: PlayerId) -> AiDecisionContract {
        issue_contract(state, semantic_owner)
    }

    fn issue_public_proposal(state: GameState, player: PlayerId) -> serde_json::Value {
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(state)));
        serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", player.0)
                .expect("the production issuer must not throw"),
        )
        .expect("proposal must serialize")
    }

    fn submit_public_proposal(proposal: &serde_json::Value) -> GameAction {
        let token = proposal["token"].as_str().expect("opaque token");
        let actor = proposal["actor"].as_u64().expect("proposal actor") as u8;
        let action: GameAction = serde_json::from_value(proposal["action"].clone())
            .expect("proposal action must be a GameAction");
        let outcome = serde_wasm_bindgen::from_value::<serde_json::Value>(
            submit_ai_action_proposal(token, actor, to_js(&action)),
        )
        .expect("submission outcome must serialize");
        assert_eq!(
            outcome["status"], "applied",
            "production-issued {action:?} must cross the public action boundary"
        );
        action
    }

    /// Exercises the actual public capability path rather than registering a
    /// test-only contract. This is the boundary used by both the browser AI
    /// controller and worker-score rebinding.
    fn issue_and_submit_public_proposal(state: GameState, player: PlayerId) -> GameAction {
        let proposal = issue_public_proposal(state, player);
        let action = submit_public_proposal(&proposal);
        clear_game_state();
        action
    }

    fn load_disruptor_flute_database() {
        load_card_database(
            r#"{
                "disruptor flute": {
                    "name": "Disruptor Flute",
                    "mana_cost": { "type": "NoCost" },
                    "card_type": { "supertypes": [], "core_types": ["Artifact"], "subtypes": [] },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": "Flash\\nAs this artifact enters, choose a card name.",
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": []
                }
            }"#
            .as_bytes()
            .to_vec(),
        )
        .expect("Disruptor Flute fixture database must load");
    }

    fn disruptor_flute_card_name_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(880),
            PlayerId(0),
            "Disruptor Flute".to_string(),
            Zone::Battlefield,
        );
        state.waiting_for = WaitingFor::NamedChoice {
            player: PlayerId(0),
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            free_entry: None,
            decision_subject_id: None,
            choice_type: ChoiceType::card_name(),
            options: Vec::new(),
            source: None,
            persist_player: None,
        };
        state
    }

    fn fireball_final_target_state(pool: usize) -> (GameState, TargetRef) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first_target = scenario.add_creature(P1, "Fireball Target One", 3, 3).id();
        let final_target = scenario.add_creature(P1, "Fireball Target Two", 3, 3).id();
        let spell = scenario
            .add_spell_to_hand(P0, "Fireball", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            })
            .with_strive_cost(ManaCost::Cost {
                shards: Vec::new(),
                generic: 1,
            })
            .with_ability_definition(
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::DealDamage {
                        amount: QuantityExpr::Ref {
                            qty: QuantityRef::CostXPaid,
                        },
                        target: TargetFilter::Any,
                        damage_source: None,
                        excess: None,
                    },
                )
                .sub_ability(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::DealDamage {
                        amount: QuantityExpr::Ref {
                            qty: QuantityRef::CostXPaid,
                        },
                        target: TargetFilter::Any,
                        damage_source: None,
                        excess: None,
                    },
                )),
            )
            .id();
        scenario.with_mana_pool(
            P0,
            (0..pool)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()))
                .collect(),
        );

        let mut state = scenario.build().state().clone();
        engine::game::engine::apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: spell,
                card_id: CardId(spell.0),
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Fireball announcement must reach ChooseX");
        engine::game::engine::apply_as_current(&mut state, GameAction::ChooseX { value: 3 })
            .expect("Fireball X announcement must reach target selection");
        engine::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(first_target)),
            },
        )
        .expect("first Fireball target must leave the final target slot pending");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        (state, TargetRef::Object(final_target))
    }

    /// The contract is only useful if every member can cross the public
    /// proposal boundary. Reinstall the unchanged pre-decision state for each
    /// member because a successful submission invalidates its siblings.
    fn assert_every_issued_candidate_applies(state: &GameState, semantic_owner: PlayerId) {
        let contract = install_issued_contract(state.clone(), semantic_owner);
        assert!(
            !contract.candidates.is_empty(),
            "the real WaitingFor state must issue at least one candidate"
        );
        let actor = contract.authorized_actor;
        for candidate in contract.candidates {
            let token = install_issued_candidate(state.clone(), semantic_owner, &candidate.action);
            assert_eq!(
                proposal_outcome(&token, actor, &candidate.action)["status"],
                "applied",
                "every issued candidate must submit through the public boundary: {:?}",
                candidate.action
            );
        }
    }

    fn priority_state(player: PlayerId) -> GameState {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        state
    }

    fn install_planeswalker(
        state: &mut GameState,
        owner: PlayerId,
        loyalty: u32,
        abilities: Vec<AbilityDefinition>,
    ) -> ObjectId {
        let object_id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Proposal Walker".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&object_id).expect("created walker");
        object.card_types.core_types.push(CoreType::Planeswalker);
        object.set_loyalty(Some(loyalty));
        object
            .counters_mut(Reader::Outside)
            .insert(engine::types::counter::CounterType::Loyalty, loyalty);
        object.abilities = Arc::new(abilities);
        object_id
    }

    fn loyalty_ability(amount: i32, effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Activated, effect)
            .cost(AbilityCost::Loyalty { amount })
            .sorcery_speed()
    }

    fn minus_x_loyalty_ability(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Activated, effect)
            .cost(AbilityCost::RemoveCounter {
                count: engine::types::ability::REMOVE_COUNTER_COST_X,
                counter_type: CounterMatch::OfType(CounterType::Loyalty),
                target: None,
                selection: engine::types::ability::CounterCostSelection::SingleObject,
            })
            .sorcery_speed()
    }

    fn card_predicate_guess_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(910),
            PlayerId(0),
            "Predicate guess source".to_string(),
            Zone::Battlefield,
        );
        let context = engine::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source_id).expect("created source"),
        );
        let predicates = ChoiceType::land_or_nonland_card_predicate_options();
        state.waiting_for = WaitingFor::NamedChoice {
            player: PlayerId(1),
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            free_entry: None,
            decision_subject_id: None,
            choice_type: ChoiceType::CardPredicateGuess {
                options: predicates.clone(),
            },
            options: ChoiceType::card_predicate_labels(&predicates),
            source: Some(NamedChoiceSource::from_trigger_source(
                context,
                NamedChoiceSourceBinding::ResolutionContext,
            )),
            persist_player: None,
        };
        state
    }

    fn opponent_guess_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(911),
            PlayerId(1),
            "Opponent guess source".to_string(),
            Zone::Battlefield,
        );
        let context = engine::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source_id).expect("created source"),
        );
        state.waiting_for = WaitingFor::OpponentGuess {
            player: PlayerId(0),
            options: vec!["greater".to_string(), "not greater".to_string()],
            choice_type: ChoiceType::Labeled {
                options: vec!["greater".to_string(), "not greater".to_string()],
            },
            source: OpponentGuessSource {
                prompt: PromptSourceBinding::from_trigger_source(&context),
            },
            owner: Some(Box::new(OpponentGuessOwner {
                context,
                committed_choice: Some(ChosenAttribute::Number(7)),
            })),
            proposition_truth: Some(true),
        };
        state
    }

    #[test]
    fn restored_disruptor_flute_card_name_proposal_applies_after_rehydration() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_disruptor_flute_database();
        let json = serde_json::to_string(&disruptor_flute_card_name_state()).unwrap();

        restore_game_state(&json).expect("restore must rehydrate CardName metadata");
        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", PlayerId(0).0)
                .expect("public issuer must answer restored Flute prompt"),
        )
        .unwrap();
        assert!(matches!(
            serde_json::from_value::<GameAction>(proposal["action"].clone()),
            Ok(GameAction::ChooseOption { ref choice }) if choice == "Disruptor Flute"
        ));
        submit_public_proposal(&proposal);
        with_state(|state| assert!(matches!(state.waiting_for, WaitingFor::Priority { .. })))
            .expect("applied card-name choice must leave a live successor");
        clear_game_state();
    }

    #[test]
    fn resumed_disruptor_flute_card_name_proposal_applies_after_rehydration() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_disruptor_flute_database();
        let json = serde_json::to_string(&disruptor_flute_card_name_state()).unwrap();

        resume_multiplayer_host_state(&json).expect("resume must rehydrate CardName metadata");
        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", PlayerId(0).0)
                .expect("public issuer must answer resumed Flute prompt"),
        )
        .unwrap();
        assert!(matches!(
            serde_json::from_value::<GameAction>(proposal["action"].clone()),
            Ok(GameAction::ChooseOption { ref choice }) if choice == "Disruptor Flute"
        ));
        submit_public_proposal(&proposal);
        with_state(|state| assert!(matches!(state.waiting_for, WaitingFor::Priority { .. })))
            .expect("applied card-name choice must leave a live successor");
        assert!(is_multiplayer_mode());
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn public_fireball_final_target_filters_unpayable_surcharge_and_keeps_payable_sibling() {
        clear_game_state();
        // {X}{R} with X=3 costs four mana for one target. The final second
        // target adds the pinned Fireball/Strive-shaped {1} surcharge, so this
        // exact reducer transition is rejected from a four-mana pool.
        let (doomed_state, doomed_target) = fireball_final_target_state(4);
        let doomed_action = GameAction::ChooseTarget {
            target: Some(doomed_target.clone()),
        };
        let mut direct_doomed_state = doomed_state.clone();
        let error =
            engine::game::engine::apply_as_current(&mut direct_doomed_state, doomed_action.clone())
                .expect_err(
                    "reach guard: the final target must hit the unpayable payment boundary",
                );
        assert!(
            error.to_string().contains("Cannot pay mana cost"),
            "expected the production payment rejection, got {error}"
        );
        let doomed_contract = AiDecisionContract::issue(&doomed_state, P0);
        assert!(
            !doomed_contract.contains_action(&doomed_state, &doomed_action),
            "the unpayable final target must not enter the issued contract"
        );
        assert!(doomed_contract.contains_action(&doomed_state, &GameAction::CancelCast));
        assert!(
            !engine::ai_support::legal_actions(&doomed_state).contains(&doomed_action),
            "public legal actions must share the contract's filtered target domain"
        );
        GAME_STATE.with(|cell| cell.set(Some(doomed_state)));
        let doomed_proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", P0.0)
                .expect("public issuer must expose the issued cancellation"),
        )
        .expect("proposal must serialize");
        assert!(matches!(
            serde_json::from_value::<GameAction>(doomed_proposal["action"].clone()),
            Ok(GameAction::CancelCast)
        ));
        submit_public_proposal(&doomed_proposal);
        clear_game_state();

        let (payable_state, payable_target) = fireball_final_target_state(5);
        let payable_action = GameAction::ChooseTarget {
            target: Some(payable_target),
        };
        let payable_contract = AiDecisionContract::issue(&payable_state, P0);
        assert!(
            payable_contract.contains_action(&payable_state, &payable_action),
            "the same final target must remain issued once its target-dependent cost is payable"
        );
        assert!(engine::ai_support::legal_actions(&payable_state).contains(&payable_action));
        GAME_STATE.with(|cell| cell.set(Some(payable_state)));
        let payable_proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", P0.0)
                .expect("public issuer must retain the payable target"),
        )
        .expect("proposal must serialize");
        assert!(matches!(
            serde_json::from_value::<GameAction>(payable_proposal["action"].clone()),
            Ok(GameAction::ChooseTarget { target: Some(_) })
        ));
        submit_public_proposal(&payable_proposal);
        clear_game_state();
    }

    #[test]
    fn proposal_boundary_rejects_changed_x_target_and_payment_arguments() {
        let player = PlayerId(0);
        let mut x_state = priority_state(player);
        let x_walker = install_planeswalker(
            &mut x_state,
            player,
            3,
            vec![minus_x_loyalty_ability(Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid,
                },
                player: TargetFilter::Controller,
            })],
        );
        engine::game::engine::apply_as_current(
            &mut x_state,
            GameAction::ActivateAbility {
                source_id: x_walker,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("real [-X] activation must issue an X prompt");
        let x_contract = install_issued_contract(x_state.clone(), player);
        assert_eq!(
            x_contract
                .candidates
                .iter()
                .filter(|candidate| matches!(candidate.action, GameAction::ChooseX { .. }))
                .count(),
            4,
            "the real X prompt must expose its inclusive [0, 3] domain"
        );
        assert_every_issued_candidate_applies(&x_state, player);
        let issued_x = GameAction::ChooseX { value: 1 };
        let token = install_issued_candidate(x_state, player, &issued_x);
        let outcome = proposal_outcome(&token, player, &GameAction::ChooseX { value: 4 });
        assert_eq!(outcome["status"], "stale");
        assert_eq!(
            outcome["reason"],
            "decision_changed_or_action_outside_issued_bounds"
        );

        let mut target_state = priority_state(player);
        let target_walker = install_planeswalker(
            &mut target_state,
            player,
            3,
            vec![loyalty_ability(-1, deal_damage_to_any(1))],
        );
        engine::game::engine::apply_as_current(
            &mut target_state,
            GameAction::ActivateAbility {
                source_id: target_walker,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("real targeted loyalty activation must issue a target prompt");
        let target_contract = install_issued_contract(target_state.clone(), player);
        let issued_target = target_contract
            .candidates
            .iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::ChooseTarget {
                        target: Some(engine::types::ability::TargetRef::Player(PlayerId(1)))
                    }
                )
            })
            .expect("the target prompt must bind player 1 as an actual candidate")
            .action
            .clone();
        assert_every_issued_candidate_applies(&target_state, player);
        let token = install_issued_candidate(target_state, player, &issued_target);
        let outcome = proposal_outcome(
            &token,
            player,
            &GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(player)),
            },
        );
        assert_eq!(outcome["status"], "stale");
        assert_eq!(
            outcome["reason"],
            "decision_changed_or_action_outside_issued_bounds"
        );

        let mut payment_state = GameState::new_two_player(42);
        payment_state.players[0].energy = 3;
        let payment_ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::PayEnergy {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            ObjectId(800),
            player,
        );
        payment_state.stack.push_back(StackEntry {
            id: ObjectId(801),
            source_id: ObjectId(800),
            controller: player,
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(800),
                ability: Box::new(payment_ability),
            },
        });
        engine::game::stack::resolve_top(&mut payment_state, &mut Vec::new());
        let payment_contract = install_issued_contract(payment_state.clone(), player);
        let issued_payment = payment_contract
            .candidates
            .iter()
            .find(|candidate| matches!(candidate.action, GameAction::SubmitPayAmount { amount: 1 }))
            .expect("the real energy payment must expose amount 1")
            .action
            .clone();
        assert_every_issued_candidate_applies(&payment_state, player);
        let token = install_issued_candidate(payment_state, player, &issued_payment);
        let outcome = proposal_outcome(&token, player, &GameAction::SubmitPayAmount { amount: 4 });
        assert_eq!(outcome["status"], "stale");
        assert_eq!(
            outcome["reason"],
            "decision_changed_or_action_outside_issued_bounds"
        );
        clear_game_state();
    }

    #[test]
    fn proposal_boundary_rejects_wrong_actor_and_restore_invalidates_same_revision() {
        let player = PlayerId(0);
        let action = GameAction::PassPriority;
        let token = install_issued_candidate(priority_state(player), player, &action);
        assert_eq!(
            proposal_outcome(&token, PlayerId(1), &action)["status"],
            "stale"
        );

        load_minimal_test_card_database();
        set_multiplayer_mode(false);
        let seed_json = serde_json::to_string(&priority_state(player)).unwrap();
        let prepared = decode_and_rehydrate_restored_game_state(&seed_json, |state| {
            state.rehydrate_rng();
            Ok(())
        })
        .expect("prepared state decodes")
        .state;
        let token = install_issued_candidate(prepared, player, &action);
        let issued_revision = AI_PROPOSALS.with(|registry| {
            registry
                .borrow()
                .proposal(&token)
                .expect("issued token exists")
                .contract
                .state_revision
        });
        let state_json = export_game_state_json().expect("prepared live state exports");
        GAME_STATE.with(|cell| cell.take());
        restore_game_state(&state_json).expect("same-revision fresh restore succeeds");
        assert_eq!(
            with_state(|state| state.state_revision).expect("restored state exists"),
            issued_revision
        );
        assert_eq!(proposal_outcome(&token, player, &action)["status"], "stale");
        clear_game_state();
    }

    #[test]
    fn proposal_boundary_binds_semantic_owner_and_controlled_turn_actor() {
        let owner = PlayerId(1);
        let controller = PlayerId(0);
        let action = GameAction::PassPriority;
        let mut controlled = priority_state(owner);
        controlled.turn_decision_controller = Some(controller);
        controlled.priority_player = controller;
        let token = install_issued_candidate(controlled, owner, &action);

        // The authorized controller may act for the controlled semantic owner.
        assert_eq!(
            proposal_outcome(&token, controller, &action)["status"],
            "applied"
        );

        // A proposal binds its semantic slot even when the actor is allowed to
        // make decisions for another player: P0 cannot repurpose this token
        // for P0's own prompt.
        let mut controlled = priority_state(owner);
        controlled.turn_decision_controller = Some(controller);
        controlled.priority_player = controller;
        let token = install_issued_candidate(controlled, owner, &action);
        GAME_STATE.with(|cell| {
            let mut state = cell.take().expect("test state");
            state.waiting_for = WaitingFor::Priority { player: controller };
            cell.set(Some(state));
        });
        assert_eq!(
            proposal_outcome(&token, controller, &action)["status"],
            "stale"
        );

        // Authorization is also live state, not a property the original
        // submitter may retain after the turn-control mapping changes.
        let mut controlled = priority_state(owner);
        controlled.turn_decision_controller = Some(controller);
        controlled.priority_player = controller;
        let token = install_issued_candidate(controlled, owner, &action);
        GAME_STATE.with(|cell| {
            let mut state = cell.take().expect("test state");
            state.turn_decision_controller = Some(PlayerId(1));
            state.priority_player = PlayerId(1);
            cell.set(Some(state));
        });
        assert_eq!(
            proposal_outcome(&token, controller, &action)["status"],
            "stale",
            "an actor-remap race must invalidate the old controller's proposal"
        );
        clear_game_state();
    }

    #[test]
    fn simultaneous_mulligan_proposals_are_scoped_to_the_named_pending_owner() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![
                MulliganDecisionEntry {
                    free_reveals_taken: 0,
                    player: PlayerId(0),
                    mulligan_count: 0,
                    phase: MulliganDecisionPhase::Declare,
                },
                MulliganDecisionEntry {
                    free_reveals_taken: 0,
                    player: PlayerId(1),
                    mulligan_count: 0,
                    phase: MulliganDecisionPhase::Declare,
                },
            ],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        let keep = GameAction::MulliganDecision {
            choice: engine::types::actions::MulliganChoice::Keep,
        };

        let p0_token = install_issued_candidate(state.clone(), PlayerId(0), &keep);
        assert_eq!(
            proposal_outcome(&p0_token, PlayerId(1), &keep)["status"],
            "stale"
        );

        let p1_token = install_issued_candidate(state.clone(), PlayerId(1), &keep);
        assert!(
            AI_PROPOSALS.with(|registry| registry.borrow().proposal(&p1_token).is_some()),
            "each simultaneous decision keeps one independently-live proposal"
        );
        assert_eq!(
            proposal_outcome(&p0_token, PlayerId(0), &keep)["status"],
            "applied",
            "issuing a proposal for another simultaneous decision must not revoke this one"
        );

        let p1_token = install_issued_candidate(state, PlayerId(1), &keep);
        assert_eq!(
            proposal_outcome(&p1_token, PlayerId(1), &keep)["status"],
            "applied"
        );
        clear_game_state();
    }

    #[test]
    fn proposal_boundary_applies_an_issued_priority_candidate() {
        let player = PlayerId(0);
        let state = priority_state(player);
        let contract = install_issued_contract(state.clone(), player);
        assert!(
            !contract.candidates.is_empty(),
            "priority must issue a finite domain"
        );

        for candidate in contract.candidates {
            let token = install_issued_candidate(state.clone(), player, &candidate.action);
            assert_eq!(
                proposal_outcome(&token, player, &candidate.action)["status"],
                "applied"
            );
        }
        clear_game_state();
    }

    #[test]
    fn public_proposal_issuer_mints_a_submitable_priority_capability() {
        let player = PlayerId(0);
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(priority_state(player))));

        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", player.0)
                .expect("the production issuer must return a priority proposal"),
        )
        .expect("proposal must serialize");
        assert_eq!(proposal["semanticOwner"], player.0);
        assert_eq!(proposal["actor"], player.0);
        assert_eq!(proposal["action"]["type"], "PassPriority");
        let outcome =
            serde_wasm_bindgen::from_value::<serde_json::Value>(submit_ai_action_proposal(
                proposal["token"].as_str().expect("opaque token"),
                player.0,
                to_js(&proposal["action"]),
            ))
            .expect("submission outcome must serialize");
        assert_eq!(outcome["status"], "applied");
        clear_game_state();
    }

    #[test]
    fn tactical_proposal_issuer_mints_a_submitable_priority_capability() {
        let player = PlayerId(0);
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(priority_state(player))));

        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_tactical_action_proposal("VeryHard", player.0)
                .expect("the tactical issuer must return a priority proposal"),
        )
        .expect("tactical proposal must serialize");
        assert_eq!(proposal["semanticOwner"], player.0);
        assert_eq!(proposal["actor"], player.0);
        assert_eq!(proposal["action"]["type"], "PassPriority");
        let outcome =
            serde_wasm_bindgen::from_value::<serde_json::Value>(submit_ai_action_proposal(
                proposal["token"].as_str().expect("opaque token"),
                player.0,
                to_js(&proposal["action"]),
            ))
            .expect("submission outcome must serialize");
        assert_eq!(outcome["status"], "applied");
        clear_game_state();
    }

    #[test]
    fn public_proposal_issuer_submits_special_and_fallback_decision_families() {
        let player = PlayerId(0);

        // Tribute is a phase-ai special decision, not the generic planner.
        let mut tribute = GameState::new_two_player(42);
        tribute.active_player = player;
        let tribute_source = create_object(
            &mut tribute,
            CardId(900),
            PlayerId(1),
            "Tribute source".to_string(),
            Zone::Battlefield,
        );
        tribute.waiting_for = WaitingFor::TributeChoice {
            player,
            source_id: tribute_source,
            count: 1,
        };
        assert!(matches!(
            issue_and_submit_public_proposal(tribute, player),
            GameAction::DecideOptionalEffect { .. }
        ));

        // Search has its own hidden-zone chooser. The selection must be a
        // bounded engine candidate before it can reach the action boundary.
        let mut search = GameState::new_two_player(42);
        let card = create_object(
            &mut search,
            CardId(901),
            player,
            "Search card".to_string(),
            Zone::Library,
        );
        search.waiting_for = WaitingFor::SearchChoice {
            player,
            library_owner: None,
            cards: vec![card],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: Default::default(),
            ordering_hint: Default::default(),
            split: None,
        };
        assert!(matches!(
            issue_and_submit_public_proposal(search, player),
            GameAction::SelectCards { .. }
        ));

        // Combat bypasses the priority planner. Its deterministic empty-attack
        // fallback remains a real bounded declaration, never a fabricated pass.
        // Built with the shared builder so the prompt carries the same
        // engine-computed bounds (including the declarer-scoped list) as production.
        let mut combat = GameState::new_two_player(42);
        combat.phase = Phase::DeclareAttackers;
        combat.active_player = player;
        combat.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(&combat, player);
        assert!(matches!(
            issue_and_submit_public_proposal(combat, player),
            GameAction::DeclareAttackers { .. }
        ));
    }

    #[test]
    fn public_proposal_issuer_submits_random_card_predicate_guess() {
        let proposal = issue_public_proposal(card_predicate_guess_state(), PlayerId(1));
        assert_eq!(proposal["semanticOwner"], 1);
        assert!(matches!(
            serde_json::from_value::<GameAction>(proposal["action"].clone()),
            Ok(GameAction::ChooseOption { ref choice }) if choice == "Land" || choice == "Nonland"
        ));
        submit_public_proposal(&proposal);
        clear_game_state();
    }

    #[test]
    fn public_proposal_issuer_submits_opponent_guess() {
        let proposal = issue_public_proposal(opponent_guess_state(), PlayerId(0));
        assert_eq!(proposal["semanticOwner"], 0);
        assert!(matches!(
            serde_json::from_value::<GameAction>(proposal["action"].clone()),
            Ok(GameAction::ChooseOption { ref choice }) if choice == "greater" || choice == "not greater"
        ));
        submit_public_proposal(&proposal);
        clear_game_state();
    }

    #[test]
    fn empty_worker_scores_fall_back_to_an_authoritative_public_proposal() {
        let player = PlayerId(0);
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(priority_state(player))));

        // An empty worker result has no action payload that the caller could
        // dispatch. The adapter must obtain a fresh capability from the live
        // authority instead of fabricating a fallback GameAction in TypeScript.
        assert!(
            get_ai_action_proposal_from_scores("[]", "VeryHard", player.0, 7)
                .expect("empty score payload is valid")
                .is_null()
        );

        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", player.0)
                .expect("authoritative fallback proposal issues"),
        )
        .expect("proposal serializes");
        assert_eq!(proposal["action"]["type"], "PassPriority");
        submit_public_proposal(&proposal);
        clear_game_state();
    }

    #[test]
    fn public_proposals_do_not_survive_session_supersession_and_reissue_for_controlled_turns() {
        let owner = PlayerId(1);
        let controller = PlayerId(0);
        let mut controlled = priority_state(owner);
        controlled.turn_decision_controller = Some(controller);
        controlled.priority_player = controller;

        let proposal = issue_public_proposal(controlled.clone(), owner);
        assert_eq!(proposal["semanticOwner"], owner.0);
        assert_eq!(proposal["actor"], controller.0);

        // Replacing the live game is a new authority session even when the
        // replacement happens to serialize to the same revision and prompt.
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(controlled)));
        let old_action: GameAction =
            serde_json::from_value(proposal["action"].clone()).expect("old action serializes");
        assert_eq!(
            proposal_outcome(
                proposal["token"].as_str().expect("opaque token"),
                controller,
                &old_action,
            )["status"],
            "stale"
        );

        let reissued: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal("Medium", owner.0)
                .expect("the controlled decision reissues for its semantic owner"),
        )
        .expect("reissued proposal serializes");
        assert_eq!(reissued["semanticOwner"], owner.0);
        assert_eq!(reissued["actor"], controller.0);
        submit_public_proposal(&reissued);
        clear_game_state();
    }

    #[test]
    fn public_proposal_issuer_submits_planeswalker_target_continuation() {
        let player = PlayerId(0);
        let mut state = priority_state(player);
        let walker = install_planeswalker(
            &mut state,
            player,
            2,
            vec![loyalty_ability(-1, deal_damage_to_any(1))],
        );
        engine::game::engine::apply_as_current(
            &mut state,
            GameAction::ActivateAbility {
                source_id: walker,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("real loyalty activation must issue a target continuation");
        assert!(matches!(
            issue_and_submit_public_proposal(state, player),
            GameAction::ChooseTarget { .. }
        ));
    }

    #[test]
    fn score_only_workers_require_main_authority_rebinding_before_dispatch() {
        let player = PlayerId(0);
        clear_game_state();
        GAME_STATE.with(|cell| cell.set(Some(priority_state(player))));

        // A worker can return arbitrary serialized data, but a nonmember is
        // discarded before any capability is minted; it has no dispatch path.
        let foreign = serde_json::to_string(&vec![(GameAction::ChooseX { value: 99 }, 99.0)])
            .expect("score tuple serializes");
        assert!(
            get_ai_action_proposal_from_scores(&foreign, "VeryHard", player.0, 7)
                .expect("score rebind handles a foreign score")
                .is_null()
        );
        assert_eq!(
            proposal_outcome(
                "fabricated-worker-token",
                player,
                &GameAction::ChooseX { value: 99 }
            )["status"],
            "stale"
        );

        // The same score becomes actionable only after the live main engine
        // recognizes it as a current exact candidate and mints a new token.
        let valid = serde_json::to_string(&vec![(GameAction::PassPriority, 1.0)])
            .expect("score tuple serializes");
        let proposal: serde_json::Value = serde_wasm_bindgen::from_value(
            get_ai_action_proposal_from_scores(&valid, "VeryHard", player.0, 8)
                .expect("main authority rebind succeeds"),
        )
        .expect("proposal serializes");
        assert_eq!(proposal["semanticOwner"], player.0);
        assert_eq!(proposal["action"]["type"], "PassPriority");
        assert_eq!(
            serde_wasm_bindgen::from_value::<serde_json::Value>(submit_ai_action_proposal(
                proposal["token"].as_str().expect("opaque token"),
                player.0,
                to_js(&proposal["action"]),
            ))
            .expect("proposal result serializes")["status"],
            "applied"
        );
        clear_game_state();
    }

    #[test]
    fn planeswalker_proposals_apply_plus_and_targeted_minus_once_and_with_bounds() {
        let player = PlayerId(0);
        let mut state = priority_state(player);
        let walker = install_planeswalker(
            &mut state,
            player,
            3,
            vec![
                loyalty_ability(
                    1,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                ),
                loyalty_ability(-2, deal_damage_to_any(1)),
            ],
        );

        let initial_contract = install_issued_contract(state.clone(), player);
        let plus = initial_contract
            .candidates
            .iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::ActivateAbility { source_id, ability_index: 0, .. } if source_id == walker
                )
            })
            .expect("real issuer must offer the plus loyalty ability")
            .action
            .clone();
        let token = install_issued_candidate(state.clone(), player, &plus);
        assert_eq!(proposal_outcome(&token, player, &plus)["status"], "applied");

        // The action boundary must not re-offer either loyalty ability after
        // one was activated this turn (CR 606.3).
        let after_plus: GameState = serde_wasm_bindgen::from_value(get_game_state()).unwrap();
        assert!(!install_issued_contract(after_plus, player)
            .candidates
            .iter()
            .any(|candidate| matches!(candidate.action, GameAction::ActivateAbility { source_id, .. } if source_id == walker)));

        let mut minus_state = priority_state(player);
        let minus_walker = install_planeswalker(
            &mut minus_state,
            player,
            2,
            vec![loyalty_ability(-2, deal_damage_to_any(1))],
        );
        let minus_contract = install_issued_contract(minus_state.clone(), player);
        let minus = minus_contract
            .candidates
            .iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::ActivateAbility { source_id, ability_index: 0, .. } if source_id == minus_walker
                )
            })
            .expect("real issuer must offer the affordable targeted minus")
            .action
            .clone();
        let token = install_issued_candidate(minus_state, player, &minus);
        assert_eq!(
            proposal_outcome(&token, player, &minus)["status"],
            "applied"
        );
        let target_state: GameState = serde_wasm_bindgen::from_value(get_game_state()).unwrap();
        let target_contract = install_issued_contract(target_state.clone(), player);
        let target = target_contract
            .candidates
            .iter()
            .find(|candidate| matches!(candidate.action, GameAction::ChooseTarget { .. }))
            .expect("targeted loyalty ability must issue bounded target choices")
            .action
            .clone();
        let token = install_issued_candidate(target_state, player, &target);
        assert_eq!(
            proposal_outcome(&token, player, &target)["status"],
            "applied"
        );

        let mut insufficient = priority_state(player);
        let insufficient_walker = install_planeswalker(
            &mut insufficient,
            player,
            1,
            vec![loyalty_ability(
                -2,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )],
        );
        assert!(!install_issued_contract(insufficient, player)
            .candidates
            .iter()
            .any(|candidate| matches!(candidate.action, GameAction::ActivateAbility { source_id, .. } if source_id == insufficient_walker)));
        clear_game_state();
    }

    fn make_face(name: &str, oracle_id: &str, keyword: Keyword) -> CardFace {
        CardFace {
            name: name.to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            },
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            },
            power: Some(engine::types::ability::PtValue::Fixed(2)),
            toughness: Some(engine::types::ability::PtValue::Fixed(2)),
            keywords: vec![keyword],
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Spell,
                deal_damage_to_any(3),
            )],
            color_override: Some(vec![ManaColor::Green]),
            scryfall_oracle_id: Some(oracle_id.to_string()),
            ..Default::default()
        }
    }

    fn load_db_with_updated_face() {
        let json = serde_json::json!({
            "test card": {
                "name": "Test Card",
                "mana_cost": { "Cost": { "shards": ["Green"], "generic": 1 } },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": ["Bear"] },
                "power": { "type": "Fixed", "value": 2 },
                "toughness": { "type": "Fixed", "value": 2 },
                "loyalty": null,
                "defense": null,
                "oracle_text": null,
                "non_ability_text": null,
                "flavor_name": null,
                "keywords": ["Trample"],
                "abilities": [{
                    "kind": "Spell",
                    "effect": {
                        "type": "DealDamage",
                        "amount": { "type": "Fixed", "value": 4 },
                        "target": { "type": "Any" }
                    },
                    "cost": null,
                    "sub_ability": null,
                    "duration": null,
                    "description": null,
                    "target_prompt": null
                }],
                "triggers": [],
                "static_abilities": [],
                "replacements": [],
                "color_override": ["Green"],
                "scryfall_oracle_id": "oracle-1"
            }
        })
        .to_string();
        load_card_database(json.into_bytes()).unwrap();
    }

    fn legacy_ready_state_json() -> String {
        let state = legacy_ready_state();
        const EPOCH: u64 = 70_200;
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ResolveAllReady { epoch } if epoch == EPOCH
        ));
        assert!(state.auto_pass.is_empty());
        assert!(state
            .resolve_all_consent_run
            .as_ref()
            .is_some_and(|run| run.auto_pass_baseline.is_none()));
        serde_json::to_string(&state).expect("legacy Ready state serializes")
    }

    fn seed_replay_recording() {
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: FormatConfig::standard(),
                match_config: MatchConfig::default(),
                player_count: 2,
                first_player: Some(0),
                seed: 7,
                deck_data: None,
            })));
        });
        assert!(has_replay_recording());
    }

    #[test]
    fn restore_is_decode_only_until_explicit_stack_automation_resume() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let json = legacy_ready_state_json();

        restore_game_state(&json).expect("generic restore installs the snapshot");
        with_state(|state| {
            assert!(matches!(
                state.waiting_for,
                WaitingFor::ResolveAllReady { .. }
            ));
            assert_eq!(state.stack.len(), 1, "restore must not resolve an entry");
        })
        .expect("restored state remains installed");

        let presentation: RestoredStackAutomationPresentation = serde_wasm_bindgen::from_value(
            resume_restored_game_state().expect("explicit resume enters the engine seam"),
        )
        .expect("explicit resume presentation deserializes");
        assert_eq!(
            presentation.outcome,
            RestoredStackAutomationOutcome::Progressed
        );
        with_state(|state| assert!(state.stack.is_empty()))
            .expect("resumed state remains installed");
        clear_game_state();
    }

    #[test]
    fn explicit_resume_is_one_shot_and_revokes_proposals_on_progress() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let json = legacy_ready_state_json();
        restore_game_state(&json).expect("generic restore installs the snapshot");

        let cached_before = with_state(ai_session_for).expect("restored state seeds the AI cache");
        seed_replay_recording();

        let token = AI_PROPOSALS.with(|registry| {
            registry.borrow_mut().insert(AiDecisionContract {
                semantic_owner: PlayerId(0),
                authorized_actor: PlayerId(0),
                state_revision: 0,
                candidates: Vec::new(),
            })
        });
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_some()));
        let generation_before = AI_PROPOSALS.with(|registry| registry.borrow().generation);

        let first = resume_loaded_stack_automation(false).expect("resume progresses once");
        assert_eq!(first.outcome, RestoredStackAutomationOutcome::Progressed);
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_none()));
        assert_eq!(
            AI_PROPOSALS.with(|registry| registry.borrow().generation),
            generation_before.wrapping_add(1),
            "a progressed resume revokes proposal authority exactly once"
        );
        assert!(
            !has_replay_recording(),
            "a progressed resume drops the abandoned replay recording"
        );
        let cached_after = with_state(ai_session_for).expect("resumed state rebuilds the AI cache");
        assert!(
            !Arc::ptr_eq(&cached_before, &cached_after),
            "the resumed state must not retain its pre-resume AI session"
        );

        let second = resume_loaded_stack_automation(false).expect("second resume is harmless");
        assert_eq!(second.outcome, RestoredStackAutomationOutcome::Noop);
        assert_eq!(
            AI_PROPOSALS.with(|registry| registry.borrow().generation),
            generation_before.wrapping_add(1),
            "a no-op local resume must not reset authority again"
        );
        clear_game_state();
    }

    #[test]
    fn multiplayer_host_resume_returns_post_automation_presentation() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let json = legacy_ready_state_json();

        let presentation: RestoredStackAutomationPresentation = serde_wasm_bindgen::from_value(
            resume_multiplayer_host_state(&json).expect("host resume succeeds"),
        )
        .expect("host resume presentation deserializes");
        assert_eq!(
            presentation.outcome,
            RestoredStackAutomationOutcome::Progressed
        );
        assert!(is_multiplayer_mode());
        with_state(|state| assert!(state.stack.is_empty()))
            .expect("post-resume host state remains installed");
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn multiplayer_host_noop_resume_resets_each_live_authority_store_once() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let stale_state = GameState::new_two_player(17);
        let cached_before = AI_SESSION_CACHE.with(|cell| {
            let mut cache = cell.take();
            let session = cache.get_or_build(&stale_state);
            cell.set(cache);
            session
        });
        seed_replay_recording();
        let token = AI_PROPOSALS.with(|registry| {
            registry.borrow_mut().insert(AiDecisionContract {
                semantic_owner: PlayerId(0),
                authorized_actor: PlayerId(0),
                state_revision: 0,
                candidates: Vec::new(),
            })
        });
        let generation_before = AI_PROPOSALS.with(|registry| registry.borrow().generation);

        let ordinary = serde_json::to_string(&GameState::new_two_player(23))
            .expect("ordinary host state serializes");
        let presentation: RestoredStackAutomationPresentation = serde_wasm_bindgen::from_value(
            resume_multiplayer_host_state(&ordinary).expect("ordinary host resume succeeds"),
        )
        .expect("host no-op presentation deserializes");

        assert_eq!(presentation.outcome, RestoredStackAutomationOutcome::Noop);
        assert!(AI_PROPOSALS.with(|registry| registry.borrow().proposal(&token).is_none()));
        assert_eq!(
            AI_PROPOSALS.with(|registry| registry.borrow().generation),
            generation_before.wrapping_add(1),
            "a host identity change revokes proposals exactly once even without automation"
        );
        assert!(!has_replay_recording());
        let cached_after = with_state(ai_session_for).expect("host state rebuilds the AI cache");
        assert!(
            !Arc::ptr_eq(&cached_before, &cached_after),
            "a no-op host resume must not inherit a previous session cache"
        );
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn restore_rehydrates_saved_state_when_db_loaded() {
        load_db_with_updated_face();

        let mut state = GameState::new_two_player(42);
        let card = make_face("Test Card", "oracle-1", Keyword::Vigilance);
        let object_id = create_object_from_card_face(&mut state, &card, PlayerId(0));
        engine::game::zones::move_to_zone(
            &mut state,
            object_id,
            Zone::Battlefield,
            &mut Vec::new(),
        );
        let obj = state.objects.get_mut(&object_id).unwrap();
        obj.counters_mut(Reader::Outside)
            .insert(engine::types::CounterType::Plus1Plus1, 1);
        state.add_transient_continuous_effect(
            object_id,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: object_id },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Flying,
            }],
            None,
        );
        engine::game::layers::evaluate_layers(&mut state);
        engine::game::derived::derive_display_state(&mut state);

        let json = serde_json::to_string(&state).unwrap();
        restore_game_state(&json).unwrap();
        let restored: GameState = serde_wasm_bindgen::from_value(get_game_state()).unwrap();
        let obj = restored.objects.get(&object_id).unwrap();

        assert_eq!(obj.printed_ref.as_ref().unwrap().oracle_id, "oracle-1");
        assert!(obj.base_keywords.contains(&Keyword::Trample));
        assert!(obj.keywords.contains(&Keyword::Flying));
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&engine::types::CounterType::Plus1Plus1)
                .copied(),
            Some(1)
        );
    }

    #[test]
    fn multiplayer_mode_refuses_restore_game_state() {
        load_minimal_test_card_database();
        // Single-player baseline: restore succeeds.
        let state = GameState::new_two_player(7);
        let json = serde_json::to_string(&state).unwrap();
        set_multiplayer_mode(false);
        assert!(restore_game_state(&json).is_ok());

        // Toggle multiplayer on; restore must now refuse with a descriptive
        // error and not mutate the stored game state.
        set_multiplayer_mode(true);
        let err = restore_game_state(&json).expect_err("should refuse in multiplayer");
        let msg = err.as_string().unwrap_or_default();
        assert!(
            msg.contains("multiplayer"),
            "error should mention multiplayer; got: {msg}"
        );

        // Flag is observable via the getter and clears cleanly.
        assert!(is_multiplayer_mode());
        set_multiplayer_mode(false);
        assert!(!is_multiplayer_mode());
        assert!(restore_game_state(&json).is_ok());
    }

    #[test]
    fn resume_multiplayer_host_state_refuses_if_already_initialized() {
        // Must start from a clean slate — other tests may have populated the
        // thread-local state.
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        // Seed a game so `resume_` sees it as "already initialized".
        let state = GameState::new_two_player(7);
        let json = serde_json::to_string(&state).unwrap();
        restore_game_state(&json).unwrap();

        let err = resume_multiplayer_host_state(&json)
            .expect_err("should refuse when engine already has state");
        let msg = err.as_string().unwrap_or_default();
        assert!(
            msg.contains("already initialized"),
            "error should mention engine-in-use; got: {msg}"
        );

        // Cleanup so following tests start clean.
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn resume_multiplayer_host_state_refuses_if_multiplayer_already_on() {
        clear_game_state();
        set_multiplayer_mode(true);

        let state = GameState::new_two_player(7);
        let json = serde_json::to_string(&state).unwrap();

        let err = resume_multiplayer_host_state(&json)
            .expect_err("should refuse when multiplayer mode is already set");
        let msg = err.as_string().unwrap_or_default();
        assert!(
            msg.contains("multiplayer mode already set"),
            "error should mention multiplayer flag state; got: {msg}"
        );

        set_multiplayer_mode(false);
    }

    #[test]
    fn resume_multiplayer_host_state_stamps_fresh_rng_seed_and_enables_flag() {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();

        let mut state = GameState::new_two_player(42);
        // Force a known "stale" seed so we can prove it was replaced.
        state.rng_seed = 0xDEAD_BEEF_0000_0001;
        let json = serde_json::to_string(&state).unwrap();

        resume_multiplayer_host_state(&json).unwrap();

        // Flag flipped atomically with state load.
        assert!(is_multiplayer_mode());

        // RNG seed was replaced with a fresh random value — stale seed would
        // replay the pre-save ChaCha20 stream from position 0 and cause
        // deterministic redraws.
        let restored: GameState = serde_wasm_bindgen::from_value(get_game_state()).unwrap();
        assert_ne!(
            restored.rng_seed, 0xDEAD_BEEF_0000_0001,
            "rng_seed should be freshly stamped, not preserved from the save"
        );

        // Cleanup.
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn restore_keeps_legacy_state_without_printed_ref() {
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(42);
        let object_id = ObjectId(1);
        state.objects.insert(
            object_id,
            engine::game::GameObject::new(
                object_id,
                engine::types::identifiers::CardId(1),
                PlayerId(0),
                "Legacy Card".to_string(),
                Zone::Hand,
            ),
        );
        state.players[0].hand.push_back(object_id);

        let json = serde_json::to_string(&state).unwrap();
        restore_game_state(&json).unwrap();
        let restored: GameState = serde_wasm_bindgen::from_value(get_game_state()).unwrap();

        assert!(restored.objects[&object_id].printed_ref.is_none());
        assert_eq!(restored.objects[&object_id].name, "Legacy Card");
    }
}

#[cfg(test)]
mod replay_bridge_tests {
    use super::*;
    use engine::game::start_game_winner_plays_first;
    use engine::types::game_state::WaitingFor;

    #[test]
    fn copied_trigger_occurrence_wire_shape_preserves_printed_origin() {
        let occurrence = engine::types::ability::TriggerDefinitionOccurrenceRef::CopiedValue {
            copy_effect: engine::types::ability::CopyEffectInstanceRef {
                continuous_effect_id: 17,
                modification_index: 2,
            },
            copied_slot: 3,
            printed_origin: Some(engine::types::ability::TriggerPrintedOrigin {
                printed_ref: engine::types::card::PrintedCardRef {
                    oracle_id: "oracle-id".to_string(),
                    face_name: "Printed Face".to_string(),
                },
                printed_occurrence: 4,
            }),
        };

        let serialized = serde_json::to_value(&occurrence).unwrap();
        assert_eq!(serialized["type"], "CopiedValue");
        assert_eq!(serialized["data"]["copied_slot"], 3);
        assert_eq!(
            serialized["data"]["printed_origin"]["printed_ref"]["face_name"],
            "Printed Face"
        );
        assert_eq!(
            serde_json::from_value::<engine::types::ability::TriggerDefinitionOccurrenceRef>(
                serialized
            )
            .unwrap(),
            occurrence
        );
    }

    /// Exercises the bridge wiring (auto-start in `initialize_game`, append
    /// in `submit_action`, clear in `restore_game_state`) through the
    /// inner helpers rather than the `#[wasm_bindgen]` entry points
    /// themselves — those return their result via `to_js`, which calls the
    /// real `JSON.parse` JS binding and panics outside a wasm32 runtime (see
    /// `bracket_estimate_tests` / `resolve_all_tests` above, which follow the
    /// same convention). Deterministic reconstruction itself is covered
    /// end-to-end by `crates/engine/src/game/replay.rs`'s tests; this test's
    /// job is narrower — proving the thread-local plumbing actually fires.
    #[test]
    fn replay_log_records_actions_and_survives_export_import_round_trip() {
        clear_game_state();
        clear_replay_playback();

        let mut state = GameState::new_two_player(99);
        let start_result = start_game_winner_plays_first(&mut state);
        let _ = start_result;

        let header = ReplayHeader {
            accepted_registrations: None,
            format_config: state.format_config.clone(),
            match_config: state.match_config,
            player_count: state.players.len() as u8,
            first_player: Some(state.active_player.0),
            seed: state.rng_seed,
            deck_data: None,
        };
        REPLAY_LOG.with(|cell| cell.set(Some(ReplayLog::new(header))));
        GAME_STATE.with(|cell| cell.set(Some(state)));

        assert!(
            has_replay_recording(),
            "seeding REPLAY_LOG must be observable via has_replay_recording"
        );

        // Mirror what `submit_action` does on every successful action: apply,
        // then record it via the same `record_replay_action` helper.
        for _ in 0..6 {
            let waiting = with_state(|state| state.waiting_for.clone()).expect("game initialized");
            let WaitingFor::Priority { player } = waiting else {
                break;
            };
            let applied =
                with_state_mut(|state| apply(state, player, GameAction::PassPriority).is_ok())
                    .expect("game initialized");
            assert!(
                applied,
                "passing priority while waiting on it is always legal"
            );
            record_replay_action(false, player, GameAction::PassPriority, &[]);
        }

        let replay_json =
            export_replay_log().expect("a recording should exist after at least one action");
        assert!(
            replay_json.contains("PassPriority"),
            "exported JSON should contain the recorded actions"
        );

        let length =
            load_replay_for_playback(&replay_json).expect("exported replay should load back");
        assert!(
            length >= 4,
            "expected several recorded priority passes, got {length}"
        );
        assert_eq!(replay_length_js(), length);

        clear_replay_playback();
        assert_eq!(
            replay_length_js(),
            0,
            "clear_replay_playback should drop the loaded replay"
        );
        clear_game_state();
    }

    /// CR 103.1: a local game started by the engine's own contest rests at the
    /// choice; the chooser's answer starts it, is recorded like any other
    /// action, and a reloaded recording replays it to the same start.
    #[test]
    fn wasm_local_game_records_the_starting_player_choice() {
        clear_game_state();
        clear_replay_playback();

        // Mirrors `initialize_game_impl`'s `first_player: None` start with no
        // deck data: `start_game`, the replay header, the interaction bind and
        // the install.
        let mut state = GameState::new_two_player(99);
        let _ = start_game(&mut state);
        let WaitingFor::ChooseStartingPlayer { player: winner, .. } = state.waiting_for else {
            panic!("the start rests at the CR 103.1 choice");
        };
        let starter = PlayerId(1 - winner.0);
        let header = ReplayHeader {
            accepted_registrations: None,
            format_config: state.format_config.clone(),
            match_config: state.match_config,
            player_count: state.players.len() as u8,
            first_player: None,
            seed: state.rng_seed,
            deck_data: None,
        };
        REPLAY_LOG.with(|cell| cell.set(Some(ReplayLog::new(header))));
        bind_interaction_session(&mut state);
        install_game_state(Some(state));
        assert!(
            matches!(
                with_installed_state(|state| state.waiting_for.clone()),
                Ok(WaitingFor::ChooseStartingPlayer { .. })
            ),
            "reach: the installed game waits on the choice"
        );

        let submitted =
            submit_action_inner(winner, GameAction::ChooseStartingPlayer { player: starter })
                .expect("a game is installed");
        assert!(
            matches!(submitted, SubmittedAction::Applied { .. }),
            "the chooser's answer applies"
        );
        let live = with_installed_state(GameState::clone).expect("a game is installed");
        assert_eq!(live.turn_number, 1);
        assert_eq!(live.current_starting_player, starter);
        assert!(!matches!(
            live.waiting_for,
            WaitingFor::ChooseStartingPlayer { .. }
        ));

        let replay_json = export_replay_log().expect("the recording survives the answer");
        assert!(
            replay_json.contains("ChooseStartingPlayer"),
            "the answer is a recorded action"
        );
        let length =
            load_replay_for_playback(&replay_json).expect("exported replay should load back");
        let replayed = REPLAY_PLAYER.with(|cell| {
            let mut player = cell.take().expect("a replay is loaded");
            let replayed = player
                .seek(length)
                .expect("the recorded answer replays")
                .clone();
            cell.set(Some(player));
            replayed
        });
        assert_eq!(replayed.current_starting_player, starter);
        assert_eq!(replayed.turn_number, live.turn_number);
        assert_eq!(replayed.phase, live.phase);
        assert_eq!(replayed.waiting_for, live.waiting_for);

        clear_replay_playback();
        clear_game_state();
    }

    #[test]
    fn restore_game_state_invalidates_the_in_progress_recording() {
        clear_game_state();
        load_minimal_test_card_database();

        let state = GameState::new_two_player(7);
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        assert!(has_replay_recording());

        let json = serde_json::to_string(&state).unwrap();
        restore_game_state(&json).expect("restore should succeed");

        assert!(
            !has_replay_recording(),
            "undo/restore must invalidate the recording — it no longer matches \
             the restored state's history"
        );

        clear_game_state();
    }

    #[test]
    fn debug_create_card_invalidates_the_in_progress_recording() {
        use engine::database::CardDatabase;

        clear_game_state();
        let db = CardDatabase::from_json_str(
            r#"{
                "test card": {
                    "name": "Test Card",
                    "mana_cost": { "type": "NoCost" },
                    "card_type": { "supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": [] },
                    "power": "1",
                    "toughness": "1",
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": []
                }
            }"#,
        )
        .unwrap();
        CARD_DB.with(|c| *c.borrow_mut() = Some(std::sync::Arc::new(db)));

        let mut state = GameState::new_two_player(11);
        state.debug_mode = true;
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        GAME_STATE.with(|cell| cell.set(Some(state)));
        assert!(has_replay_recording());

        let result = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "Test Card",
            owner: PlayerId(0),
            zone: engine::types::zones::Zone::Battlefield,
            count: 2,
            attach_to: None,
            run_etb: false,
            nonlegendary: true,
            creation_kind: DebugCardCreationKind::Token,
        })
        .expect("debug create-card should succeed in this fixture");
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    engine::types::events::GameEvent::DebugActionUsed { .. }
                ))
                .count(),
            1,
            "the engine source-bound creator owns the audit event"
        );
        assert_eq!(
            result
                .log_entries
                .iter()
                .filter(|entry| entry.category == engine::types::log::LogCategory::Debug)
                .count(),
            1,
            "the engine source-bound creator resolves the local audit log entry"
        );
        assert_eq!(
            result.log_entries.len(),
            1 + 2 * 2,
            "each forced token narrates its entry (a `from: None` ZoneChanged and a \
             TokenCreated), on top of the single Debug audit entry"
        );
        with_state(|state| {
            let created: Vec<&engine::game::GameObject> = state
                .objects
                .values()
                .filter(|object| object.name == "Test Card")
                .collect();
            assert_eq!(
                created.len(),
                2,
                "a raw battlefield debug CreateCard batch materializes each token"
            );
            for object in &created {
                assert_eq!(
                    object.zone,
                    engine::types::zones::Zone::Battlefield,
                    "CR 111.1: a battlefield token is created ON the battlefield"
                );
                assert!(
                    state.battlefield.contains(&object.id),
                    "the created token is on the battlefield list"
                );
            }
            let card = created.first().expect("debug-created card should exist");
            assert!(card.is_token, "the WASM boundary must preserve Token");
            assert!(!card
                .card_types
                .supertypes
                .contains(&engine::types::card_type::Supertype::Legendary));
            assert!(!card
                .base_card_types
                .supertypes
                .contains(&engine::types::card_type::Supertype::Legendary));
        })
        .expect("game state should remain initialized");

        assert!(
            !has_replay_recording(),
            "a debug-spawned card is never appended to REPLAY_LOG (the WASM \
             bridge resolves it against CARD_DB before reaching `apply`), so \
             any in-progress recording must be invalidated rather than left \
             to silently omit the mutation"
        );

        clear_game_state();
        CARD_DB.with(|c| *c.borrow_mut() = None);
    }

    #[test]
    fn debug_create_card_battlefield_batch_uses_the_engine_entry_pipeline() {
        use engine::database::CardDatabase;

        clear_game_state();
        let db = CardDatabase::from_json_str(
            r#"{
                "test card": {
                    "name": "Test Card",
                    "mana_cost": { "type": "NoCost" },
                    "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                    "power": "1",
                    "toughness": "1",
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": []
                }
            }"#,
        )
        .unwrap();
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::new(db)));

        let mut state = GameState::new_two_player(19);
        state.debug_mode = true;
        GAME_STATE.with(|cell| cell.set(Some(state)));

        let result = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "Test Card",
            owner: PlayerId(0),
            zone: engine::types::zones::Zone::Battlefield,
            count: 2,
            attach_to: None,
            run_etb: true,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        })
        .expect("a real battlefield debug batch should succeed");

        assert!(matches!(
            result.waiting_for,
            engine::types::game_state::WaitingFor::Priority { .. }
        ));
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    engine::types::events::GameEvent::DebugActionUsed { .. }
                ))
                .count(),
            1
        );
        with_state(|state| {
            assert_eq!(
                state
                    .objects
                    .values()
                    .filter(|object| {
                        object.name == "Test Card"
                            && object.zone == engine::types::zones::Zone::Battlefield
                    })
                    .count(),
                2
            );
            assert!(state.resolution_stack.is_empty());
        })
        .expect("game state should remain initialized");

        clear_game_state();
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
    }

    #[test]
    fn debug_create_card_zero_preserves_replay_recording_without_card_database() {
        clear_game_state();
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
        let mut state = GameState::new_two_player(17);
        state.debug_mode = true;
        let revision = state.state_revision;
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        GAME_STATE.with(|cell| cell.set(Some(state)));

        let result = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "not loaded",
            owner: PlayerId(0),
            zone: engine::types::zones::Zone::Hand,
            count: 0,
            attach_to: None,
            run_etb: true,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        })
        .expect("an authorized zero request is a no-op without a card database");
        assert!(result.events.is_empty());
        assert!(has_replay_recording());
        with_state(|state| {
            assert_eq!(state.state_revision, revision);
            assert!(state.objects.is_empty());
        })
        .expect("game state should remain initialized");

        clear_game_state();
    }

    #[test]
    fn debug_create_card_preflight_runs_before_card_database_lookup() {
        clear_game_state();
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
        let mut state = GameState::new_two_player(23);
        state.debug_mode = true;
        state.waiting_for = WaitingFor::GameOver { winner: None };
        let revision = state.state_revision;
        let public_state_dirty = state.public_state_dirty.clone();
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        GAME_STATE.with(|cell| cell.set(Some(state)));

        let owner_error = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "not loaded",
            owner: PlayerId(9),
            zone: engine::types::zones::Zone::Hand,
            count: 1,
            attach_to: None,
            run_etb: true,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        })
        .expect_err("an invalid owner must fail before database access");
        assert!(owner_error.contains("invalid owner player id"));
        assert!(!owner_error.contains("database"));

        let priority_error = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "not loaded",
            owner: PlayerId(0),
            zone: engine::types::zones::Zone::Battlefield,
            count: 1,
            attach_to: None,
            run_etb: true,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        })
        .expect_err("a real entry off Priority must fail before database access");
        assert!(priority_error.contains("Priority window"));
        assert!(!priority_error.contains("database"));

        let lookup_error = handle_debug_create_card_inner(DebugCreateCardRequest {
            actor: PlayerId(0),
            card_name: "not loaded",
            owner: PlayerId(0),
            zone: engine::types::zones::Zone::Hand,
            count: 1,
            attach_to: None,
            run_etb: true,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        })
        .expect_err("a missing database must reject a valid nonzero request");
        assert!(lookup_error.contains("card database not loaded"));

        assert!(has_replay_recording());
        with_state(|state| {
            assert_eq!(state.state_revision, revision);
            assert_eq!(state.public_state_dirty, public_state_dirty);
            assert!(state.objects.is_empty());
        })
        .expect("game state should remain initialized");
        clear_game_state();
    }

    /// A non-`CreateCard` debug action (e.g. `DrawCards`) reaches
    /// `record_replay_action` through the normal `submit_action` path — it
    /// is not intercepted earlier the way `CreateCard` is. `reconstruct_initial_state`
    /// never enables `debug_mode`, so a recorded debug action would fail the
    /// `!state.debug_mode` gate in `apply` on playback and desync the replay.
    /// Recording must be invalidated instead, mirroring the CreateCard case.
    #[test]
    fn non_create_card_debug_action_invalidates_the_in_progress_recording() {
        clear_game_state();

        let state = GameState::new_two_player(13);
        REPLAY_LOG.with(|cell| {
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        assert!(has_replay_recording());

        let debug_action = GameAction::Debug(engine::types::actions::DebugAction::DrawCards {
            player_id: PlayerId(0),
            count: 1,
        });
        record_replay_action(true, PlayerId(0), debug_action, &[]);

        assert!(
            !has_replay_recording(),
            "a non-CreateCard debug action must invalidate any in-progress \
             recording too — replay reconstruction never enables debug_mode, \
             so recording it would produce a replay that desyncs on playback"
        );

        clear_game_state();
    }
}

/// Native coverage for the RNG-restore bridge wiring (issue #5466). The
/// `export`/`restore` entry points are plain Rust functions, so these run in
/// the standard `cargo test`/`nextest` shards — unlike the `wasm32`-gated
/// `mod tests`, whose assertions never execute in the native suite.
#[cfg(test)]
mod rng_restore_bridge_tests {
    use super::*;
    use rand::RngCore;

    #[test]
    fn export_then_restore_resumes_live_rng_stream_through_wasm_bridge() {
        // Issue #5466, end-to-end through the WASM boundary: `export_game_state_json`
        // must capture the live ChaCha20 offset and `restore_game_state` must
        // fast-forward the reseeded stream to it, so a restored game draws the
        // values that would have come NEXT — not a replay from origin. This test
        // drives the real bridge entry points (nothing calls the engine seam
        // directly). Asserts on consumed randomness, not the stored
        // `rng_word_pos` integer.
        //
        // REVERT-PROBES:
        //   * delete `state.capture_rng_word_pos()` in `export_game_state_json`
        //     ⇒ RED. That is the single-deletion discriminator.
        //   * the restore-side rehydration has no single-deletion discriminator:
        //     `restore_game_state` calls `rehydrate_rng` itself AND its
        //     `decode_restored_game_state` routes through the decode and
        //     `PersistedGameState::into_game_state`, which each rehydrate first.
        // The bridge's own call is thus a harmless idempotent repeat, kept
        // because `rehydrate_rng` is two absolute assignments from persisted
        // fields. Do not read this test as covering it in isolation.
        clear_game_state();
        load_minimal_test_card_database();

        // Seed a live game and consume randomness as gameplay would.
        let mut state = GameState::new_two_player(0x51A7_C0DE);
        for _ in 0..9 {
            state
                .rng
                .draw(engine::types::game_state::RandomDraw::Outcome)
                .next_u32();
        }
        GAME_STATE.with(|cell| cell.set(Some(state)));

        // The four values the live stream will produce next, captured from a
        // clone taken at the pre-export offset.
        let mut expected = with_state(|s| s.rng.clone()).unwrap();
        let expected_draws: Vec<u32> = (0..4)
            .map(|_| {
                expected
                    .draw(engine::types::game_state::RandomDraw::Outcome)
                    .next_u32()
            })
            .collect();

        // Serialize through the real bridge entry point (captures rng_word_pos).
        let json = export_game_state_json().unwrap();

        // Advance the LIVE rng further so a rewind-to-origin restore would be
        // observable: without the offset, restore would replay from the seed's
        // origin (nine draws back), never matching `expected_draws`.
        with_state_mut(|s| {
            for _ in 0..3 {
                s.rng
                    .draw(engine::types::game_state::RandomDraw::Outcome)
                    .next_u32();
            }
        })
        .unwrap();

        // Restore through the real bridge entry point (reseeds + fast-forwards).
        restore_game_state(&json).unwrap();

        // The restored stream must resume at the exported offset and produce the
        // continuation captured before export.
        let restored_draws: Vec<u32> = with_state_mut(|s| {
            (0..4)
                .map(|_| {
                    s.rng
                        .draw(engine::types::game_state::RandomDraw::Outcome)
                        .next_u32()
                })
                .collect()
        })
        .unwrap();
        assert_eq!(
            restored_draws, expected_draws,
            "restored stream must resume where export left off, not rewind to origin"
        );

        clear_game_state();
    }
}

/// Restores of text that JavaScript has parsed and printed again, which rounds
/// a bare integer above 2^53 - 1. `javascript_round_trip` stands in for it.
#[cfg(test)]
mod javascript_round_trip_restore_tests {
    use super::*;
    use engine::database::integration_fixture;
    use engine::game::object_reads::Reader;
    use engine::types::ability::TargetRef;
    use engine::types::actions::MulliganChoice;
    use engine::types::counter::CounterType;
    use engine::types::game_state::{CastPaymentMode, RandomDraw};
    use engine::types::identifiers::TRIGGERING_SPELL_PLACEHOLDER;
    use engine::types::js_safe_json::javascript_round_trip;
    use engine::types::mana::ManaType;
    use engine::types::phase::Phase;
    use engine::types::proposed_event::ReplacementId;
    use engine::types::zones::Zone;
    use rand::RngCore;
    use serde_json::{Map, Value};

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);
    const RUNADI: &str = "Runadi, Behemoth Caller";
    const CRAW_WURM: &str = "Craw Wurm";
    const ISAMARU: &str = "Isamaru, Hound of Konda";
    const UNSUMMON: &str = "Unsummon";
    const REFUSAL: &str = "Failed to deserialize GameState: This saved game contains a number \
                           that was damaged when it was saved or copied.";

    /// Installs a card database holding only `names`, from the committed fixture.
    fn install_cards(names: &[&str]) {
        let shards = integration_fixture::read_shards(&integration_fixture::path())
            .expect("the committed card fixture reads");
        let mut cards = Map::new();
        for name in names {
            let key = name.to_lowercase();
            let prefix = format!("{{\"key\":{},", Value::from(key.as_str()));
            let line = shards
                .iter()
                .flat_map(|shard| shard.text.lines())
                .find(|line| line.starts_with(&prefix))
                .unwrap_or_else(|| panic!("{name} is in the card fixture"));
            let mut record: Value = serde_json::from_str(line).expect("a card record is JSON");
            cards.insert(key, record["card"].take());
        }
        let db = CardDatabase::from_json_str(&Value::Object(cards).to_string())
            .expect("the printed faces load");
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(db)));
    }

    fn installed() -> GameState {
        with_installed_state(GameState::clone).expect("a game is installed")
    }

    fn act(actor: PlayerId, action: GameAction) {
        let shown = format!("{action:?}");
        match submit_action_inner(actor, action).expect("a game is installed") {
            SubmittedAction::Applied { .. } => {}
            SubmittedAction::Rejected { rejection } => {
                panic!("{actor:?} {shown} was rejected: {rejection:?}")
            }
        }
    }

    fn debug(action: DebugAction) {
        act(P0, GameAction::Debug(action));
    }

    /// Starts a local two-player game with `deck` on both seats, at P0's first
    /// main phase with an empty stack.
    fn start(deck: PlayerDeckList, format: FormatConfig) {
        clear_game_state();
        set_multiplayer_mode(false);
        initialize_game_inner(
            Some(Ok(DeckList {
                player: deck.clone(),
                opponent: deck,
                ..Default::default()
            })),
            42,
            Some(Ok(
                serde_json::to_value(format).expect("a format serializes")
            )),
            MatchConfig::default(),
            2,
            Some(0),
            None,
            None,
            InitSessionKind::Local,
        )
        .expect("the game starts");
        for seat in [P0, P1] {
            act(
                seat,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            );
        }
        debug(DebugAction::SetPhase {
            phase: Phase::PreCombatMain,
            active_player: P0,
        });
    }

    fn start_with_forests() {
        start(
            PlayerDeckList {
                main_deck: vec!["Forest".to_string(); 60],
                ..Default::default()
            },
            FormatConfig::standard(),
        );
    }

    fn create_in_hand(name: &str) -> ObjectId {
        debug(DebugAction::CreateCard {
            card_name: name.to_string(),
            owner: P0,
            zone: Zone::Hand,
            count: 1,
            attach_to: None,
            run_etb: false,
            nonlegendary: false,
            creation_kind: DebugCardCreationKind::Card,
        });
        let state = installed();
        let id = state.players[0]
            .hand
            .iter()
            .copied()
            .find(|id| state.objects[id].name == name);
        id.unwrap_or_else(|| panic!("{name} is in hand"))
    }

    fn move_to_battlefield(object_id: ObjectId) {
        debug(DebugAction::MoveToZone {
            object_id,
            to_zone: Zone::Battlefield,
            library_position: None,
            simulate: false,
        });
    }

    fn cast(spell: ObjectId) {
        let card_id = installed().objects[&spell].card_id;
        act(
            P0,
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        );
    }

    /// The JavaScript-facing export of the installed game.
    fn export() -> String {
        with_installed_state_mut(serialize_trusted_game_state)
            .expect("a game is installed")
            .expect("the game exports")
    }

    /// The export as it was before large integers were tagged.
    fn untagged_export() -> String {
        serde_json::to_string(&TrustedGameStateEnvelope::capture(installed()))
            .expect("the game serializes")
    }

    fn has_unsafe_integer(value: &Value) -> bool {
        match value {
            Value::Number(number) => number
                .as_f64()
                .is_some_and(|number| number > 9_007_199_254_740_991.0),
            Value::Array(items) => items.iter().any(has_unsafe_integer),
            Value::Object(object) => object.values().any(has_unsafe_integer),
            Value::Null | Value::Bool(_) | Value::String(_) => false,
        }
    }

    fn collect_specific_object_ids(value: &Value, ids: &mut Vec<Value>) {
        match value {
            Value::Object(object) => {
                if object.get("type").and_then(Value::as_str) == Some("SpecificObject") {
                    ids.push(object["id"].clone());
                }
                for child in object.values() {
                    collect_specific_object_ids(child, ids);
                }
            }
            Value::Array(items) => {
                for child in items {
                    collect_specific_object_ids(child, ids);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn assert_holds_placeholder(object_id: ObjectId) {
        let object = serde_json::to_value(&installed().objects[&object_id])
            .expect("a game object serializes");
        let mut ids = Vec::new();
        collect_specific_object_ids(&object, &mut ids);
        assert!(!ids.is_empty(), "the card names the triggering spell");
        assert!(
            ids.iter().all(|id| *id == TRIGGERING_SPELL_PLACEHOLDER.0),
            "{ids:?}"
        );
    }

    /// CR 903.9b: stops a Commander game at P0's choice of zone for Isamaru,
    /// which Unsummon is returning to hand. Returns Isamaru.
    fn pause_at_commander_choice() -> ObjectId {
        install_cards(&["Plains", ISAMARU, UNSUMMON]);
        start(
            PlayerDeckList {
                main_deck: vec!["Plains".to_string(); 99],
                commander: vec![ISAMARU.to_string()],
                ..Default::default()
            },
            FormatConfig::commander(),
        );
        let commander = installed()
            .objects
            .values()
            .find(|object| object.name == ISAMARU && object.owner == P0)
            .expect("P0's commander is in the game")
            .id;
        move_to_battlefield(commander);
        let unsummon = create_in_hand(UNSUMMON);
        debug(DebugAction::AddMana {
            player_id: P0,
            mana: vec![ManaType::Blue],
        });
        cast(unsummon);
        for _ in 0..8 {
            match installed().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => act(
                    P0,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(commander)),
                    },
                ),
                WaitingFor::Priority { player } => act(player, GameAction::PassPriority),
                WaitingFor::ReplacementChoice { .. } => return commander,
                other => panic!("unexpected prompt before the zone choice: {other:?}"),
            }
        }
        panic!("Unsummon never offered the zone choice");
    }

    fn pending_candidates() -> Vec<ReplacementId> {
        let state = installed();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        state
            .pending_replacement
            .expect("a replacement is pending")
            .candidates
    }

    #[test]
    fn undo_survives_javascript_with_a_triggering_spell_placeholder_in_hand() {
        install_cards(&["Forest", RUNADI]);
        start_with_forests();
        let runadi = create_in_hand(RUNADI);
        let before = installed();
        assert_eq!(before.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(before.stack.is_empty());
        assert!(before.pending_replacement.is_none());

        let LocalCheckpointCapture::Captured { context, json } =
            capture_local_checkpoint_inner(None).expect("the checkpoint is captured")
        else {
            panic!("the checkpoint is current");
        };
        let scope = context.scope.expect("the game is playable");
        assert!(json.contains(r#"{"$u64":"18446744073709551615"}"#));
        let exported: Value = serde_json::from_str(&json).expect("the checkpoint is JSON");
        assert!(!has_unsafe_integer(&exported));

        act(P0, GameAction::PassPriority);
        assert_ne!(installed().waiting_for, before.waiting_for);
        assert_eq!(
            undo_to_checkpoint_inner(&javascript_round_trip(&json), &scope),
            Ok(UndoOutcome::Restored)
        );
        let restored = installed();
        assert_eq!(restored.waiting_for, before.waiting_for);
        assert_eq!(restored.phase, before.phase);
        assert_eq!(restored.turn_number, before.turn_number);
        assert_eq!(restored.players[0].hand, before.players[0].hand);
        assert_holds_placeholder(runadi);
        clear_game_state();
    }

    #[test]
    fn a_save_paused_at_a_commander_choice_survives_javascript() {
        let commander = pause_at_commander_choice();
        let candidates = pending_candidates();
        let json = javascript_round_trip(&export());
        assert!(json.contains("$u64"));

        // CR 903.9b: the owner may put it into the command zone instead.
        for (index, zone) in [(0, Zone::Command), (1, Zone::Hand)] {
            restore_game_state_inner(&json).expect("the save restores");
            assert_eq!(pending_candidates(), candidates);
            act(P0, GameAction::ChooseReplacement { index });
            assert_eq!(installed().objects[&commander].zone, zone);
        }

        clear_game_state();
        resume_multiplayer_host_state_inner(&json).expect("the host save resumes");
        assert_eq!(pending_candidates(), candidates);
        clear_game_state();
        set_multiplayer_mode(false);
    }

    #[test]
    fn a_large_rng_seed_survives_javascript() {
        const SEED: u64 = 0xDEAD_BEEF_CAFE_F00D;
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let mut state = GameState::new_two_player(SEED);
        state.rng.draw(RandomDraw::Outcome).next_u64();
        let json = serialize_trusted_game_state(&mut state).expect("the game exports");

        restore_game_state_inner(&javascript_round_trip(&json)).expect("the save restores");
        let mut restored = installed();
        assert_eq!(restored.rng_seed, SEED);
        assert_eq!(
            restored.rng.draw(RandomDraw::Outcome).next_u64(),
            state.rng.draw(RandomDraw::Outcome).next_u64()
        );
        clear_game_state();
    }

    #[test]
    fn an_already_rounded_placeholder_save_restores_and_plays() {
        install_cards(&["Forest", RUNADI, CRAW_WURM]);
        start_with_forests();
        let runadi = create_in_hand(RUNADI);
        move_to_battlefield(runadi);
        let wurm = create_in_hand(CRAW_WURM);
        let rounded = javascript_round_trip(&untagged_export());
        assert!(rounded.contains("18446744073709552000"));

        clear_game_state();
        // Restore refreshes printed definitions from the database, so without a
        // Runadi face the saved definition is the one that plays.
        install_cards(&["Forest", CRAW_WURM]);
        restore_game_state_inner(&rounded).expect("the rounded save restores");
        assert_holds_placeholder(runadi);

        debug(DebugAction::AddMana {
            player_id: P0,
            mana: vec![ManaType::Green; 6],
        });
        cast(wurm);
        for _ in 0..8 {
            let state = installed();
            if state.stack.is_empty() {
                break;
            }
            let WaitingFor::Priority { player } = state.waiting_for else {
                panic!("unexpected prompt: {:?}", state.waiting_for);
            };
            act(player, GameAction::PassPriority);
        }
        // Runadi: mana value 6 minus 4 is two +1/+1 counters on a 6/4.
        let state = installed();
        let wurm = &state.objects[&wurm];
        assert_eq!(wurm.zone, Zone::Battlefield);
        assert_eq!(
            wurm.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
            Some(&2)
        );
        assert_eq!(wurm.power(Reader::Outside), Some(8));
        assert_eq!(wurm.toughness(Reader::Outside), Some(6));
        clear_game_state();
    }

    #[test]
    fn a_rounded_replacement_choice_is_refused_without_touching_the_game() {
        pause_at_commander_choice();
        let good = javascript_round_trip(&export());
        let rounded = javascript_round_trip(&untagged_export());
        assert!(rounded.contains("18446744073709552000"));

        let before = export();
        assert_eq!(
            prepare_restored_game_state(&rounded).map(|_| ()),
            Err(REFUSAL.to_string())
        );
        assert_eq!(restore_game_state_inner(&rounded), Err(REFUSAL.to_string()));
        assert_eq!(export(), before);
        assert_eq!(
            eligible_local_checkpoints_inner(&[rounded, good]),
            Ok(vec![1])
        );
        clear_game_state();
    }
}

/// Native coverage for the AI-scoring bridge's per-worker RNG re-seed.
///
/// These are `#[cfg(test)]`, not `#[cfg(all(test, target_arch = "wasm32"))]`: the
/// `wasm32`-gated `mod tests` never executes in the native suite, and no Tilt
/// resource or CI job runs `wasm-pack test`. They drive `scored_candidates_inner`
/// rather than the `#[wasm_bindgen]` shell because the shell returns through
/// `to_js`, which calls the real `JSON.parse` binding and panics outside a wasm32
/// runtime.
///
/// The seam under test: `get_ai_scored_candidates` re-seeds the worker's entropy
/// stream.
#[cfg(test)]
mod ai_scoring_rng_bridge_tests {
    use super::*;
    use engine::types::ability::{AbilityDefinition, AbilityKind, Effect, ResolvedAbility};
    use engine::types::game_state::{StackEntry, StackEntryKind};
    use engine::types::identifiers::CardId;
    use engine::types::zones::Zone;
    use rand::RngCore;

    /// Carried over verbatim from `server-core`'s `GameSession::from_persisted`
    /// rows: deliberately NOT block-aligned (ChaCha20 block 18, word 3), so a
    /// fast-forward that only lands on block boundaries cannot pass by accident.
    const SAVED_WORD_POS: u128 = 291;
    const ORIGINAL_SEED: u64 = 0x0C0D_5EED;
    const WORKER_SEED: u64 = 0x0C0E_5EED;
    /// Equal seeds would make the C1/C2 rows vacuous. Compile-time, at module
    /// scope, so no row can bypass it by skipping a helper.
    const _: () = assert!(ORIGINAL_SEED != WORKER_SEED);

    /// Steps 1-7 of the fixture: plant the exact state a pool worker is handed.
    /// Deliberately performs **no** scoring call.
    fn plant_restored_worker_state() {
        clear_game_state();

        let mut state = GameState::new_two_player(ORIGINAL_SEED);
        for offset in 0..3u64 {
            engine::game::zones::create_object(
                &mut state,
                CardId(900 + offset),
                PlayerId(0),
                format!("Planted Library Card {offset}"),
                Zone::Library,
            );
        }

        // Premise 1: the planted high-water must be something a re-seed can
        // regress past, or the rows below cannot discriminate.
        assert!(
            state.rng.high_water() < SAVED_WORD_POS,
            "premise: a fresh state must start below the planted high-water"
        );

        // Plant it the way a shuffle does — advance the live stream, then capture
        // it. Never a raw field write.
        state.rng.set_word_pos(SAVED_WORD_POS);
        state.capture_rng_word_pos();

        // Scoreable position. This reproduces `resolve_all_tests::priority_state`'s
        // recipe rather than calling it: that helper is a private `fn`, so a
        // sibling test module cannot name it.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.priority_player = PlayerId(0);

        GAME_STATE.with(|cell| cell.set(Some(state)));

        // Restore REFUSES without a card database (`rehydrate_restored_state_from_card_db`
        // errors on absence alone), and these rows are about the RNG triple, not card
        // data: `rehydrate_game_from_card_db` returns `()` and treats an unknown name as
        // a no-op, so an EMPTY database satisfies the requirement without inventing card
        // rows this module would then have to keep true. `restored_card_db_requirements_tests`
        // is the row that pins the requirement itself.
        CARD_DB.with(|cell| {
            *cell.borrow_mut() = Some(std::sync::Arc::new(
                engine::database::CardDatabase::from_json_str("{}")
                    .expect("an empty card database must parse"),
            ));
        });

        // The exact shipped plant: `AiWorkerPool` calls `worker.restoreState(..)`
        // before every scoring call, and `restore_game_state` rehydrates the full
        // triple.
        let json = export_game_state_json().expect("planting must be exportable");
        clear_game_state();
        // The INNER body, not the `#[wasm_bindgen]` shell: off-wasm32 the shell's
        // error path builds a `JsValue` inside a non-unwinding fn and SIGABRTs, so
        // calling it here would turn any restore failure into an unreadable abort.
        restore_game_state_inner(&json).expect("planting must be restorable");

        // Premise 2, measured: the production restore resumed the saved position,
        // so a zero observed below is this entry point's own policy rather than a
        // lost serde field.
        with_state(|state| {
            assert_eq!(
                state.rng.high_water(),
                SAVED_WORD_POS,
                "premise: restore must resume the saved high-water"
            );
            assert_eq!(
                state.rng.get_word_pos(),
                state.rng.high_water(),
                "premise: restore must leave the live cursor on the saved high-water"
            );
        })
        .expect("GAME_STATE must be initialized after restore");
    }

    /// Step 8 and nothing else: drive the real scoring path.
    fn drive_scoring() -> Vec<(GameAction, f64)> {
        with_state_mut(|state| {
            scored_candidates_inner(state, AiDifficulty::VeryHard, PlayerId(0), WORKER_SEED)
        })
        .expect("GAME_STATE must be initialized by plant_restored_worker_state")
    }

    /// Row A.
    #[test]
    fn scoring_leaves_a_state_that_can_still_export() {
        plant_restored_worker_state();
        drive_scoring();

        // A production entry point on the very worker objects the pool holds:
        // `exportState` is a live `EngineWorkerClient` message type.
        export_game_state_json().expect("a scored worker must still be exportable");

        clear_game_state();
    }

    /// Row B. This row buys the *second* production seam (the route the AI
    /// simulation itself takes). It is its own `#[test]` on fresh state because both
    /// seams reach the same `.expect`-ing `capture_rng_word_pos`: sharing a test,
    /// whichever ran first would abort the other.
    #[test]
    fn scoring_leaves_a_state_that_can_still_shuffle() {
        plant_restored_worker_state();
        drive_scoring();

        with_state_mut(|state| {
            assert!(
                !state.players[0].library.is_empty(),
                "reach-guard: the shuffle below must have a library to act on"
            );
            engine::game::library::resolve_and_apply_library_shuffle(
                state,
                PlayerId(0),
                &mut Vec::new(),
            )
            .expect("a scored worker must be able to shuffle");
        })
        .expect("GAME_STATE must be initialized by plant_restored_worker_state");

        clear_game_state();
    }

    /// Row C1. Behavioral (consumed randomness), not a field read, so writing the
    /// field without moving the stream cannot satisfy it.
    ///
    /// Revert-probe (RUN): this row's probe is the **partial** revert — deleting
    /// `state.rng = ..` or both statements. It is GREEN under the
    /// whole-commit revert, which leaves the live stream at `WORKER_SEED`@0. Do
    /// not read it as whole-commit coverage.
    #[test]
    fn the_caller_supplied_seed_reaches_the_live_stream() {
        plant_restored_worker_state();
        drive_scoring();

        // `score_candidates_for_parallel_worker` takes `&GameState` and `GameState`
        // carries no interior mutability, so nothing at or below the scoring call
        // can advance the live stream: this reads back exactly what the entry
        // point last wrote.
        let mut expected = ChaCha20Rng::seed_from_u64(WORKER_SEED);
        let expected_draws: Vec<u32> = (0..4).map(|_| expected.next_u32()).collect();

        let live_draws: Vec<u32> = with_state_mut(|state| {
            (0..4)
                .map(|_| {
                    state
                        .rng
                        .draw(engine::types::game_state::RandomDraw::Outcome)
                        .next_u32()
                })
                .collect::<Vec<_>>()
        })
        .expect("GAME_STATE must be initialized by plant_restored_worker_state");

        assert_eq!(
            live_draws, expected_draws,
            "the live stream must be the caller's seed from origin, not the restored snapshot's"
        );

        clear_game_state();
    }

    /// Row C2 — the universal discriminator: RED on every mutant and on the
    /// whole-commit revert. Both C rows compare against a stream freshly built
    /// from `WORKER_SEED`, never against a clone of the post-scoring live stream:
    /// a live-vs-restored comparison only proves internal consistency, which the
    /// "delete both" mutant also satisfies.
    #[test]
    fn the_scored_triple_round_trips_through_the_bridge() {
        plant_restored_worker_state();
        drive_scoring();

        let mut expected = ChaCha20Rng::seed_from_u64(WORKER_SEED);
        let expected_draws: Vec<u32> = (0..4).map(|_| expected.next_u32()).collect();

        let json = export_game_state_json().expect("a scored worker must still be exportable");
        clear_game_state();
        restore_game_state(&json).expect("a scored worker's export must be restorable");

        let restored_draws: Vec<u32> = with_state_mut(|state| {
            (0..4)
                .map(|_| {
                    state
                        .rng
                        .draw(engine::types::game_state::RandomDraw::Outcome)
                        .next_u32()
                })
                .collect::<Vec<_>>()
        })
        .expect("GAME_STATE must be initialized after restore");

        assert_eq!(
            restored_draws, expected_draws,
            "the round-tripped stream must be the caller's seed from origin"
        );

        clear_game_state();
    }

    /// Row 3's extra fixture shape, applied to the already-restored state between
    /// the plant and the scoring call. Ends by re-asserting the RNG triple is
    /// untouched — object creation must not have moved the stream, or Row 3's
    /// premise is gone.
    fn shape_for_in_call_reach() {
        with_state_mut(|state| {
            state.active_player = PlayerId(0);
            state.priority_passes.clear();

            // The opponent needs a library for the resolved shuffle to act on.
            for offset in 0..3u64 {
                engine::game::zones::create_object(
                    state,
                    CardId(910 + offset),
                    PlayerId(1),
                    format!("Opponent Library Card {offset}"),
                    Zone::Library,
                );
            }

            // Two player-0 battlefield permanents, each carrying one zero-cost
            // activated `Effect::NoOp` ability. Three issued candidates keeps
            // `deterministic_choice`'s `actions.len() == 1` arm from firing.
            for offset in 0..2u64 {
                let id = engine::game::zones::create_object(
                    state,
                    CardId(920 + offset),
                    PlayerId(0),
                    format!("Idle Permanent {offset}"),
                    Zone::Battlefield,
                );
                if let Some(object) = state.objects.get_mut(&id) {
                    object.abilities = Arc::new(vec![AbilityDefinition::new(
                        AbilityKind::Activated,
                        Effect::NoOp,
                    )]);
                }
            }

            // The stack entry is OPPONENT-controlled: with an AI-owned stack,
            // `low_value_priority_pass_from_actions` computes
            // `owns_entire_stack == true` and `score_candidates_core` returns
            // `[(PassPriority, 1.0)]` before any simulation runs.
            let source_id = engine::game::zones::create_object(
                state,
                CardId(930),
                PlayerId(1),
                "Opponent Shuffle Source".to_string(),
                Zone::Battlefield,
            );
            state.stack = vec![StackEntry {
                id: source_id,
                source_id,
                controller: PlayerId(1),
                kind: StackEntryKind::ActivatedAbility {
                    source_id,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Shuffle {
                            target: engine::types::ability::TargetFilter::Controller,
                        },
                        vec![],
                        source_id,
                        PlayerId(1),
                    )),
                },
            }]
            .into_iter()
            .collect();

            assert_eq!(
                state.rng.high_water(),
                SAVED_WORD_POS,
                "premise: shaping the fixture must not move the saved high-water"
            );
            assert_eq!(
                state.rng.get_word_pos(),
                state.rng.high_water(),
                "premise: shaping the fixture must not move the live cursor"
            );
        })
        .expect("GAME_STATE must be initialized by plant_restored_worker_state");
    }

    /// Row 3 — the in-call reach: scoring itself performs a simulated opponent shuffle.
    #[test]
    fn scoring_itself_survives_a_simulated_opponent_shuffle() {
        plant_restored_worker_state();
        shape_for_in_call_reach();

        let issued = with_state_mut(|state| {
            // Measure the list `score_candidates_core` will see, not the one it
            // would have seen a flush ago: `scored_candidates_inner`'s FIRST
            // statement is `flush_layers`, and `score_candidates_core` binds
            // `build_decision_context_for_semantic_owner` downstream of it.
            // `flush_layers` is idempotent (its `mem::replace` leaves the lattice
            // `Clean`, and no arm re-dirties), so `drive_scoring()`'s own flush is
            // a provable no-op and cannot move the candidate set between the two.
            engine::game::layers::flush_layers(state);
            engine::ai_support::build_decision_context_for_semantic_owner(state, PlayerId(0))
                .candidates
                .len()
        })
        .expect("GAME_STATE must be initialized by plant_restored_worker_state");
        assert!(
            issued >= 2,
            "premise: gate #10's `actions.len() == 1` arm must not fire; engine issued {issued} candidates"
        );

        drive_scoring();

        clear_game_state();
    }
}

/// Native coverage for the engine-claim guard. `init_guard` and
/// `claim_engine_for` are plain Rust functions over the two thread-locals, so —
/// unlike the `wasm32`-gated `mod tests`, whose assertions never execute in the
/// native suite — these really run under `cargo test`/nextest. The
/// `#[wasm_bindgen]` shells that call them take and return `JsValue` and cannot
/// run natively; the frontend suite covers that wiring.
///
/// Each case establishes both thread-locals it reads: nextest's
/// process-per-test execution keeps them isolated, and the setup makes each
/// case independent of ordering regardless.
#[cfg(test)]
mod engine_claim_guard_tests {
    use super::*;

    fn install_resident_game() {
        GAME_STATE.with(|cell| cell.set(Some(GameState::new_two_player(0x0C1A_13ED))));
    }

    #[test]
    fn a_multiplayer_host_is_refused_when_the_engine_already_holds_a_game() {
        clear_game_state();
        set_multiplayer_mode(false);
        install_resident_game();

        assert_eq!(
            init_guard(InitSessionKind::MultiplayerHost),
            Err("engine already holds a game"),
            "a hosted game must never overwrite the live local game it shares a worker with"
        );

        clear_game_state();
    }

    #[test]
    fn a_multiplayer_host_may_claim_an_empty_engine() {
        clear_game_state();
        set_multiplayer_mode(false);

        assert_eq!(init_guard(InitSessionKind::MultiplayerHost), Ok(()));
    }

    #[test]
    fn a_local_game_is_refused_while_a_multiplayer_host_owns_the_engine() {
        clear_game_state();
        set_multiplayer_mode(true);

        assert_eq!(
            init_guard(InitSessionKind::Local),
            Err("a multiplayer host session owns this engine"),
            "starting local play on the host's shared worker would destroy the hosted game"
        );

        set_multiplayer_mode(false);
    }

    #[test]
    fn a_local_game_may_still_replace_another_local_game() {
        clear_game_state();
        set_multiplayer_mode(false);
        install_resident_game();

        // The rematch guarantee: a local rematch is a fresh `initialize_game`
        // with no intervening `clear_game_state`, so refusing an occupied
        // engine here would break ordinary single-player play.
        assert_eq!(init_guard(InitSessionKind::Local), Ok(()));

        clear_game_state();
    }

    #[test]
    fn only_a_multiplayer_host_claims_the_engine() {
        clear_game_state();
        set_multiplayer_mode(false);

        claim_engine_for(InitSessionKind::Local);
        assert!(
            !is_multiplayer_mode(),
            "a local game must leave the flag clear, or undo would be refused for the rest of the tab"
        );

        claim_engine_for(InitSessionKind::MultiplayerHost);
        assert!(
            is_multiplayer_mode(),
            "the host claim is what refuses a later local initialize and undo"
        );

        set_multiplayer_mode(false);
    }
}

/// PF2 row 8 — the bridge's per-seat validation loop passes the draft set code
/// at EVERY seat, not only the first two.
///
/// `#[cfg(test)]`, deliberately NOT
/// `#[cfg(all(test, target_arch = "wasm32"))]`: the `wasm32`-gated `mod tests`
/// in this file never executes in the native suite and no CI job runs
/// `wasm-pack test`, so a row placed there would never run at all. These drive
/// `validate_deck_list_seats` — extracted for exactly this reason — rather than
/// `initialize_game_impl`, whose `JsValue` shell returns through `to_js` and
/// panics outside a wasm32 runtime.
///
/// The card database here is fully SYNTHETIC: no name below is a real card, so
/// there is no real-card premise to fabricate and no drift when card data is
/// regenerated. What each face must satisfy is the PRODUCTION predicate
/// `partner_types_for` reads for CR 903.13f(3): legendary creature ("can be a
/// player's commander by itself"), colour identity of one or fewer colours, and
/// no PRINTED partner keyword.
#[cfg(test)]
mod deck_list_seat_validation_tests {
    use super::*;
    use engine::database::CardDatabase;
    use engine::game::deck_loading::momir_fixed_deck_names;
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType, Supertype};
    use engine::types::custom_format::CustomFormatId;
    use engine::types::format::ChallengeDeck;
    use engine::types::keywords::{CompanionCondition, Keyword};
    use engine::types::mana::ManaColor;
    use std::collections::BTreeMap;

    const LEGEND_A: &str = "Mono Legend A";
    const LEGEND_B: &str = "Mono Legend B";

    fn legendary_creature(name: &str) -> CardFace {
        CardFace {
            name: name.to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: Vec::new(),
            },
            color_identity: vec![ManaColor::White],
            ..CardFace::default()
        }
    }

    fn plains() -> CardFace {
        CardFace {
            name: "Plains".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Plains".to_string()],
            },
            color_identity: vec![ManaColor::White],
            ..CardFace::default()
        }
    }

    fn forest() -> CardFace {
        CardFace {
            name: "Forest".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Forest".to_string()],
            },
            color_identity: vec![ManaColor::Green],
            ..CardFace::default()
        }
    }

    fn test_db() -> CardDatabase {
        let faces = vec![
            legendary_creature(LEGEND_A),
            legendary_creature(LEGEND_B),
            plains(),
            forest(),
        ];
        let mut entries = BTreeMap::new();
        for f in faces {
            let mut obj = serde_json::to_value(&f).unwrap();
            obj.as_object_mut().unwrap().insert(
                "legalities".to_string(),
                serde_json::json!({ "commander": "legal" }),
            );
            entries.insert(f.name.to_lowercase(), obj);
        }
        CardDatabase::from_json_str(&serde_json::to_string(&entries).unwrap()).unwrap()
    }

    /// CR 903.13f(1): at least 60 cards. Commanders-INSIDE, so
    /// `total_cards == main_deck.len()`.
    fn grant_dependent_seat() -> PlayerDeckList {
        let mut main_deck = vec![LEGEND_A.to_string(), LEGEND_B.to_string()];
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 58));
        PlayerDeckList {
            main_deck,
            commander: vec![LEGEND_A.to_string(), LEGEND_B.to_string()],
            ..Default::default()
        }
    }

    /// Three seats — `player`, `opponent` and one `ai_decks` entry — all
    /// carrying the SAME grant-dependent pair, so a seat the loop skips is a
    /// seat that reds.
    fn three_seat_list(draft_set_codes: &[&str]) -> DeckList {
        DeckList {
            player: grant_dependent_seat(),
            opponent: grant_dependent_seat(),
            ai_decks: vec![grant_dependent_seat()],
            draft_set_codes: draft_set_codes.iter().map(|c| (*c).to_string()).collect(),
            ..Default::default()
        }
    }

    /// REVERT-PROBE for this row: pass `&deck_list.draft_set_codes` in
    /// the `player`/`opponent` loop of `validate_deck_list_seats` but leave the
    /// `ai_decks` loop on `&[]` — the realistic partial-implementation defect.
    /// The first two seats are then accepted and `ai_decks[0]` is refused, so
    /// the returned value is `Some(["AI player 2 deck: Invalid partner
    /// pairing: …"])` instead of `None`.
    #[test]
    fn every_seat_gets_the_draft_set_codes_not_just_the_first_two() {
        let db = test_db();

        // NEGATIVE CONTROL FIRST, and it is the reach guard: without the set
        // code this pair is grant-dependent at EVERY seat, so the fixture is
        // not trivially legal and the `None` below is a real acceptance rather
        // than a loop that never ran. The FIRST reason names the `"Player"`
        // seat, which also pins that the extraction preserved the
        // short-circuit-at-first-refusal shape.
        let refused = validate_deck_list_seats(
            &db,
            &three_seat_list(&[]),
            &FormatConfig::commander_draft(),
            None,
            4,
        )
        .expect("no draft set code: the pair does not pair (CR 702.124)");
        assert!(
            refused[0].starts_with("Player deck:"),
            "expected the Player seat to refuse first, got {refused:?}"
        );
        assert!(
            refused[0].contains("partner"),
            "expected the pairing reason specifically, got {refused:?}"
        );

        // REVERT-FAILING. Asserted as the whole `Option` being `None`: a bare
        // "the ai seat is fine" cannot distinguish "the loop passed the code"
        // from "the loop never ran".
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &three_seat_list(&["CMM"]),
                &FormatConfig::commander_draft(),
                None,
                4,
            ),
            None,
            "CR 903.13f(3): every seat validates under the same grant"
        );
    }

    #[test]
    fn supplementary_gate_labels_the_registered_seat() {
        let db = test_db();
        let mut seats = three_seat_list(&["CMM"]);
        seats.player.sticker_sheets = vec!["Notorious Sliver War".into()];
        seats.ai_decks[0].sticker_sheets = vec!["Playable Delusionary Hydra".into(); 3];
        let rules = FormatConfig::commander_draft();
        assert_eq!(validate_deck_list_seats(&db, &seats, &rules, None, 4), None);
        seats.ai_decks[0].sticker_sheets[1] = "Unknown sheet".into();
        assert_eq!(
            validate_deck_list_seats(&db, &seats, &rules, None, 4),
            Some(vec![
                "AI player 2 deck: Sticker sheets: unknown sheet Unknown sheet".into()
            ])
        );
    }

    fn plains_seat(n: usize) -> PlayerDeckList {
        PlayerDeckList {
            main_deck: n_plains(n),
            ..Default::default()
        }
    }

    /// `pile` on one seat (0 = player, 1 = opponent, 2 = the extra AI seat), every other seat empty.
    fn pile_on_seat(seat: usize, pile: PlayerDeckList) -> DeckList {
        let mut seats = [
            PlayerDeckList::default(),
            PlayerDeckList::default(),
            PlayerDeckList::default(),
        ];
        seats[seat] = pile;
        let [player, opponent, ai] = seats;
        DeckList {
            player,
            opponent,
            ai_decks: vec![ai],
            ..Default::default()
        }
    }

    #[test]
    fn dandan_validates_every_seat_and_admits_empty_seats() {
        let db = test_db();
        let check = |list: &DeckList, config: &FormatConfig| {
            validate_deck_list_seats(&db, list, config, None, 2)
        };
        let dandan = FormatConfig::dandan();
        assert_eq!(check(&pile_on_seat(0, plains_seat(80)), &dandan), None);
        assert_eq!(
            check(&pile_on_seat(0, PlayerDeckList::default()), &dandan),
            None
        );
        for (seat, label) in [(0, "Player"), (1, "AI opponent"), (2, "AI player 2")] {
            assert_eq!(
                check(&pile_on_seat(seat, plains_seat(79)), &dandan),
                Some(vec![format!(
                    "{label} deck: Dand\u{e2}n deck must have exactly 80 cards (found 79)"
                )]),
            );
        }
        let refused = check(
            &pile_on_seat(0, PlayerDeckList::default()),
            &FormatConfig::standard(),
        )
        .expect("Standard refuses an empty deck");
        assert!(refused[0].starts_with("Player deck:"), "{refused:?}");
    }

    /// Commander-survivor Hordes initialize: the full local payload carries a
    /// 100-card EDH deck on the survivor seat and an EMPTY seat for the
    /// designated Horde seat (seat 1, the engine-supplied challenge library).
    /// The Horde seat must not face the survivor deck-shape check.
    ///
    /// Revert guard: validating every seat refuses the empty Horde seat for
    /// the 100-card Commander shape — the `None` flips to `Some`.
    #[test]
    fn horde_skips_designated_seats_and_validates_survivors() {
        let db = test_db();
        let mut config = FormatConfig::horde(ChallengeDeck::SauronHorde.default_ruleset());
        // Production anchors the Horde at seat 1 (the `opponent` slot).
        config.archenemy_player = Some(PlayerId(1));
        assert_eq!(
            config.horde_designated_seats(),
            vec![PlayerId(1)],
            "reach-guard: Sauron designates exactly the Horde seat"
        );

        let mut main_deck = n_plains(99);
        let _ = main_deck.pop();
        main_deck.push(LEGEND_B.to_string());
        let survivor = PlayerDeckList {
            main_deck,
            commander: vec![LEGEND_A.to_string()],
            ..Default::default()
        };
        let list = DeckList {
            player: survivor,
            opponent: PlayerDeckList::default(),
            ..Default::default()
        };
        assert_eq!(
            validate_deck_list_seats(&db, &list, &config, None, 2),
            None,
            "a valid survivor deck plus an empty Horde seat initializes"
        );

        // The skip is seat-scoped: a 60-card survivor is still refused.
        let bad = DeckList {
            player: plains_seat(60),
            opponent: PlayerDeckList::default(),
            ..Default::default()
        };
        let refused = validate_deck_list_seats(&db, &bad, &config, None, 2)
            .expect("a 60-card survivor deck is refused for Sauron");
        assert!(
            refused[0].starts_with("Player deck:"),
            "the SURVIVOR seat refuses, got {refused:?}"
        );
        assert!(
            refused.iter().any(|r| r.contains("exactly 100 cards")),
            "the Commander shape check fires, got {refused:?}"
        );
    }

    #[test]
    fn horde_initializer_rejects_each_supplementary_registration_on_the_supplied_seat() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
        let previous = CARD_DB.with(|cell| cell.replace(Some(Arc::new(db))));
        clear_game_state();
        let mut format = FormatConfig::horde(ChallengeDeck::SauronHorde.default_ruleset());
        format.archenemy_player = Some(PlayerId(1));
        let survivor = PlayerDeckList {
            main_deck: n_plains(99),
            commander: vec!["Isamaru, Hound of Konda".into()],
            ..Default::default()
        };
        let initialize = |opponent| {
            initialize_game_inner(
                Some(Ok(two_seat_list(survivor.clone(), opponent))),
                42,
                Some(Ok(serde_json::to_value(&format).unwrap())),
                MatchConfig::default(),
                2,
                Some(0),
                None,
                None,
                InitSessionKind::Local,
            )
        };
        for opponent in [
            PlayerDeckList {
                attraction_deck: vec!["Clown Extruder".into()],
                ..Default::default()
            },
            PlayerDeckList {
                contraption_deck: vec!["Hard Hat Area".into()],
                ..Default::default()
            },
            PlayerDeckList {
                sticker_sheets: vec!["Playable Delusionary Hydra".into()],
                ..Default::default()
            },
        ] {
            let error = initialize(opponent).expect_err("supplied Horde seat rejects registration");
            let reason = error["reasons"][0].as_str().unwrap();
            assert!(
                reason.starts_with("AI opponent deck: Horde challenge seats"),
                "{error}"
            );
            assert!(!game_state_present());
        }
        initialize(PlayerDeckList::default()).expect("empty Horde seat gets its supplied library");
        assert!(with_installed_state(|state| state.seats_with_empty_library().is_empty()).unwrap());
        clear_game_state();
        CARD_DB.with(|cell| *cell.borrow_mut() = previous);
    }

    #[test]
    fn momir_admits_empty_seats_and_validates_a_submitted_deck() {
        let db = test_db();
        let momir = FormatConfig::momir();
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &pile_on_seat(0, PlayerDeckList::default()),
                &momir,
                None,
                2
            ),
            None,
        );
        let refused =
            validate_deck_list_seats(&db, &pile_on_seat(0, plains_seat(60)), &momir, None, 2)
                .expect("a non-snow Momir deck is refused");
        assert!(
            refused[0].starts_with("Player deck: Momir's Madness"),
            "{refused:?}"
        );
    }

    #[test]
    fn fixed_deck_initializers_reject_supplementary_submissions_and_start_empty_seats() {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
        let previous = CARD_DB.with(|cell| cell.replace(Some(Arc::new(db))));
        for (format, main_deck) in [
            (FormatConfig::dandan(), n_plains(80)),
            (FormatConfig::momir(), momir_fixed_deck_names()),
        ] {
            clear_game_state();
            let initialize = |player| {
                initialize_game_inner(
                    Some(Ok(two_seat_list(player, PlayerDeckList::default()))),
                    42,
                    Some(Ok(serde_json::to_value(&format).unwrap())),
                    MatchConfig::default(),
                    2,
                    Some(0),
                    None,
                    None,
                    InitSessionKind::Local,
                )
            };
            initialize(PlayerDeckList::default())
                .expect("empty seats start with their supplied library");
            assert!(
                with_installed_state(|state| state.seats_with_empty_library().is_empty()).unwrap()
            );
            clear_game_state();
            let error = initialize(PlayerDeckList {
                main_deck,
                attraction_deck: vec!["Clown Extruder".into()],
                contraption_deck: vec!["Hard Hat Area".into()],
                sticker_sheets: vec!["Playable Delusionary Hydra".into()],
                ..Default::default()
            })
            .expect_err("supplementary submissions are rejected before game installation");
            assert!(error["reasons"].as_array().unwrap().iter().any(|reason| {
                reason.as_str().is_some_and(|text| {
                    text.starts_with("Player deck:")
                        && text.contains("does not use Attraction decks, Contraption decks, or sticker sheets")
                })
            }), "{error}");
            assert!(!game_state_present());
        }
        CARD_DB.with(|cell| *cell.borrow_mut() = previous);
    }

    #[test]
    fn deck_supply_reads_the_format_axis_and_fails_to_player_built() {
        assert_eq!(
            deck_supply_or_player_built(Some(GameFormat::Standard)),
            DeckSupply::PlayerBuilt
        );
        assert_eq!(
            deck_supply_or_player_built(Some(GameFormat::Custom(CustomFormatId(1)))),
            DeckSupply::PlayerBuilt
        );
        assert_eq!(
            deck_supply_or_player_built(Some(GameFormat::Momir)),
            DeckSupply::EngineFixed
        );
        assert_eq!(
            deck_supply_or_player_built(Some(GameFormat::Dandan)),
            DeckSupply::HostPile
        );
        assert_eq!(deck_supply_or_player_built(None), DeckSupply::PlayerBuilt);
    }

    fn n_plains(n: usize) -> Vec<String> {
        std::iter::repeat_n("Plains".to_string(), n).collect()
    }

    fn seat_with_commander(main_deck: Vec<String>, commander: &str) -> PlayerDeckList {
        PlayerDeckList {
            main_deck,
            commander: vec![commander.to_string()],
            ..Default::default()
        }
    }

    fn two_seat_list(player: PlayerDeckList, opponent: PlayerDeckList) -> DeckList {
        DeckList {
            player,
            opponent,
            ..Default::default()
        }
    }

    /// A declared config round-tripped through the SAME decoder the WASM
    /// boundary applies (`FormatConfig::deserialize`), then resolved by the
    /// initializer's own authority with the draft session's minimum, if any.
    fn init_format_config(
        config: &FormatConfig,
        draft_session_min_deck_size: Option<u32>,
    ) -> Result<FormatConfig, String> {
        let decoded: Result<FormatConfig, String> =
            serde_json::from_value(serde_json::to_value(config).unwrap())
                .map_err(|error| error.to_string());
        let decoded = parse_initialize_config(decoded, "Format config")
            .map_err(|envelope| envelope["reasons"][0].as_str().unwrap().to_string())?;
        resolve_initialize_format_config(Some(decoded), 2, draft_session_min_deck_size)
    }

    /// The draft-match launch: the base Limited config plus the session minimum.
    fn draft_match_config(minimum: u32) -> Result<FormatConfig, String> {
        init_format_config(&FormatConfig::limited(), Some(minimum))
    }

    fn yorion() -> CardFace {
        CardFace {
            name: "Yorion, Sky Nomad".to_string(),
            keywords: vec![Keyword::Companion(CompanionCondition::MinDeckSizeOver(20))],
            card_type: CardType {
                supertypes: Vec::new(),
                core_types: vec![CoreType::Creature],
                subtypes: Vec::new(),
            },
            ..CardFace::default()
        }
    }

    fn yorion_db() -> CardDatabase {
        let mut entries = BTreeMap::new();
        for face in [forest(), yorion()] {
            entries.insert(
                face.name.to_lowercase(),
                serde_json::to_value(&face).unwrap(),
            );
        }
        CardDatabase::from_json_str(&serde_json::to_string(&entries).unwrap()).unwrap()
    }

    fn forest_deck_with_companion(main: usize, companion: Option<&str>) -> PlayerDeckList {
        PlayerDeckList {
            main_deck: std::iter::repeat_n("Forest".to_string(), main).collect(),
            companion: companion.map(str::to_string).into_iter().collect(),
            ..Default::default()
        }
    }

    /// CR 100.2b: a Cube's configured minimum (20, 50) is legal at the real
    /// initialization boundary, and the game it creates carries that rule.
    #[test]
    fn cube_session_minimum_initializes_a_game_without_a_companion() {
        let db = test_db();
        for minimum in [20u16, 50] {
            let config = draft_match_config(u32::from(minimum))
                .unwrap_or_else(|reason| panic!("minimum {minimum} refused: {reason}"));
            let state = GameState::new(config.clone(), 2, 42);
            assert_eq!(
                state.format_config.deck_size,
                engine::types::format::DeckSizeRule::Minimum(minimum)
            );
            let deck = forest_deck_with_companion(usize::from(minimum), None);
            assert_eq!(
                validate_deck_list_seats(
                    &db,
                    &two_seat_list(deck.clone(), deck),
                    &config,
                    Some(MatchType::Bo1),
                    2,
                ),
                None
            );
        }
    }

    /// CR 100.2b + CR 702.139b: with a valid Yorion (twenty more than the
    /// session's minimum) the match initializes; one card short is refused.
    #[test]
    fn cube_session_minimum_initializes_a_game_with_a_valid_yorion() {
        let db = yorion_db();
        for (minimum, deck_size) in [(50u16, 70usize), (20, 40)] {
            let config = draft_match_config(u32::from(minimum)).unwrap();
            let check = |main| {
                let deck = forest_deck_with_companion(main, Some("Yorion, Sky Nomad"));
                validate_deck_list_seats(
                    &db,
                    &two_seat_list(deck.clone(), deck),
                    &config,
                    Some(MatchType::Bo1),
                    2,
                )
            };
            assert_eq!(
                check(deck_size),
                None,
                "minimum {minimum}, deck {deck_size}"
            );
            let refused = check(deck_size - 1).expect("one card short of the Yorion threshold");
            assert!(
                refused[0].contains("not a legal companion"),
                "minimum {minimum}: {refused:?}"
            );
        }
    }

    /// The session's minimum is authorized by the draft-match initializer, not
    /// by the payload: a generic config claiming a sub-40 Limited minimum, with
    /// or without the session-provenance tag, is refused, and the draft
    /// authority itself admits Limited alone.
    #[test]
    fn limited_minimum_without_the_draft_initializer_is_refused() {
        for minimum in [20u16, 39, 50] {
            let mut hand_edited = FormatConfig::limited();
            hand_edited.deck_size = engine::types::format::DeckSizeRule::Minimum(minimum);
            let reason = init_format_config(&hand_edited, None)
                .expect_err("a Limited minimum with Registry provenance must be refused");
            assert!(
                reason.contains("Format config deserialization failed")
                    && reason.contains("deck_size"),
                "{reason}"
            );
            // A payload that forges the session tag is refused at ingress too.
            let forged = FormatConfig::limited()
                .with_draft_session_minimum(minimum)
                .unwrap();
            assert!(init_format_config(&forged, None)
                .expect_err("a payload cannot grant itself the session authority")
                .contains("conferred by a draft match"),);
        }
        let mut standard = FormatConfig::standard();
        standard.deck_size_origin = engine::types::format::DeckSizeOrigin::DraftSession;
        assert!(init_format_config(&standard, None).is_err());
        assert!(init_format_config(&FormatConfig::standard(), Some(20)).is_err());
        assert!(draft_match_config(0).is_err());
        assert!(draft_match_config(u32::from(u16::MAX) + 1).is_err());
    }

    /// CR 100.2b + CR 903.13f(1): a Commander Cube's configured minimum is
    /// conferred by the draft-match initializer on Commander Draft, never below
    /// the format's 60-card floor, and never by a generic payload. The conferred
    /// minimum is the one admission's companion check reads, so it agrees with
    /// the session's submission check.
    #[test]
    fn commander_cube_session_minimum_is_conferred_above_the_registry_floor() {
        let launch = |minimum| {
            resolve_initialize_format_config(
                Some(FormatConfig::commander_draft()),
                4,
                Some(minimum),
            )
        };
        let config = launch(65).expect("a Commander Cube may raise the minimum");
        assert_eq!(
            config.deck_size,
            engine::types::format::DeckSizeRule::Minimum(65)
        );
        assert_eq!(
            engine::game::deck_validation::DeckCompatibilityRequest::default()
                .companion_min_deck_size(&config),
            65,
            "admission measures the session's minimum, not the registry's 60"
        );
        let restored: FormatConfig =
            serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert_eq!(restored, config, "engine-produced state round-trips");
        assert!(launch(60).is_ok());
        assert!(
            launch(59).is_err(),
            "a Cube cannot lower Commander Draft below CR 903.13f(1)'s 60"
        );
        assert!(
            init_format_config(&config, None).is_err(),
            "a generic payload cannot claim the session's authority"
        );
        let mut hand_edited = FormatConfig::commander_draft();
        hand_edited.deck_size = engine::types::format::DeckSizeRule::Minimum(65);
        assert!(
            init_format_config(&hand_edited, None).is_err(),
            "an undeclared Commander Draft minimum is refused"
        );
    }

    #[test]
    fn limited_initializer_seat_validation_accepts_known_short_decks_and_rejects_unresolved() {
        let db = test_db();
        assert!(db.get_face_by_name("Forest").is_some());
        let legal = PlayerDeckList {
            main_deck: std::iter::repeat_n("Forest".to_string(), 40).collect(),
            ..Default::default()
        };
        let short_39 = PlayerDeckList {
            main_deck: std::iter::repeat_n("Forest".to_string(), 39).collect(),
            ..Default::default()
        };
        let custom_20 = PlayerDeckList {
            main_deck: std::iter::repeat_n("Forest".to_string(), 20).collect(),
            ..Default::default()
        };
        let mut unknown_main = legal.clone();
        unknown_main.main_deck[0] = "Unknown Limited Probe".to_string();
        let mut unknown_side = legal.clone();
        unknown_side.sideboard = vec!["Unknown Limited Probe".to_string()];
        let mut unknown_20 = custom_20.clone();
        unknown_20.main_deck[0] = "Unknown Limited Probe".to_string();
        let check = |player, opponent| {
            validate_deck_list_seats(
                &db,
                &two_seat_list(player, opponent),
                &FormatConfig::limited(),
                Some(MatchType::Bo1),
                2,
            )
        };

        assert_eq!(check(legal.clone(), legal.clone()), None);
        assert_eq!(check(short_39.clone(), legal.clone()), None);
        assert_eq!(check(legal.clone(), short_39), None);
        assert_eq!(check(custom_20.clone(), legal.clone()), None);
        assert_eq!(check(legal.clone(), custom_20), None);
        for (seat, player, opponent, reason) in [
            ("Player", unknown_20.clone(), legal.clone(), "Unknown cards"),
            (
                "Player",
                unknown_main.clone(),
                legal.clone(),
                "Unknown cards",
            ),
            (
                "Player",
                unknown_side.clone(),
                legal.clone(),
                "Unknown cards",
            ),
            ("AI opponent", legal.clone(), unknown_20, "Unknown cards"),
            ("AI opponent", legal.clone(), unknown_main, "Unknown cards"),
            ("AI opponent", legal.clone(), unknown_side, "Unknown cards"),
        ] {
            let refused = check(player, opponent).expect("the exact seat must be refused");
            assert!(
                refused
                    .iter()
                    .any(|entry| entry.starts_with(&format!("{seat} deck:"))
                        && entry.contains(reason)),
                "{seat}: {refused:?}"
            );
        }
    }

    /// Establishes separately that the verdict is reached
    /// through the surface the client actually calls — driven through
    /// `validate_deck_list_seats`, the seat loop `initialize_game_impl` runs
    /// at the game-creation boundary, rather than censused from source.
    #[test]
    fn freeform_commander_is_refused_a_land_commander_through_the_seat_validation_loop() {
        let db = test_db();

        // The land commander is refused, with this format's own eligibility
        // reason, behind the loop's own "Player deck: " prefix. This format's
        // absent deck-size floor (`Minimum(0)`) means a 10-card main deck is
        // itself accepted, so eligibility is the only reason in play.
        let land_seat = seat_with_commander(n_plains(10), "Plains");
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &two_seat_list(land_seat.clone(), land_seat.clone()),
                &FormatConfig::freeform_commander(),
                None,
                2,
            ),
            Some(vec![
                "Player deck: Freeform Commander commanders must be cards that can be cast: \
                 Plains"
                    .to_string()
            ]),
        );

        // The paired ACCEPT: a legendary creature commander passes every seat,
        // and the loop returns None.
        let legend_seat = seat_with_commander(n_plains(10), LEGEND_A);
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &two_seat_list(legend_seat.clone(), legend_seat),
                &FormatConfig::freeform_commander(),
                None,
                2,
            ),
            None,
        );

        // The degenerate end: an empty main deck with the same land commander
        // still refuses with the same reason — this format's absent deck-size
        // floor does not exempt the commander slot from eligibility.
        let empty_main_land_seat = seat_with_commander(Vec::new(), "Plains");
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &two_seat_list(empty_main_land_seat.clone(), empty_main_land_seat),
                &FormatConfig::freeform_commander(),
                None,
                2,
            ),
            Some(vec![
                "Player deck: Freeform Commander commanders must be cards that can be cast: \
                 Plains"
                    .to_string()
            ]),
        );

        // The contrast: the SAME land-commander shape refused by Commander
        // with Commander's own eligibility reason — not this format's
        // string. Sized to Commander's exact 100-card requirement (the
        // commander "Plains" is represented/netted against the identically
        // named main-deck entries, so the count is the main deck's own
        // length) so the deck-size reason does not also fire and the vector
        // isolates the eligibility reason alone.
        let commander_sized_land_seat = seat_with_commander(n_plains(100), "Plains");
        assert_eq!(
            validate_deck_list_seats(
                &db,
                &two_seat_list(commander_sized_land_seat.clone(), commander_sized_land_seat,),
                &FormatConfig::commander(),
                None,
                2,
            ),
            Some(vec![
                "Player deck: Commander cards must be legendary creatures or explicitly allow \
                 being a commander: Plains"
                    .to_string()
            ]),
        );
    }

    fn printing_entry(set_code: &str) -> engine::types::card_printing::DeckPrinting {
        use engine::types::card_printing::{CardPrinting, DeckPrinting, DeckSection};
        DeckPrinting {
            section: DeckSection::MainDeck,
            name: "Plains".to_string(),
            count: 1,
            printing: CardPrinting::owner(set_code, "1"),
        }
    }

    fn seat_with_printings(
        printings: Vec<engine::types::card_printing::DeckPrinting>,
    ) -> PlayerDeckList {
        PlayerDeckList {
            printings,
            ..Default::default()
        }
    }

    /// P2-V6 (D8): the WASM initialize half applies the engine's printings bound to
    /// EVERY seat, labelling the refusal with the seat it came from.
    #[test]
    fn printings_bound_is_applied_to_every_seat_with_its_label() {
        let oversized = || seat_with_printings(vec![printing_entry(&"s".repeat(33))]);
        // Invalid but in-bounds annotations: the reach guard that the `None` below is
        // a real acceptance of a non-empty sidecar, not a loop over empty seats.
        let invalid_in_bounds = || {
            seat_with_printings(vec![
                printing_entry(""),
                printing_entry("M\u{0}21"),
                printing_entry("ZZZ"),
            ])
        };
        let all_in_bounds = DeckList {
            player: invalid_in_bounds(),
            opponent: invalid_in_bounds(),
            ai_decks: vec![invalid_in_bounds(), invalid_in_bounds()],
            ..Default::default()
        };
        assert_eq!(deck_list_printings_violations(&all_in_bounds), None);

        let violation = |reason_seat: &str| {
            Some(vec![format!(
                "{reason_seat} deck: printings[0].printing.set_code must be at most 32 bytes"
            )])
        };
        let on_ai_player_3 = DeckList {
            ai_decks: vec![invalid_in_bounds(), oversized()],
            ..all_in_bounds.clone()
        };
        assert_eq!(
            deck_list_printings_violations(&on_ai_player_3),
            violation("AI player 3")
        );
        let on_opponent = DeckList {
            opponent: oversized(),
            ..all_in_bounds.clone()
        };
        assert_eq!(
            deck_list_printings_violations(&on_opponent),
            violation("AI opponent")
        );
        let on_player = DeckList {
            player: oversized(),
            ..all_in_bounds.clone()
        };
        assert_eq!(
            deck_list_printings_violations(&on_player),
            violation("Player")
        );
    }

    /// A valid element followed by invalid annotations, the array `lobby-broker`'s
    /// frame tests (P2-V4) use too: none of them is resource abuse.
    fn invalid_annotations() -> serde_json::Value {
        serde_json::json!([
            { "section": "main_deck", "name": "Plains", "count": 1,
              "printing": { "set_code": "M21", "collector_number": "1" } },
            { "section": "mystery_zone", "name": "Plains", "count": 1,
              "printing": { "set_code": "M21", "collector_number": "1" } },
            0,
            { "section": "main_deck", "name": "Plains", "count": "one",
              "printing": { "set_code": "M21", "collector_number": "1" } },
            { "section": "main_deck", "name": "", "count": 1,
              "printing": { "set_code": "", "collector_number": "" } },
            { "section": "main_deck", "name": "Bad\nName", "count": 1,
              "printing": { "set_code": "M21", "collector_number": "1" } },
            { "section": "main_deck", "name": "No Such Card Anywhere", "count": 1,
              "printing": { "set_code": "M21", "collector_number": "1" } },
            { "section": "main_deck", "name": "Plains", "count": 0,
              "printing": { "set_code": "M21", "collector_number": "1" } },
        ])
    }

    /// P2-V13: the P2P admission export's engine verdict applies the decode-time
    /// entry cap and the byte caps, and admits a guest deck with no sidecar.
    #[test]
    fn admission_check_applies_the_entry_cap_and_the_byte_caps() {
        let check = check_printings_bounds::<serde_json::Value>;

        // Reach guards: the same helper admits invalid annotations (the decoder ran
        // and the check passed them) and a deck with no `printings` key (`null`).
        assert!(check(invalid_annotations()).is_ok());
        assert!(check(serde_json::Value::Null).is_ok());
        assert!(check(serde_json::json!(vec![0; 2048])).is_ok());

        // Decode-time cap: 2049 elements the lenient decoder would drop. It surfaces as
        // the decoder's own error (a JS `Error` object on the real path), not a string.
        let err = check(serde_json::json!(vec![0; 2049])).unwrap_err();
        assert!(matches!(err, PrintingsRefusal::Decode(_)), "{err}");
        assert!(
            err.to_string()
                .contains("printings must contain at most 2048 entries"),
            "{err}"
        );

        // Byte cap: fails if the `validate_deck_printings_bounds` line is removed,
        // because the decoder alone admits it.
        let long_code = serde_json::json!([{
            "section": "main_deck", "name": "Plains", "count": 1,
            "printing": { "set_code": "s".repeat(33), "collector_number": "1" },
        }]);
        let err = check(long_code).unwrap_err();
        assert!(
            matches!(&err, PrintingsRefusal::Bounds(reason)
                if reason == "printings[0].printing.set_code must be at most 32 bytes"),
            "{err}"
        );
    }
}

/// CR 118.9b: a graveyard permission's required casting method survives the P2P
/// host's own resume path, not only the persisted-state decoder. Tenacious
/// Underdog's "using its blitz ability" permission, with its printed {1}{B}
/// affordable and its blitz not: the host exports the trusted envelope, a fresh
/// engine resumes it through `resume_multiplayer_host_state`, and the resumed
/// host still carries `required_cast_keyword == Some(Blitz)` and still refuses
/// the printed cast, exactly as a host that was never interrupted.
#[cfg(test)]
mod graveyard_cast_method_host_resume_tests {
    use super::*;
    use engine::game::scenario::{GameScenario, P0};
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::statics::StaticMode;

    const UNDERDOG: &str = "Blitz\u{2014}{2}{B}{B}, Pay 2 life. (If you cast this spell for its blitz cost, it gains haste and \"When this creature dies, draw a card.\" Sacrifice it at the beginning of the next end step.)\nYou may cast this card from your graveyard using its blitz ability.";

    fn underdog_with_only_the_printed_cost_affordable() -> (GameState, ObjectId) {
        let parsed = engine::parser::oracle::parse_oracle_text(
            UNDERDOG,
            "Tenacious Underdog",
            &[],
            &["Creature".into()],
            &["Human".into(), "Warrior".into()],
        );
        let blitz = parsed
            .extracted_keywords
            .iter()
            .find(|k| matches!(k, Keyword::Blitz(_)))
            .expect("blitz parses")
            .clone();
        let rider = parsed.statics.first().expect("the rider parses").clone();
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::PreCombatMain);
        let dog = s
            .add_creature_to_graveyard(P0, "Tenacious Underdog", 3, 2)
            .with_static_definition(rider)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black],
            })
            .with_keyword(blitz)
            .id();
        s.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, Vec::new()))
                .collect(),
        );
        let mut state = s.build().state().clone();
        state.players[0].life = 1;
        (state, dog)
    }

    fn attempt_printed_cast(state: &mut GameState, dog: ObjectId) -> serde_json::Value {
        let required = state.objects[&dog]
            .static_definitions
            .as_slice()
            .iter()
            .find_map(|def| match def.mode {
                StaticMode::GraveyardCastPermission {
                    required_cast_keyword,
                    ..
                } => Some(format!("{required_cast_keyword:?}")),
                _ => None,
            });
        let card_id = state.objects[&dog].card_id;
        let cast = engine::game::engine::apply_as_current(
            state,
            GameAction::CastSpell {
                object_id: dog,
                card_id,
                targets: vec![],
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        );
        serde_json::json!({
            "required": required,
            "cast_accepted": cast.is_ok(),
            "zone": format!("{:?}", state.objects[&dog].zone),
            "pool": state.players[0].mana_pool.total(),
            "life": state.players[0].life,
        })
    }

    #[test]
    fn a_blitz_only_permission_resumed_by_the_p2p_host_still_refuses_the_printed_cast() {
        let (paused, dog) = underdog_with_only_the_printed_cost_affordable();

        let mut uninterrupted = paused.clone();
        let expected = attempt_printed_cast(&mut uninterrupted, dog);
        assert_eq!(
            expected["required"], "Some(Blitz)",
            "reach guard: {expected}"
        );
        assert_eq!(expected["cast_accepted"], false, "{expected}");
        assert_eq!(expected["zone"], "Graveyard", "{expected}");

        let mut exported = paused.clone();
        exported.capture_rng_word_pos();
        let json = serde_json::to_string(&TrustedGameStateEnvelope::capture(exported))
            .expect("the host exports its state");
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        resume_multiplayer_host_state_inner(&json).expect("the P2P host resumes");
        let resumed =
            with_state_mut(|state| attempt_printed_cast(state, dog)).expect("a live game");
        clear_game_state();
        set_multiplayer_mode(false);

        assert_eq!(
            resumed, expected,
            "the resumed host keeps the method and refuses the printed cast"
        );
    }
}

/// #9248 RT-2's P2P leg: an activation paused at its target-settlement
/// election (CR 601.2c + CR 601.2f + CR 602.2b) survives the P2P host's own
/// resume path, not just the persisted-state decoder: the host exports the
/// trusted envelope, a fresh engine resumes it through
/// `resume_multiplayer_host_state` (its separate `restore_runtime` hook and
/// finalization), and the caster's non-default order then locks the same cost,
/// on the same targets, with the same stack entry and activation journal as a
/// host that was never interrupted.
#[cfg(test)]
mod settlement_election_host_resume_tests {
    use super::*;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::ability::TargetRef;
    use engine::types::game_state::{TrustedGameStateEnvelope, WaitingFor};
    use engine::types::mana::{ManaColor, ManaUnit};
    use engine::types::phase::Phase;

    const HOJO: &str = "The first activated ability you activate during your turn that targets a creature you control costs {2} less to activate.";
    const GROUNDS: &str = "Activated abilities of creatures you control cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.";

    /// `{3}` under Hojo's unfloored `-2` and a floored `-2`, targeting your own
    /// creature: the orders lock `{0}` and `{1}`. Paused at that election.
    fn paused_at_settlement_election() -> (GameState, ObjectId) {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::PreCombatMain);
        s.add_artifact_from_oracle(P0, "Training Grounds", GROUNDS);
        s.add_creature_from_oracle(P0, "Professor Hojo", 2, 2, HOJO);
        let own = s.add_creature(P0, "Own", 1, 1).id();
        s.add_creature(P1, "Bear", 2, 2);
        let src = s
            .add_creature_from_oracle(P0, "Tapper", 2, 2, "{3}: Tap target creature.")
            .id();
        s.with_mana_pool(
            P0,
            (0..5)
                .map(|_| ManaUnit::new(ManaColor::Blue.into(), ObjectId(0), false, Vec::new()))
                .collect(),
        );
        let mut state = s.build().state().clone();
        state.objects.get_mut(&src).unwrap().has_summoning_sickness = false;
        engine::game::engine::apply_as_current(
            &mut state,
            GameAction::ActivateAbility {
                source_id: src,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("the activation starts");
        engine::game::engine::apply_as_current(
            &mut state,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(own)],
            },
        )
        .expect("targets settle");
        assert!(
            matches!(state.waiting_for, WaitingFor::OrderCostReductions { .. }),
            "reach guard: paused at the settlement election, got {:?}",
            state.waiting_for
        );
        (state, own)
    }

    /// The costlier order, then priority passes until the activation is on the
    /// stack and paid. Returns what the comparison reads.
    fn elect_costlier(state: &mut GameState) -> serde_json::Value {
        let WaitingFor::OrderCostReductions { outcomes, .. } = state.waiting_for.clone() else {
            panic!("expected the election, got {:?}", state.waiting_for);
        };
        let costly = outcomes
            .iter()
            .find(|o| o.locked_cost.mana_value() == 1)
            .expect("the {1} order");
        engine::game::engine::apply_as_current(
            state,
            GameAction::OrderCostReductions {
                order: costly.order.clone(),
                hybrid_announcement: Vec::new(),
            },
        )
        .expect("the election resumes");
        for _ in 0..4 {
            if matches!(state.waiting_for, WaitingFor::ManaPayment { .. }) {
                engine::game::engine::apply_as_current(state, GameAction::PassPriority)
                    .expect("mana payment");
            }
        }
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        serde_json::json!({
            "pool": state.players[0].mana_pool.total(),
            "stack": serde_json::to_value(&state.stack).unwrap(),
            "journal": serde_json::to_value(&state.abilities_activated_this_turn_by_player)
                .unwrap(),
        })
    }

    #[test]
    fn a_settlement_election_resumed_by_the_p2p_host_prices_like_an_uninterrupted_host() {
        let (paused, own) = paused_at_settlement_election();

        // The uninterrupted host.
        let mut uninterrupted = paused.clone();
        let expected = elect_costlier(&mut uninterrupted);
        assert_eq!(
            expected["pool"], 4,
            "reach guard: the elected {{1}} was paid"
        );
        let placed = uninterrupted.stack.back().expect("placed");
        let engine::types::game_state::StackEntryKind::ActivatedAbility { ability, .. } =
            &placed.kind
        else {
            panic!("an activated ability");
        };
        assert_eq!(ability.targets, vec![TargetRef::Object(own)]);

        // The P2P host: export, then resume on a fresh engine.
        let mut exported = paused.clone();
        exported.capture_rng_word_pos();
        let json = serde_json::to_string(&TrustedGameStateEnvelope::capture(exported))
            .expect("the host exports its state");
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        resume_multiplayer_host_state_inner(&json).expect("the P2P host resumes");
        let resumed = with_state_mut(elect_costlier).expect("a live game");
        clear_game_state();
        set_multiplayer_mode(false);

        assert_eq!(
            resumed, expected,
            "the resumed host locks and places the same activation"
        );
    }
}

/// A contest in flight when a state is imported from another page or worker: its
/// deadlines belong to a host clock that does not survive, and `observe` never moves
/// backwards, so continuing it would freeze it until the new clock caught up. Both
/// restore authorities settle it as cancelled instead, through the ordinary
/// settlement, so the game resumes with the parked continuation run exactly once.
#[cfg(test)]
mod contest_restore_tests {
    use super::*;
    use engine::game::contest::{advance_contest, contest_click, start_contest};
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::contest::ContestConfig;
    use engine::types::game_state::{TrustedGameStateEnvelope, WaitingFor};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    const EYE_TO_EYE: &str = "You and target creature's controller have a staring contest. If you win, destroy that creature.";
    /// A host clock far ahead of any fresh `performance.now()`.
    const OLD_EPOCH_MS: u64 = 4_000_000_000;

    /// A REAL Eye to Eye cast, parked on its contest and mid-click on an old clock.
    fn exported_contest(phase_to_reach: &str) -> (String, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = scenario.add_vanilla(P1, 2, 2);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Eye to Eye", true, EYE_TO_EYE)
            .id();
        let mut runner = scenario.build();
        runner.cast(spell).target_objects(&[victim]).resolve();
        let mut state = runner.state().clone();

        let config = ContestConfig::default();
        let mut events = Vec::new();
        start_contest(&mut state, config, OLD_EPOCH_MS, &mut events);
        if phase_to_reach == "Active" {
            advance_contest(&mut state, OLD_EPOCH_MS + config.countdown_ms, &mut events);
            let WaitingFor::PhysicalContest { contest, .. } = &state.waiting_for else {
                panic!("reach guard: still in the contest");
            };
            let id = contest.id;
            contest_click(
                &mut state,
                id,
                P0,
                1,
                OLD_EPOCH_MS + config.countdown_ms + 10,
                &mut events,
            );
        }
        let WaitingFor::PhysicalContest { contest, .. } = &state.waiting_for else {
            panic!("reach guard: the contest must be in flight when exported");
        };
        assert!(
            contest.clock_ms >= OLD_EPOCH_MS,
            "reach guard: the contest carries the old epoch"
        );
        state.capture_rng_word_pos();
        (
            serde_json::to_string(&TrustedGameStateEnvelope::capture(state))
                .expect("the host exports its state"),
            victim,
        )
    }

    fn assert_settled_as_cancelled(victim: ObjectId) {
        with_state(|state| {
            assert!(
                !matches!(state.waiting_for, WaitingFor::PhysicalContest { .. }),
                "the imported contest must not be left waiting on a dead clock"
            );
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "the game must carry on: {:?}",
                state.waiting_for
            );
            // Cancelled is not a win: the rider's consequence does not fire, and it
            // does not fire twice either.
            assert_eq!(state.objects[&victim].zone, Zone::Battlefield);
            assert!(state.stack.is_empty());
            state.refuse_exhausted_rules_journal().unwrap();
        })
        .expect("a live game");
    }

    fn contest_at_restore_limit(phase: &str) -> String {
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let (json, _) = exported_contest(phase);
        let mut save: serde_json::Value = serde_json::from_str(&json).unwrap();
        let limit = u64::MAX - engine::types::resolved_commands::RESTORE_ORDINAL_RESERVE;
        save["state"]["resolved_rules_journal"]["next_command_ordinal"] = limit.into();
        let json = save.to_string();
        let admitted = decode_and_rehydrate_restored_game_state(&json, |state| {
            state.rehydrate_rng();
            Ok(())
        })
        .expect("the shared decoder still admits the parked contest")
        .state;
        assert!(matches!(
            admitted.waiting_for,
            WaitingFor::PhysicalContest { .. }
        ));
        assert_eq!(
            admitted.resolved_rules_journal.next_command_ordinal().0,
            limit
        );
        json
    }

    #[test]
    fn local_restore_refuses_a_contest_that_spends_the_restore_reserve() {
        for phase in ["Preparing", "Active"] {
            let json = contest_at_restore_limit(phase);
            let mut live = GameState::new_two_player(17);
            live.state_revision = 41;
            install_game_state(Some(live));
            let installation = LOCAL_INSTALLATION.with(|slot| slot.get().unwrap());
            let error = restore_game_state_inner(&json).expect_err("settlement spent the reserve");
            assert!(
                error.contains("resolved-rules journal is exhausted"),
                "{error}"
            );
            assert_eq!(
                LOCAL_INSTALLATION.with(|slot| slot.get()),
                Some(installation)
            );
            assert_eq!(
                with_state(|s| (s.rng_seed, s.state_revision)).unwrap(),
                (17, 41)
            );
            assert!(!is_multiplayer_mode());
            clear_game_state();
        }
    }

    #[test]
    fn host_resume_refuses_a_contest_that_spends_the_restore_reserve() {
        for phase in ["Preparing", "Active"] {
            let json = contest_at_restore_limit(phase);
            let error = resume_multiplayer_host_state_inner(&json)
                .expect_err("settlement spent the reserve");
            assert!(
                error.contains("resolved-rules journal is exhausted"),
                "{error}"
            );
            assert!(!game_state_present());
            assert!(!is_multiplayer_mode());
        }
    }

    fn assert_settled_save_reloads(victim: ObjectId) {
        assert_settled_as_cancelled(victim);
        let json = with_state_mut(serialize_trusted_game_state)
            .unwrap()
            .unwrap();
        clear_game_state();
        set_multiplayer_mode(false);
        restore_game_state_inner(&json).expect("the settled save remains playable");
        assert_settled_as_cancelled(victim);
    }

    #[test]
    fn a_trusted_import_cancels_an_in_flight_contest_through_both_restore_owners() {
        for phase in ["Preparing", "Active"] {
            let (json, victim) = exported_contest(phase);

            clear_game_state();
            set_multiplayer_mode(false);
            load_minimal_test_card_database();
            restore_game_state_inner(&json).expect("the local restore imports");
            assert_settled_save_reloads(victim);

            clear_game_state();
            set_multiplayer_mode(false);
            load_minimal_test_card_database();
            resume_multiplayer_host_state_inner(&json).expect("the P2P host resumes");
            assert_settled_save_reloads(victim);

            clear_game_state();
            set_multiplayer_mode(false);
        }
    }
}

/// The local contest host's per-tick ordering, driven through the same
/// `run_contest_drive` that `drive_contest_js` runs. `#[cfg(test)]`, not
/// `wasm32`-gated: the JS marshalling around it cannot run natively, the engine
/// ordering inside it can.
#[cfg(test)]
mod contest_drive_tests {
    use super::*;
    use engine::types::contest::{
        ContestConfig, ContestKind, ContestLossReason, ContestOutcome, ContestResult, ContestState,
    };
    use engine::types::game_state::WaitingFor;

    const CONTEST: u64 = 7;
    const CONTROLLER: PlayerId = PlayerId(0);
    const OPPONENT: PlayerId = PlayerId(1);

    fn parked_contest() -> GameState {
        let mut state = GameState::new_two_player(1);
        state.waiting_for = WaitingFor::PhysicalContest {
            contest: Box::new(ContestState::new(
                CONTEST,
                ContestKind::Staring,
                CONTROLLER,
                OPPONENT,
                ContestConfig::default(),
            )),
            source_id: ObjectId(1),
        };
        state
    }

    fn tick(
        state: &mut GameState,
        now: u64,
        away: &[PlayerId],
        clicks: Vec<ContestClickInput>,
    ) -> ContestDriveOutcome {
        run_contest_drive(
            state,
            now,
            &[],
            away,
            clicks,
            &mut phase_ai::contest::AiContestants::default(),
            &mut ChaCha20Rng::seed_from_u64(1),
        )
    }

    fn click(player: PlayerId, seq: u32, at_ms: f64) -> ContestClickInput {
        ContestClickInput {
            contest: CONTEST,
            player: player.0,
            seq,
            at_ms,
        }
    }

    fn resolved(outcome: &ContestDriveOutcome) -> Option<ContestResult> {
        outcome.events.iter().find_map(|event| match event {
            GameEvent::PhysicalContestResolved { result, .. } => Some(*result),
            _ => None,
        })
    }

    /// GO at 3000, both deadlines at 5000. The controller's click is stamped 4999, but
    /// the host's tick is delivered at 5151 — past the opponent's recovery window and,
    /// judged against the OLD deadlines, past the controller's too. Processed in the
    /// order it happened, the click extends the controller's deadline and only the
    /// opponent has lapsed; judging the tick first would tie the contest and reject the
    /// click.
    #[test]
    fn a_click_stamped_before_a_delayed_tick_is_judged_before_that_tick() {
        let mut state = parked_contest();
        tick(&mut state, 0, &[], vec![]);
        tick(&mut state, 3_000, &[], vec![]);

        let outcome = tick(&mut state, 5_151, &[], vec![click(CONTROLLER, 1, 4_999.0)]);

        assert_eq!(outcome.step, "Settled");
        assert_eq!(
            resolved(&outcome),
            Some(ContestResult::Outcome(ContestOutcome::Decided {
                winner: CONTROLLER,
                loser: OPPONENT,
                reason: ContestLossReason::Inactivity,
            })),
            "the on-time click must win the contest, not be rejected into a tie"
        );
    }

    /// Reach guard for the discriminator above: with no click the same delayed tick
    /// IS a tie, so the click is what changed the result.
    #[test]
    fn the_same_delayed_tick_without_the_click_is_a_tie() {
        let mut state = parked_contest();
        tick(&mut state, 0, &[], vec![]);
        tick(&mut state, 3_000, &[], vec![]);

        let outcome = tick(&mut state, 5_151, &[], vec![]);

        assert_eq!(
            resolved(&outcome),
            Some(ContestResult::Outcome(ContestOutcome::Tie))
        );
    }

    /// A real disconnect edge is still observed at the tick and pauses the contest.
    #[test]
    fn a_seat_reported_away_pauses_the_contest() {
        let mut state = parked_contest();
        tick(&mut state, 0, &[], vec![]);
        tick(&mut state, 3_000, &[], vec![]);

        let outcome = tick(&mut state, 3_500, &[OPPONENT], vec![]);

        assert_eq!(outcome.step, "Updated");
        let WaitingFor::PhysicalContest { contest, .. } = &state.waiting_for else {
            panic!("the contest is still running while a seat is away");
        };
        assert!(contest.paused_since_ms.is_some());
    }
}

/// GH #1507 browser-host takeback: real boards installed through the P2P host's
/// own resume (which claims the engine) and driven through the exports'
/// natively-callable bodies.
#[cfg(test)]
mod hosted_takeback_tests {
    use super::*;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::types::ability::TargetRef;
    use engine::types::actions::{ResolveAllConsentDecision, ResolveAllScope};
    use engine::types::game_state::{CastPaymentMode, PlayerDeckPool};
    use engine::types::interaction::{
        InteractionAvailability, InteractionResponse, PreviewRequestId,
    };
    use engine::types::mana::{ManaColor, ManaCostShard};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    const P4: PlayerId = PlayerId(4);
    const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
    const EARTHQUAKE: &str =
        "Earthquake deals X damage to each creature without flying and each player.";
    const NO_PREVIOUS: &str = "There is no previous action of yours to take back";
    const NOT_ASKED: &str = "Only the players asked to approve this takeback may respond";

    fn add_bolt(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
        scenario
            .add_spell_to_hand_from_oracle(owner, "Lightning Bolt", true, LIGHTNING_BOLT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .id()
    }

    fn add_earthquake(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
        scenario
            .add_spell_to_hand_from_oracle(owner, "Earthquake", false, EARTHQUAKE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            })
            .id()
    }

    fn cast_action(state: &GameState, spell: ObjectId) -> GameAction {
        GameAction::CastSpell {
            object_id: spell,
            card_id: state.objects[&spell].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        }
    }

    /// The answer to the current cast prompt, or `None` once the spell is on the stack.
    fn cast_prompt_answer(
        state: &GameState,
        x: u32,
        target: &Option<TargetRef>,
    ) -> Option<GameAction> {
        match state.waiting_for {
            WaitingFor::ChooseXValue { .. } => Some(GameAction::ChooseX { value: x }),
            WaitingFor::TargetSelection { .. } => Some(GameAction::ChooseTarget {
                target: target.clone(),
            }),
            _ => None,
        }
    }

    /// Board setup through the reducer, before the board is hosted.
    fn setup_cast(runner: &mut GameRunner, spell: ObjectId, x: u32, target: Option<TargetRef>) {
        let cast = cast_action(runner.state(), spell);
        runner.act(cast).expect("the spell is castable");
        while let Some(answer) = cast_prompt_answer(runner.state(), x, &target) {
            runner
                .act(answer)
                .expect("the cast prompt accepts the answer");
        }
    }

    fn setup_pass(runner: &mut GameRunner, expected: PlayerId) {
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: expected }
        );
        runner.act(GameAction::PassPriority).expect("priority pass");
    }

    fn hand_turn_to(runner: &mut GameRunner, player: PlayerId) {
        let state = runner.state_mut();
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
    }

    /// A multi-seat board needs a format whose seat range admits it to be hosted.
    fn free_for_all(runner: GameRunner) -> GameState {
        let mut state = runner.state().clone();
        state.format_config = FormatConfig::free_for_all();
        state
    }

    /// Bolt-3H: P0, P1 and P2 human, P3 AI. P1's Lightning Bolt removed P2 (3 life),
    /// P1 and P3 passed, and P0 holds priority.
    fn bolt_3h() -> GameState {
        let mut scenario = GameScenario::new_n_player(4, 11);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P2, 3).with_life(P0, 20);
        scenario.add_basic_land(P1, ManaColor::Red);
        scenario.add_basic_land(P1, ManaColor::Red);
        let bolt = add_bolt(&mut scenario, P1);
        add_bolt(&mut scenario, P1);
        let mut runner = scenario.build();
        hand_turn_to(&mut runner, P1);
        setup_cast(&mut runner, bolt, 0, Some(TargetRef::Player(P2)));
        for seat in [P1, P2, P3, P0] {
            setup_pass(&mut runner, seat);
        }
        assert_eq!(runner.state().eliminated_players, vec![P2]);
        setup_pass(&mut runner, P1);
        setup_pass(&mut runner, P3);
        free_for_all(runner)
    }

    /// Quake-5: P0, P1 and P2 human at 3 life, P3 and P4 AI. P1's Bolt removed P2;
    /// P1's Earthquake with X=3 is on the stack and P0 holds priority.
    fn quake_5() -> GameState {
        let mut scenario = GameScenario::new_n_player(5, 13);
        scenario.at_phase(Phase::PreCombatMain);
        for seat in [P0, P1, P2] {
            scenario.with_life(seat, 3);
        }
        for _ in 0..5 {
            scenario.add_basic_land(P1, ManaColor::Red);
        }
        let bolt = add_bolt(&mut scenario, P1);
        let quake = add_earthquake(&mut scenario, P1);
        let mut runner = scenario.build();
        hand_turn_to(&mut runner, P1);
        setup_cast(&mut runner, bolt, 0, Some(TargetRef::Player(P2)));
        for seat in [P1, P2, P3, P4, P0] {
            setup_pass(&mut runner, seat);
        }
        assert_eq!(runner.state().eliminated_players, vec![P2]);
        setup_cast(&mut runner, quake, 3, None);
        for seat in [P1, P3, P4] {
            setup_pass(&mut runner, seat);
        }
        free_for_all(runner)
    }

    /// Quad-3H: P0, P1 and P2 human, P3 AI, all at 20; P0 holds priority, empty stack.
    fn quad_3h() -> GameState {
        let mut scenario = GameScenario::new_n_player(4, 19);
        scenario.at_phase(Phase::PreCombatMain);
        free_for_all(scenario.build())
    }

    /// Duel-AI: P0 human with one Mountain and Lightning Bolt, P1 AI at 3 life.
    fn duel_ai() -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new_n_player(2, 17);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 3);
        scenario.add_basic_land(P0, ManaColor::Red);
        let bolt = add_bolt(&mut scenario, P0);
        (scenario.build(), bolt)
    }

    fn game_one_of_bo3(state: &mut GameState) {
        state.match_config.match_type = MatchType::Bo3;
        state.game_number = 1;
    }

    /// Duel-AI in game 1 of a Bo3, saved with a legacy Resolve All Ready latch over
    /// P0's Lightning Bolt at P1: the host's resume resolves it and game 2 begins.
    fn duel_ai_ready() -> GameState {
        let (mut runner, bolt) = duel_ai();
        game_one_of_bo3(runner.state_mut());
        runner.state_mut().deck_pools = [P0, P1]
            .map(|player| PlayerDeckPool {
                player,
                ..PlayerDeckPool::default()
            })
            .to_vec();
        setup_cast(&mut runner, bolt, 0, Some(TargetRef::Player(P1)));
        let mut state = runner.state().clone();
        apply(
            &mut state,
            P0,
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Shared,
            },
        )
        .expect("the priority holder may begin Resolve All consent");
        let WaitingFor::ResolveAllConsent { epoch, .. } = state.waiting_for else {
            panic!("expected a consent prompt, got {:?}", state.waiting_for);
        };
        state
            .resolve_all_consent_run
            .as_mut()
            .expect("the pending run exists")
            .auto_pass_baseline = None;
        apply(
            &mut state,
            P1,
            GameAction::RespondResolveAllConsent {
                epoch,
                decision: ResolveAllConsentDecision::Grant,
            },
        )
        .expect("the legacy wire path grants");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        state
    }

    fn export(mut state: GameState) -> String {
        state.capture_rng_word_pos();
        serde_json::to_string(&TrustedGameStateEnvelope::capture(state))
            .expect("the host exports its state")
    }

    /// Installs `state` through the production P2P host resume, which claims the engine.
    fn host(state: GameState) -> RestoredStackAutomationPresentation {
        let json = export(state);
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        let presentation =
            resume_multiplayer_host_state_inner(&json).expect("the P2P host resumes");
        assert!(is_multiplayer_mode());
        presentation
    }

    fn installed() -> GameState {
        with_installed_state(GameState::clone).expect("a game is installed")
    }

    fn submit(actor: PlayerId, action: GameAction) -> SubmittedAction {
        submit_action_inner(actor, action).expect("a game is installed")
    }

    /// Submits an action that must apply; returns the vote it ended, if any.
    fn applied(actor: PlayerId, action: GameAction) -> Option<TakebackNotice> {
        let shown = format!("{action:?}");
        match submit(actor, action) {
            SubmittedAction::Applied { takeback, .. } => takeback,
            SubmittedAction::Rejected { rejection } => {
                panic!("{actor:?} {shown} was rejected: {rejection:?}")
            }
        }
    }

    fn pass(actor: PlayerId) {
        assert_eq!(
            installed().waiting_for,
            WaitingFor::Priority { player: actor }
        );
        assert_eq!(applied(actor, GameAction::PassPriority), None);
    }

    fn concede(player: PlayerId) -> Option<TakebackNotice> {
        applied(player, GameAction::Concede { player_id: player })
    }

    fn cast(caster: PlayerId, spell: ObjectId, target: TargetRef) {
        applied(caster, cast_action(&installed(), spell));
        let target = Some(target);
        while let Some(answer) = cast_prompt_answer(&installed(), 0, &target) {
            applied(caster, answer);
        }
    }

    fn request(actor: PlayerId, ai: &[PlayerId]) -> TakebackReply {
        request_takeback_inner(actor, ai.to_vec()).expect("a game is installed")
    }

    fn respond(actor: PlayerId, approve: bool, ai: &[PlayerId]) -> TakebackReply {
        respond_takeback_inner(actor, approve, ai.to_vec()).expect("a game is installed")
    }

    fn cancel(actor: PlayerId) -> TakebackReply {
        cancel_takeback_inner(actor).expect("a game is installed")
    }

    fn notice(resolution: TakebackResolution, resolved_by: Option<PlayerId>) -> TakebackNotice {
        TakebackNotice {
            resolution,
            resolved_by,
        }
    }

    fn resolved(resolution: TakebackResolution, resolved_by: Option<PlayerId>) -> TakebackReply {
        TakebackReply::Resolved(notice(resolution, resolved_by))
    }

    fn vote(requester: PlayerId, voters: &[PlayerId]) -> TakebackVote {
        TakebackVote {
            requester,
            voters: voters.to_vec(),
        }
    }

    fn rejected(reason: &str) -> TakebackReply {
        TakebackReply::Rejected {
            reason: reason.to_string(),
        }
    }

    fn not_allowed() -> ActionRejection {
        ActionRejection::new(ActionRejectionCode::ActionNotAllowed)
    }

    /// `viewer`'s live progress witness (server-core's `live_witness`).
    fn witness(viewer: PlayerId) -> InteractionSubmission {
        let state = installed();
        let filtered = filter_state_for_viewer(&state, viewer);
        match engine::game::interaction::derive_viewer_interaction(&state, &filtered, viewer)
            .availability
        {
            InteractionAvailability::ProgressAvailable { witness } => witness,
            other => panic!("{viewer:?} has no progress witness: {other:?}"),
        }
    }

    fn preview_of(witness: InteractionSubmission) -> InteractionPreviewRequest {
        InteractionPreviewRequest {
            request_id: PreviewRequestId("takeback".to_string()),
            interaction_id: witness.interaction_id,
            response: witness.response,
        }
    }

    fn token_for(seat: PlayerId) -> Option<String> {
        issue_ai_proposal_token(AiDecisionContract::issue(&installed(), seat))
    }

    fn token_live(token: &str) -> bool {
        AI_PROPOSALS.with(|registry| registry.borrow().proposal(token).is_some())
    }

    fn life(state: &GameState, player: PlayerId) -> i32 {
        state.players[player.0 as usize].life
    }

    /// Bolt-3H hosted, P0 passed, and P0's vote open.
    fn bolt_3h_with_p0_vote_open() {
        host(bolt_3h());
        pass(P0);
        assert_eq!(
            request(P0, &[P3]),
            TakebackReply::Requested(vote(P0, &[P1]))
        );
    }

    /// CR 733.2a: the key proposal body mints an AI seat's due key, its submission applies for a
    /// seat that owns no decision, and nothing is minted once the seat holds its own turns or
    /// while a hosted takeback vote is open.
    #[test]
    fn an_ai_loop_key_proposal_is_minted_submitted_and_withheld() {
        use engine::types::game_state::{LoopDetectionMode, LoopRecordingKey};
        use engine::types::phase::PhaseStopScope;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut state = scenario.build().state().clone();
        state.loop_detection = LoopDetectionMode::Tournament;
        host(state);
        let own_turns = GameAction::SetLoopRecordingKey {
            key: LoopRecordingKey::Held {
                scope: PhaseStopScope::OwnTurn,
            },
        };
        let proposal = ai_loop_key_proposal(&[1])
            .expect("a game is installed")
            .expect("P1's hold is due");
        assert_eq!(proposal["actor"], 1);
        assert_eq!(
            proposal["action"],
            serde_json::to_value(&own_turns).unwrap()
        );
        let token = proposal["token"].as_str().expect("a token").to_string();
        assert!(matches!(
            submit_ai_action_proposal_inner(&token, P1, own_turns),
            AiProposalSubmission::Applied { .. }
        ));
        assert_eq!(
            installed().loop_keys_held,
            [(P1, PhaseStopScope::OwnTurn)].into()
        );
        assert_eq!(ai_loop_key_proposal(&[1]), Ok(None));

        bolt_3h_with_p0_vote_open();
        with_installed_state_mut(|state| {
            state.loop_detection = LoopDetectionMode::Tournament;
        })
        .expect("a game is installed");
        assert!(
            phase_ai::auto_play::due_loop_recording_key(
                &installed(),
                &std::collections::HashSet::from([P3])
            )
            .is_some(),
            "reach: P3's hold is due"
        );
        assert_eq!(ai_loop_key_proposal(&[3]), Ok(None));
    }

    /// CR 733.2a: a key is live input, so the host admits it during an open vote; a declined
    /// vote leaves the release standing. Every other action stays frozen.
    #[test]
    fn a_release_during_an_open_vote_is_applied() {
        use engine::types::game_state::{LoopDetectionMode, LoopRecordingKey};
        use engine::types::phase::PhaseStopScope;

        for mode in [
            LoopDetectionMode::Tournament,
            LoopDetectionMode::Interactive,
        ] {
            let mut state = bolt_3h();
            state.loop_detection = mode;
            host(state);
            assert_eq!(
                applied(
                    P0,
                    GameAction::SetLoopRecordingKey {
                        key: LoopRecordingKey::Held {
                            scope: PhaseStopScope::AllTurns,
                        },
                    },
                ),
                None
            );
            assert!(
                installed().records_loops_for(P0),
                "{mode:?}: reach: P0's window is open"
            );
            pass(P0);
            assert_eq!(
                request(P0, &[P3]),
                TakebackReply::Requested(vote(P0, &[P1]))
            );
            assert!(matches!(
                submit(P1, GameAction::PassPriority),
                SubmittedAction::Rejected { rejection } if rejection == not_allowed()
            ));

            assert_eq!(
                applied(
                    P0,
                    GameAction::SetLoopRecordingKey {
                        key: LoopRecordingKey::Released,
                    },
                ),
                None
            );
            assert_eq!(
                respond(P1, false, &[P3]),
                resolved(TakebackResolution::Declined, Some(P1))
            );
            let state = installed();
            assert!(state.loop_keys_held.is_empty(), "{mode:?}");
            assert_eq!(
                state.records_loops_for(P0),
                mode == LoopDetectionMode::Interactive,
                "{mode:?}"
            );
        }
    }

    /// CR 733.2a: a P2P host resume releases a guest's persisted key before any action, so a
    /// stale window cannot decide a mandatory loop; Interactive restores carry no key.
    #[test]
    fn a_host_resume_releases_a_guests_loop_recording_key() {
        use engine::types::game_state::{LoopDetectionMode, LoopRecordingKey};
        use engine::types::phase::PhaseStopScope;

        for mode in [
            LoopDetectionMode::Tournament,
            LoopDetectionMode::Interactive,
        ] {
            let mut state = bolt_3h();
            state.loop_detection = mode;
            state.set_loop_recording_key(
                P1,
                LoopRecordingKey::Held {
                    scope: PhaseStopScope::AllTurns,
                },
            );
            assert_eq!(
                state.loop_keys_held.contains_key(&P1),
                mode == LoopDetectionMode::Tournament,
                "{mode:?}: reach: the snapshot holds P1's key"
            );
            assert!(state.records_loops_for(P1), "{mode:?}");

            host(state);
            let resumed = installed();
            assert!(resumed.loop_keys_held.is_empty(), "{mode:?}");
            assert_eq!(
                resumed.records_loops_for(P1),
                mode == LoopDetectionMode::Interactive,
                "{mode:?}"
            );
        }
    }

    /// W1: on the current branch only the humans still in the game vote.
    #[test]
    fn an_approved_vote_restores_the_requesters_pre_action_state() {
        host(bolt_3h());
        let before_pass = installed();
        pass(P0);
        let before_request = installed().interaction_session_id;

        assert_eq!(
            request(P0, &[P3]),
            TakebackReply::Requested(vote(P0, &[P1]))
        );
        assert_eq!(pending_takeback_inner(), Some(vote(P0, &[P1])));
        assert_eq!(respond(P2, true, &[P3]), rejected(NOT_ASKED));
        assert_eq!(
            respond(P3, true, &[P3]),
            rejected("Only human players may respond to a takeback request")
        );
        assert_eq!(respond(P0, false, &[P3]), rejected(NOT_ASKED));

        assert_eq!(
            respond(P1, true, &[P3]),
            resolved(TakebackResolution::Approved, Some(P1))
        );
        let restored = installed();
        assert_eq!(restored.waiting_for, before_pass.waiting_for);
        assert_eq!(restored.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(restored.eliminated_players, vec![P2]);
        assert_ne!(restored.interaction_session_id, before_request);
        assert_eq!(pending_takeback_inner(), None);
    }

    /// W2
    #[test]
    fn a_decline_ends_the_vote_and_leaves_the_state() {
        bolt_3h_with_p0_vote_open();
        let before = installed().waiting_for;

        assert_eq!(
            respond(P1, false, &[P3]),
            resolved(TakebackResolution::Declined, Some(P1))
        );
        assert_eq!(installed().waiting_for, before);
        assert_eq!(pending_takeback_inner(), None);
    }

    /// W3: while a vote is open nothing moves the board; a cancel lifts the freeze.
    #[test]
    fn an_open_vote_freezes_actions_interactions_previews_and_ai_until_cancelled() {
        bolt_3h_with_p0_vote_open();

        assert!(matches!(
            submit(P1, GameAction::PassPriority),
            SubmittedAction::Rejected { rejection } if rejection == not_allowed()
        ));
        assert_eq!(
            submit_interaction_inner(P1, witness(P1), None).expect("a game is installed"),
            Err(not_allowed())
        );
        assert!(matches!(
            preview_interaction_inner(P1, &preview_of(witness(P1))),
            Ok(Err(rejection)) if rejection == not_allowed()
        ));
        assert_eq!(token_for(P1), None);
        assert_eq!(
            cancel(P1),
            rejected("Only the player who requested the takeback may cancel it")
        );

        assert_eq!(
            cancel(P0),
            resolved(TakebackResolution::Cancelled, Some(P0))
        );
        assert!(matches!(
            preview_interaction_inner(P1, &preview_of(witness(P1))),
            Ok(Ok(_))
        ));
        assert!(token_for(P1).is_some());
        assert!(matches!(
            submit_interaction_inner(P1, witness(P1), None),
            Ok(Ok(_))
        ));
    }

    /// W4: a seat that actually leaves withdraws the vote and retires history.
    #[test]
    fn an_actual_departure_withdraws_the_vote() {
        bolt_3h_with_p0_vote_open();
        assert!(matches!(
            submit(P1, GameAction::PassPriority),
            SubmittedAction::Rejected { .. }
        ));

        assert_eq!(
            concede(P1),
            Some(notice(TakebackResolution::Withdrawn, Some(P1)))
        );
        assert_eq!(pending_takeback_inner(), None);
        assert_eq!(request(P0, &[P3]), rejected(NO_PREVIOUS));
    }

    /// W5: with every other human out, the humans in the game at the target vote; a
    /// no-op concession by the last of them approves.
    #[test]
    fn a_noop_concession_by_the_last_voter_approves_on_the_target_branch() {
        host(quake_5());
        let target = installed();
        pass(P0);
        let after = installed();
        assert_eq!(after.eliminated_players, vec![P2, P0, P1]);
        assert!(!matches!(after.waiting_for, WaitingFor::GameOver { .. }));
        assert_eq!(
            request(P0, &[P3, P4]),
            TakebackReply::Requested(vote(P0, &[P1]))
        );

        let SubmittedAction::Applied { result, takeback } =
            submit(P1, GameAction::Concede { player_id: P1 })
        else {
            panic!("P1's concession is admitted during the vote");
        };
        assert_eq!(
            takeback,
            Some(notice(TakebackResolution::Approved, Some(P1)))
        );
        let restored = installed();
        assert_eq!(
            *result,
            ActionResult::applied(Vec::new(), restored.waiting_for.clone())
        );
        assert_eq!(
            serde_json::to_value(&restored.stack).unwrap(),
            serde_json::to_value(&target.stack).unwrap()
        );
        assert_eq!(restored.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!((life(&restored, P0), life(&restored, P1)), (3, 3));
        assert_eq!(restored.eliminated_players, vec![P2]);
        assert_ne!(
            restored.interaction_session_id,
            after.interaction_session_id
        );
    }

    /// W6
    #[test]
    fn an_auto_approved_request_runs_the_post_install_steps() {
        host(duel_ai().0.state().clone());
        REPLAY_LOG.with(|cell| {
            let state = installed();
            cell.set(Some(ReplayLog::new(ReplayHeader {
                accepted_registrations: None,
                format_config: state.format_config.clone(),
                match_config: state.match_config,
                player_count: state.players.len() as u8,
                first_player: Some(0),
                seed: state.rng_seed,
                deck_data: None,
            })))
        });
        pass(P0);
        let before = installed();
        let session = ai_session_for(&before);
        assert!(Arc::ptr_eq(&session, &ai_session_for(&before)));
        assert!(has_replay_recording());
        let token = token_for(P1).expect("no vote is open");
        assert!(token_live(&token));

        assert_eq!(
            request(P0, &[P1]),
            resolved(TakebackResolution::Approved, None)
        );
        let restored = installed();
        assert_eq!(restored.waiting_for, WaitingFor::Priority { player: P0 });
        assert_ne!(
            restored.interaction_session_id,
            before.interaction_session_id
        );
        assert!(!Arc::ptr_eq(&session, &ai_session_for(&restored)));
        assert!(!has_replay_recording());
        assert!(!token_live(&token));
    }

    /// W7: the claim, not the store, decides whether a mutation is recorded.
    #[test]
    fn an_unhosted_engine_records_nothing() {
        let json = export(duel_ai().0.state().clone());
        clear_game_state();
        set_multiplayer_mode(false);
        load_minimal_test_card_database();
        restore_game_state_inner(&json).expect("the local restore imports");

        pass(P0);
        assert_eq!(
            request(P0, &[P1]),
            rejected("Takeback is only available while hosting a multiplayer game")
        );
        assert_eq!(pending_takeback_inner(), None);

        set_multiplayer_mode(true);
        assert_eq!(request(P0, &[P1]), rejected(NO_PREVIOUS));
    }

    /// W8
    #[test]
    fn installing_a_game_resets_the_ledger() {
        bolt_3h_with_p0_vote_open();
        assert_eq!(pending_takeback_inner(), Some(vote(P0, &[P1])));

        clear_game_state();
        set_multiplayer_mode(false);
        host(bolt_3h());
        assert_eq!(pending_takeback_inner(), None);
        assert_eq!(request(P0, &[P3]), rejected(NO_PREVIOUS));
    }

    /// W9: the AI's pass ends game 1; the ledger observes it and retires game 1's points.
    #[test]
    fn an_ai_transition_across_a_game_boundary_retires_history() {
        let (mut runner, bolt) = duel_ai();
        game_one_of_bo3(runner.state_mut());
        host(runner.state().clone());
        cast(P0, bolt, TargetRef::Player(P1));
        pass(P0);
        let token = token_for(P1).expect("no vote is open");

        assert!(matches!(
            submit_ai_action_proposal_inner(&token, P1, GameAction::PassPriority),
            AiProposalSubmission::Applied { .. }
        ));
        let state = installed();
        assert_eq!(state.game_number, 2);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesSideboard { .. }
        ));
        assert_eq!(request(P0, &[P1]), rejected(NO_PREVIOUS));
    }

    /// W10
    #[test]
    fn an_interaction_records_a_takeback_point() {
        host(bolt_3h());
        assert!(matches!(
            submit_interaction_inner(P0, witness(P0), None),
            Ok(Ok(_))
        ));
        assert_eq!(
            request(P0, &[P3]),
            TakebackReply::Requested(vote(P0, &[P1]))
        );
    }

    /// W11
    #[test]
    fn a_debug_card_creation_records_a_takeback_point() {
        let (mut runner, _) = duel_ai();
        let state = runner.state_mut();
        state.format_config.allow_debug_actions = true;
        state.debug_permitted.extend([P0, P1]);
        state.debug_mode = true;
        host(runner.state().clone());
        let db = CardDatabase::from_json_str(
            r#"{
                "mountain": {
                    "name": "Mountain",
                    "mana_cost": { "type": "NoCost" },
                    "card_type": { "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Mountain"] },
                    "power": null,
                    "toughness": null,
                    "loyalty": null,
                    "defense": null,
                    "oracle_text": null,
                    "abilities": [],
                    "triggers": [],
                    "static_abilities": [],
                    "replacements": [],
                    "keywords": []
                }
            }"#,
        )
        .expect("the Mountain face deserializes");
        CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(db)));
        let p0_permanents = |state: &GameState| {
            state
                .battlefield
                .iter()
                .filter(|id| state.objects[*id].controller == P0)
                .count()
        };
        let before = p0_permanents(&installed());

        assert_eq!(
            applied(
                P0,
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "Mountain".to_string(),
                    owner: P0,
                    zone: Zone::Battlefield,
                    count: 1,
                    attach_to: None,
                    run_etb: false,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
            ),
            None
        );
        assert_eq!(p0_permanents(&installed()), before + 1);

        assert_eq!(
            request(P0, &[P1]),
            resolved(TakebackResolution::Approved, None)
        );
        assert_eq!(p0_permanents(&installed()), before);
    }

    /// W12
    #[test]
    fn opening_a_vote_stales_a_live_ai_token() {
        host(bolt_3h());
        pass(P0);
        pass(P1);
        assert_eq!(installed().waiting_for, WaitingFor::Priority { player: P3 });
        let token = token_for(P3).expect("no vote is open");
        assert!(token_live(&token));

        assert_eq!(
            request(P0, &[P3]),
            TakebackReply::Requested(vote(P0, &[P1]))
        );
        assert!(matches!(
            submit_ai_action_proposal_inner(&token, P3, GameAction::PassPriority),
            AiProposalSubmission::Stale { .. }
        ));
        assert_eq!(installed().waiting_for, WaitingFor::Priority { player: P3 });
    }

    /// W13: an approval that leaves a voter outstanding is recorded, not resolved.
    #[test]
    fn a_non_final_approval_is_recorded() {
        host(quad_3h());
        pass(P0);
        assert_eq!(
            request(P0, &[P3]),
            TakebackReply::Requested(vote(P0, &[P1, P2]))
        );

        assert_eq!(respond(P1, true, &[P3]), TakebackReply::Recorded);
        assert_eq!(pending_takeback_inner(), Some(vote(P0, &[P1, P2])));
        assert_eq!(
            respond(P2, true, &[P3]),
            resolved(TakebackResolution::Approved, Some(P2))
        );
        assert_eq!(installed().waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(pending_takeback_inner(), None);
    }

    /// W14: the host's resumed stack automation ends game 1; the ledger observes it,
    /// so P0's first game-2 action is a takeback point.
    #[test]
    fn resumed_stack_automation_is_observed() {
        let presentation = host(duel_ai_ready());
        assert_eq!(
            presentation.outcome,
            RestoredStackAutomationOutcome::Progressed
        );
        let state = installed();
        assert_eq!(state.game_number, 2);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P0, .. }
        ));

        assert_eq!(
            applied(
                P0,
                GameAction::SubmitSideboard {
                    main: vec![],
                    sideboard: vec![],
                },
            ),
            None
        );
        assert!(matches!(
            installed().waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P1, .. }
        ));
        assert_eq!(
            request(P0, &[P1]),
            resolved(TakebackResolution::Approved, None)
        );
        assert!(matches!(
            installed().waiting_for,
            WaitingFor::BetweenGamesSideboard { player: P0, .. }
        ));
    }

    /// Real WASM projection and submission boundary: project the timed SayPhrase
    /// prompt twice, assert deterministic equality, submit its opaque response
    /// through `submit_interaction_js` with a timestamp, assert progress, then
    /// submit the concluding saying and assert settlement.
    #[test]
    fn projected_sayings_through_wasm_export_are_deterministic_and_settle() {
        const TOY_BOAT_ORACLE: &str = "Cumulative upkeep\u{2014}Say \"Toy Boat\" quickly. (At the beginning of your upkeep, put an age counter on this creature, then sacrifice it unless you say \"Toy Boat\" once for each age counter on it\u{2014}without pausing between or fumbling it.)";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let toy_boat = scenario
            .add_creature_from_oracle(P0, "Toy Boat", 3, 3, TOY_BOAT_ORACLE)
            .with_mana_cost(engine::types::mana::ManaCost::generic(3))
            .id();
        scenario.with_counter(toy_boat, engine::types::counter::CounterType::Age, 1);
        let filler = ["Filler"; 4];
        scenario.with_library_top(P0, &filler);
        scenario.with_library_top(P1, &filler);
        let mut runner = scenario.build();
        runner.state_mut().un_actions.set_enabled(P0, true);
        runner.advance_to_upkeep();
        runner.resolve_top();

        host(runner.state().clone());

        let extract_saying_submission = || {
            let state = installed();
            let filtered = filter_state_for_viewer(&state, P0);
            let view = engine::game::interaction::derive_viewer_interaction(&state, &filtered, P0);
            let opportunity = view.opportunities.first().expect("one live opportunity");
            let engine::types::interaction::InteractionOpportunityResponse::ExactChoices {
                choices,
            } = &opportunity.response
            else {
                panic!("expected exact choices, got {:?}", opportunity.response);
            };
            let opportunity_id = opportunity.interaction_id.clone();
            let saying_choice = choices
                .iter()
                .find(|choice| {
                    let submission = InteractionSubmission {
                        interaction_id: opportunity_id.clone(),
                        response: InteractionResponse::Choose {
                            choice_id: choice.id.clone(),
                        },
                    };
                    matches!(
                        engine::game::interaction::resolve_interaction_response(
                            &state,
                            P0,
                            &submission
                        ),
                        Ok(GameAction::SayPhrase { .. })
                    )
                })
                .expect("a saying choice is projected");
            let saying_choice_id = saying_choice.id.clone();
            (
                view,
                InteractionSubmission {
                    interaction_id: opportunity_id,
                    response: InteractionResponse::Choose {
                        choice_id: saying_choice_id,
                    },
                },
            )
        };

        // Project the timed prompt twice and assert they are identical
        let (view1, submission1) = extract_saying_submission();
        let (view2, _) = extract_saying_submission();
        assert_eq!(view1, view2, "projected timed prompt is deterministic");

        // Submit the first saying via the WASM submission body with host timestamp
        let _outcome = submit_interaction_inner(P0, submission1, Some(10_000))
            .expect("a game is installed")
            .expect("first saying is applied");

        // Assert progress
        let state = installed();
        let progress = state.say_payment.as_ref().expect("say_payment is active");
        assert_eq!(progress.said, 1);
        assert_eq!(progress.last_said_ms, Some(10_000));
        assert_eq!(progress.last_seq, Some(1));

        // Submit the second saying (Toy Boat had 1 age counter, upkeep adds 1 = 2 counters, so 2 sayings required)
        let (_, submission2) = extract_saying_submission();
        let _outcome2 = submit_interaction_inner(P0, submission2, Some(10_400))
            .expect("a game is installed")
            .expect("second saying is applied");

        // Assert settlement
        let final_state = installed();
        assert!(final_state.say_payment.is_none(), "payment completed");
        assert!(
            !matches!(final_state.waiting_for, WaitingFor::UnlessPayment { .. }),
            "exited UnlessPayment prompt"
        );
        assert_eq!(
            final_state.objects[&toy_boat].zone,
            Zone::Battlefield,
            "Toy Boat survives"
        );
    }

    /// Regenerates the real-WASM integration fixture used by
    /// `client/src/game/__tests__/toyBoatSayPrompt.integration.test.ts`.
    ///
    /// Run manually from the repository root:
    /// `cargo test -p engine-wasm --lib hosted_takeback_tests::write_toy_boat_say_prompt_fixture -- --ignored --exact`
    ///
    /// The fixture is the engine's own trusted export of the exact prompt state
    /// (Toy Boat on the battlefield with one age counter, its timed payment
    /// armed). The browser-boundary test restores that snapshot instead of
    /// re-deriving Toy Boat's upkeep in TypeScript.
    #[test]
    #[ignore]
    fn write_toy_boat_say_prompt_fixture() {
        const TOY_BOAT_ORACLE: &str = "Cumulative upkeep\u{2014}Say \"Toy Boat\" quickly. (At the beginning of your upkeep, put an age counter on this creature, then sacrifice it unless you say \"Toy Boat\" once for each age counter on it\u{2014}without pausing between or fumbling it.)";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let toy_boat = scenario
            .add_creature_from_oracle(P0, "Toy Boat", 3, 3, TOY_BOAT_ORACLE)
            .with_mana_cost(engine::types::mana::ManaCost::generic(3))
            .id();
        scenario.with_counter(toy_boat, engine::types::counter::CounterType::Age, 1);
        let filler = ["Filler"; 4];
        scenario.with_library_top(P0, &filler);
        scenario.with_library_top(P1, &filler);
        let mut runner = scenario.build();
        runner.state_mut().un_actions.set_enabled(P0, true);
        runner.advance_to_upkeep();
        runner.resolve_top();

        host(runner.state().clone());
        let json = export_game_state_json().expect("the prompt state exports");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../client/src/game/__tests__/fixtures/toyBoatSayPrompt.json");
        std::fs::create_dir_all(path.parent().expect("the fixture has a parent directory"))
            .expect("the fixture directory exists");
        std::fs::write(&path, json).expect("the fixture writes");
    }
}

/// CR 805.5a browser AI: an explicitly requested teammate keeps its own
/// proposal while the window parks on its representative, and the full
/// mint/submit path drives that teammate's land play, action, and pass.
#[cfg(test)]
mod teammate_browser_ai_tests {
    use super::*;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::ability::TargetRef;
    use engine::types::format::FormatConfig;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::identifiers::ObjectId;
    use engine::types::interaction::{
        InteractionActionCode, InteractionPresentationSurface, InteractionRoleCode,
    };
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    const P2: PlayerId = PlayerId(2);

    /// VM-W1: an explicitly requested P1 is retained on a P0-parked team
    /// window (the reported failure rebound it to P0); a seat with no
    /// decision — an opponent, a controlled subject, a passed member —
    /// resolves to nothing instead of another seat's proposal (CR 724.5).
    #[test]
    fn ai_semantic_owner_retains_a_teammate_on_a_parked_team_window() {
        use engine::game::turn_control::DecisionBinding;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        assert_eq!(ai_semantic_owner(&state, P1), Some(P1));
        assert_eq!(ai_semantic_owner(&state, P0), Some(P0));
        // INTENDED DELTA (the bug F2 fixes): base minted P0's proposal for P2.
        assert_eq!(ai_semantic_owner(&state, P2), None);

        // Controlled: P2 submits for the team, so P2 resolves to the first
        // controlled owner while the subjects resolve to nothing.
        state.turn_decision_controller = Some(P2);
        assert_eq!(
            engine::game::turn_control::pending_decision_bindings(&state),
            vec![
                DecisionBinding {
                    semantic_owner: P0,
                    authorized_actor: P2,
                },
                DecisionBinding {
                    semantic_owner: P1,
                    authorized_actor: P2,
                },
            ],
            "reach: the authority pairs each owner with the controller"
        );
        assert_eq!(ai_semantic_owner(&state, P2), Some(P0));
        assert_eq!(ai_semantic_owner(&state, P0), None);
        assert_eq!(ai_semantic_owner(&state, P1), None);

        // Strict-pending consequence: a passed member owes no decision
        // (base resolved the passer to itself; an unfiltered-owners
        // implementation reds here).
        state.turn_decision_controller = None;
        state.priority_passes.insert(P1);
        assert_eq!(ai_semantic_owner(&state, P1), None);
        assert_eq!(ai_semantic_owner(&state, P0), Some(P0));

        // Sibling: a non-Priority prompt resolves its acting seat the same way.
        state.priority_passes.clear();
        state.waiting_for = WaitingFor::TargetSelection {
            player: P0,
            pending_cast: Box::new(engine::types::game_state::PendingCast::new(
                ObjectId(1),
                engine::types::identifiers::CardId(1),
                engine::types::ability::ResolvedAbility::new(
                    engine::types::ability::Effect::NoOp,
                    Vec::new(),
                    ObjectId(1),
                    P0,
                ),
                engine::types::mana::ManaCost::NoCost,
            )),
            target_slots: vec![engine::types::game_state::TargetSelectionSlot {
                legal_targets: Vec::new(),
                optional: false,
                chooser: None,
                effect_kind: engine::types::ability::EffectKind::NoOp,
                effect_detail: engine::types::game_state::TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            selection: engine::types::game_state::TargetSelectionProgress::default(),
        };
        assert_eq!(ai_semantic_owner(&state, P0), Some(P0));
        assert_eq!(ai_semantic_owner(&state, P2), None);
    }

    fn installed() -> GameState {
        with_installed_state(GameState::clone).expect("a game is installed")
    }

    fn owners_of(state: &GameState) -> Vec<engine::game::turn_control::DecisionBinding> {
        engine::game::derived_views::derive_views(state, None).priority_decision_bindings
    }

    /// Mint a token for `owner`'s `action` through the production registry
    /// and submit it as the contract's authorized actor, returning the
    /// submission the browser would receive.
    fn submit_own(owner: PlayerId, action: GameAction) -> AiProposalSubmission {
        let contract = AiDecisionContract::issue(&installed(), owner);
        let actor = contract.authorized_actor;
        let token = issue_ai_proposal_token(contract).expect("a proposal token");
        submit_ai_action_proposal_inner(&token, actor, action)
    }

    // A replay header reconstructs the start, so record the prefix that gets
    // to the controlled window rather than setting the controller on the board.
    fn controlled_team_replay_prefix(db: &std::sync::Arc<CardDatabase>) -> (GameState, ReplayLog) {
        use engine::game::replay::reconstruct_initial_state;
        use engine::game::turn_control::{authorized_submitter, authorized_submitters};
        use engine::types::ability::ChoiceType;
        use engine::types::actions::MulliganChoice;

        fn record(state: &mut GameState, log: &mut ReplayLog, actor: PlayerId, action: GameAction) {
            let result =
                apply(state, actor, action.clone()).expect("replay fixture action applies");
            assert!(result.disposition.is_applied());
            log.push_action(actor, action);
        }

        fn drive(state: &mut GameState, log: &mut ReplayLog, reached: impl Fn(&GameState) -> bool) {
            for _ in 0..200 {
                if reached(state) {
                    return;
                }
                let action = match &state.waiting_for {
                    WaitingFor::MulliganDecision { .. } => GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    },
                    WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                        assignments: vec![],
                    },
                    WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                        GameAction::ChooseDrawStepPlayer {
                            player: candidates[0],
                        }
                    }
                    WaitingFor::NamedChoice {
                        choice_type: ChoiceType::Player { .. },
                        options,
                        source: None,
                        ..
                    } => GameAction::ChooseOption {
                        choice: options[0].clone(),
                    },
                    WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                        cards: cards.iter().take(*count).copied().collect(),
                    },
                    other => panic!("unexpected fixture prompt: {other:?}"),
                };
                let actor =
                    authorized_submitter(state).unwrap_or_else(|| authorized_submitters(state)[0]);
                record(state, log, actor, action);
            }
            panic!(
                "never reached the replay fixture window: {:?}",
                state.waiting_for
            );
        }

        let swamp_deck = PlayerDeckList {
            main_deck: vec!["Swamp".into(); 12],
            ..Default::default()
        };
        let mut format_config = FormatConfig::two_headed_giant();
        format_config.allow_debug_actions = true;
        let header = ReplayHeader {
            accepted_registrations: None,
            format_config,
            match_config: MatchConfig::default(),
            player_count: 4,
            first_player: Some(P0.0),
            seed: 42,
            deck_data: Some(DeckList {
                player: swamp_deck.clone(),
                // At most six lands guarantees a spell in the opener.
                opponent: PlayerDeckList {
                    main_deck: std::iter::repeat_n("Worst Fears".into(), 4)
                        .chain(std::iter::repeat_n("Swamp".into(), 6))
                        .collect(),
                    ..Default::default()
                },
                ai_decks: vec![swamp_deck.clone(), swamp_deck],
                ..Default::default()
            }),
        };
        let mut state = reconstruct_initial_state(&header, Some(db), &ComboTable::default())
            .expect("the replay fixture starts from its own header");
        let mut log = ReplayLog::new(header);
        let at_p0_main = |state: &GameState| {
            state.active_player == P0
                && state.phase == Phase::PreCombatMain
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                && state.stack.is_empty()
        };
        drive(&mut state, &mut log, at_p0_main);
        let object_id = state.players[1]
            .hand
            .iter()
            .copied()
            .find(|id| state.objects[id].name == "Worst Fears")
            .expect("P1 drew Worst Fears");
        let card_id = state.objects[&object_id].card_id;
        // Grant the printed spell's mana cost as sandbox setup. Only the
        // prefix is seeded; the tested pass takes a real WASM submit route.
        record(
            &mut state,
            &mut log,
            P1,
            GameAction::Debug(DebugAction::AddMana {
                player_id: P1,
                mana: vec![ManaType::Black; 8],
            }),
        );
        record(
            &mut state,
            &mut log,
            P1,
            GameAction::CastSpell {
                object_id,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        record(
            &mut state,
            &mut log,
            P1,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P0)],
            },
        );
        drive(&mut state, &mut log, |state| {
            at_p0_main(state) && state.turn_decision_controller == Some(P1)
        });
        assert!(state.priority_passes.is_empty());
        (state, log)
    }

    fn submit_opaque_choice(
        owner: PlayerId,
        code: InteractionActionCode,
        accepts: impl Fn(&[InteractionPresentationSurface]) -> bool,
    ) {
        use engine::game::interaction::derive_viewer_interaction;
        use engine::game::turn_control::authorized_submitter_for_player;
        use engine::types::interaction::{InteractionOpportunityResponse, InteractionResponse};

        let state = installed();
        let slot = state
            .active_interaction_slots
            .iter()
            .find(|slot| slot.semantic_owner == owner.0)
            .expect("the owner has an interaction slot");
        let actor = authorized_submitter_for_player(&state, owner);
        let filtered = filter_state_for_viewer(&state, actor);
        let view = derive_viewer_interaction(&state, &filtered, actor);
        let opportunity = view
            .opportunities
            .into_iter()
            .find(|opportunity| opportunity.interaction_id == slot.interaction_id)
            .expect("the actor is offered the owner's slot");
        let InteractionOpportunityResponse::ExactChoices { choices } = opportunity.response else {
            panic!("expected exact choices for {code:?}");
        };
        let choice = choices
            .into_iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(surface, InteractionPresentationSurface::Action {
                        code: offered, ..
                    } if *offered == code)
                }) && accepts(&choice.surfaces)
            })
            .unwrap_or_else(|| panic!("{owner:?} is not offered {code:?}"));
        let result = submit_interaction_inner(
            actor,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id,
                response: InteractionResponse::Choose {
                    choice_id: choice.id,
                },
            },
            None,
        )
        .expect("state is installed")
        .expect("the opaque choice is accepted");
        assert!(result.0.disposition.is_applied());
    }

    fn submit_opaque_pass(owner: PlayerId) {
        submit_opaque_choice(owner, InteractionActionCode::PassPriority, |_| true);
    }

    fn playback_at(index: u32) -> GameState {
        REPLAY_PLAYER.with(|cell| {
            let mut player = cell.take().expect("replay is loaded");
            let state = player
                .seek(index)
                .expect("the recording replays without desync")
                .clone();
            cell.set(Some(player));
            state
        })
    }

    fn assert_browser_owned_pass_replays(submit: impl FnOnce()) {
        use engine::game::engine::verified_ai_stack_pass_player;
        use engine::types::RecordedActionKind;
        use std::collections::BTreeSet;

        clear_game_state();
        clear_replay_playback();
        set_multiplayer_mode(false);
        let db = std::sync::Arc::new(CardDatabase::from_integration_fixture().unwrap());
        let (mut initial, prefix) = controlled_team_replay_prefix(&db);
        let prior_db = CARD_DB.with(|cell| cell.borrow_mut().replace(db));
        bind_interaction_session(&mut initial);
        assert_eq!(
            verified_ai_stack_pass_player(&initial, &GameAction::PassPriority),
            None,
            "R8b must take AppliedAction rather than AppliedStackPass"
        );
        assert_eq!(ai_semantic_owner(&initial, P1), Some(P1));
        install_game_state(Some(initial));
        let pass_index = prefix.actions.len();
        REPLAY_LOG.with(|cell| cell.set(Some(prefix.clone())));
        submit();

        let exported = export_replay_log().expect("the WASM recorder exports the pass");
        let log: ReplayLog = serde_json::from_str(&exported).expect("exported recording is typed");
        assert_eq!(log.actions.len(), pass_index + 1);
        let recorded = &log.actions[pass_index];
        assert_eq!(recorded.actor, P1);
        assert_eq!(recorded.action, GameAction::PassPriority);
        assert_eq!(
            recorded.kind,
            RecordedActionKind::OwnedPriorityPass { semantic_owner: P1 }
        );
        let live = installed();
        assert_eq!(live.priority_passes, BTreeSet::from([P1]));
        let length = load_replay_for_playback_inner(&exported).expect("exported recording loads");
        assert_eq!(
            playback_at(length),
            live,
            "the named pass must replay as played"
        );

        REPLAY_LOG.with(|cell| cell.set(Some(prefix)));
        record_replay_action(false, P1, GameAction::PassPriority, &[]);
        let bare = export_replay_log().expect("the bare control exports");
        let length = load_replay_for_playback_inner(&bare).expect("the bare control loads");
        assert_eq!(playback_at(length).priority_passes, BTreeSet::from([P0]));

        let mode = engine::types::game_state::PriorityPassingMode::FullControl;
        let preference = GameAction::SetPriorityPassingMode {
            mode,
            boundary: None,
        };
        record_owned_action(P1, Some(P1), preference.clone(), &[]);
        let json: serde_json::Value = serde_json::from_str(&export_replay_log().unwrap()).unwrap();
        let recorded = &json["actions"][pass_index + 1];
        assert_eq!(
            recorded["action"],
            serde_json::to_value(preference).unwrap()
        );
        assert!(
            recorded.get("kind").is_none(),
            "non-passes retain the bare spelling"
        );

        CARD_DB.with(|cell| *cell.borrow_mut() = prior_db);
        clear_game_state();
        clear_replay_playback();
    }

    #[test]
    fn opaque_own_slot_pass_exports_and_replays_its_owner() {
        assert_browser_owned_pass_replays(|| submit_opaque_pass(P1));
    }

    #[test]
    fn non_stack_ai_own_slot_pass_exports_and_replays_its_owner() {
        assert_browser_owned_pass_replays(|| {
            assert!(matches!(
                submit_own(P1, GameAction::PassPriority),
                AiProposalSubmission::Applied { .. }
            ));
        });
    }

    fn with_bolt_replay_game(format_config: FormatConfig, player_count: u8, play: impl FnOnce()) {
        use engine::game::replay::reconstruct_initial_state;

        clear_game_state();
        clear_replay_playback();
        set_multiplayer_mode(false);
        let db = std::sync::Arc::new(CardDatabase::from_integration_fixture().unwrap());
        // Short libraries guarantee both cards in each opener and let the game
        // finish on a draw from an empty library without any unrecorded setup.
        let deck = PlayerDeckList {
            main_deck: std::iter::repeat_n("Mountain".into(), 6)
                .chain(std::iter::repeat_n("Lightning Bolt".into(), 4))
                .collect(),
            ..Default::default()
        };
        let mut player = deck.clone();
        if format_config.format.is_archenemy_family() {
            // An ongoing scheme that affects only creatures keeps this replay
            // focused on Bolt and avoids the fixture-dependent default deck.
            player.scheme_deck = vec!["The Very Soil Shall Shake".into()];
        }
        let header = ReplayHeader {
            accepted_registrations: None,
            format_config,
            match_config: MatchConfig::default(),
            player_count,
            first_player: Some(P0.0),
            seed: 42,
            deck_data: Some(DeckList {
                player,
                opponent: deck.clone(),
                ai_decks: vec![deck; usize::from(player_count - 2)],
                ..Default::default()
            }),
        };
        let mut state =
            with_combo_table(|combos| reconstruct_initial_state(&header, Some(&db), combos))
                .expect("the replay header reconstructs the opening state");
        let prior_db = CARD_DB.with(|cell| cell.borrow_mut().replace(db));
        bind_interaction_session(&mut state);
        install_game_state(Some(state));
        REPLAY_LOG.with(|cell| cell.set(Some(ReplayLog::new(header))));

        play();

        CARD_DB.with(|cell| *cell.borrow_mut() = prior_db);
        clear_game_state();
        clear_replay_playback();
    }

    fn apply_ai(owner: PlayerId, action: GameAction) {
        let submission = submit_own(owner, action);
        let AiProposalSubmission::Applied { result } = submission else {
            panic!("{owner:?}'s proposal did not apply: {submission:?}");
        };
        assert!(result.disposition.is_applied());
    }

    fn advance_bolt_replay_game(reached: impl Fn(&GameState) -> bool) {
        use engine::game::turn_control::pending_decision_bindings;
        use engine::types::actions::MulliganChoice;

        for _ in 0..512 {
            let state = installed();
            if reached(&state) {
                return;
            }
            let owner = pending_decision_bindings(&state)
                .first()
                .unwrap_or_else(|| panic!("no pending owner for {:?}", state.waiting_for))
                .semantic_owner;
            let action = match &state.waiting_for {
                WaitingFor::Priority { .. } => {
                    submit_opaque_pass(owner);
                    continue;
                }
                WaitingFor::MulliganDecision { .. } => GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                    GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    }
                }
                WaitingFor::NamedChoice { options, .. } => GameAction::ChooseOption {
                    choice: options[0].clone(),
                },
                WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                    cards: cards.iter().take(*count).copied().collect(),
                },
                other => panic!("unexpected game prompt: {other:?}"),
            };
            apply_ai(owner, action);
        }
        panic!(
            "did not reach the expected window: {:?}",
            installed().waiting_for
        );
    }

    fn play_mountain_on_first_main(owner: PlayerId) {
        advance_bolt_replay_game(|state| {
            state.active_player == owner
                && state.phase == Phase::PreCombatMain
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == owner)
        });
        submit_opaque_choice(owner, InteractionActionCode::PlayLand, |_| true);
    }

    fn prepare_manual_bolt(owner: PlayerId, target: PlayerId) {
        submit_opaque_choice(owner, InteractionActionCode::CastSpell, |surfaces| {
            surfaces.iter().any(|surface| {
                matches!(surface, InteractionPresentationSurface::Value {
                    role: InteractionRoleCode::PaymentMode,
                    value, ..
                } if value == "manual")
            })
        });
        apply_ai(
            owner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(target)),
            },
        );
        submit_opaque_choice(owner, InteractionActionCode::TapLandForMana, |_| true);
        let state = installed();
        assert!(
            matches!(state.waiting_for, WaitingFor::ManaPayment { player, .. } if player == owner)
        );
        let pending = state
            .pending_cast
            .as_ref()
            .expect("Bolt is still being cast");
        assert_eq!(pending.payment_mode, CastPaymentMode::Manual);
    }

    fn assert_recorded_mana_confirmation(
        confirmation: &engine::types::replay::RecordedAction,
        owner: PlayerId,
    ) {
        assert_eq!(confirmation.actor, owner);
        assert_eq!(confirmation.action, GameAction::PassPriority);
        assert_eq!(
            confirmation.kind,
            engine::types::RecordedActionKind::Submitted,
            "mana confirmation at replay index {}",
            confirmation.seq
        );
    }

    fn assert_mana_confirmation_replays(confirm: impl FnOnce(PlayerId)) {
        with_bolt_replay_game(FormatConfig::modern(), 2, || {
            play_mountain_on_first_main(P0);
            prepare_manual_bolt(P0, P1);
            confirm(P0);

            let live = installed();
            assert!(live.pending_cast.is_none());
            assert_eq!(live.stack.back().expect("Bolt was cast").controller, P0);

            let exported = export_replay_log().expect("the recording exports");
            let log: ReplayLog = serde_json::from_str(&exported).unwrap();
            let confirmation = log
                .actions
                .last()
                .expect("the mana confirmation was recorded");
            assert_recorded_mana_confirmation(confirmation, P0);
            let length = load_replay_for_playback_inner(&exported).expect("the recording loads");
            assert_eq!(playback_at(length), live);
        });
    }

    #[test]
    fn opaque_mana_confirmation_exports_as_submitted_and_replays() {
        assert_mana_confirmation_replays(submit_opaque_pass);
    }

    #[test]
    fn ai_mana_confirmation_exports_as_submitted_and_replays() {
        assert_mana_confirmation_replays(|owner| apply_ai(owner, GameAction::PassPriority));
    }

    #[test]
    fn recorded_games_replay_through_payment_responses_and_every_seats_pass() {
        use engine::game::turn_control::pending_decision_bindings;
        use std::collections::BTreeSet;

        for (format, player_count, responder) in [
            (FormatConfig::modern(), 2, P1),
            (FormatConfig::two_headed_giant(), 4, P2),
            (FormatConfig::archenemy(), 4, P1),
        ] {
            with_bolt_replay_game(format, player_count, || {
                play_mountain_on_first_main(P0);
                play_mountain_on_first_main(responder);
                advance_bolt_replay_game(
                    |state| matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
                );
                prepare_manual_bolt(P0, responder);
                submit_opaque_pass(P0);

                advance_bolt_replay_game(|state| {
                    matches!(state.waiting_for, WaitingFor::Priority { .. })
                        && pending_decision_bindings(state)
                            .iter()
                            .any(|binding| binding.semantic_owner == responder)
                });
                assert_eq!(
                    installed()
                        .stack
                        .back()
                        .expect("Bolt is on the stack")
                        .controller,
                    P0
                );
                prepare_manual_bolt(responder, P0);
                apply_ai(responder, GameAction::PassPriority);
                let live = installed();
                assert_eq!(live.stack.len(), 2);
                assert_eq!(live.stack.back().unwrap().controller, responder);

                let mut passers = BTreeSet::new();
                for _ in 0..player_count {
                    let state = installed();
                    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
                    assert_eq!(state.stack.len(), 2, "the response has not yet resolved");
                    let owner = pending_decision_bindings(&state)[0].semantic_owner;
                    submit_opaque_pass(owner);
                    passers.insert(owner);
                }
                assert_eq!(
                    passers,
                    (0..player_count).map(PlayerId).collect::<BTreeSet<_>>()
                );
                assert_eq!(installed().stack.len(), 1, "the response resolved first");

                advance_bolt_replay_game(|state| {
                    matches!(state.waiting_for, WaitingFor::GameOver { .. })
                });
                let live = installed();
                let exported = export_replay_log().expect("the complete game exports");
                let log: ReplayLog = serde_json::from_str(&exported).unwrap();
                for owner in [P0, responder] {
                    let pair = log
                        .actions
                        .windows(2)
                        .find(|pair| {
                            pair[0].actor == owner
                                && matches!(pair[0].action, GameAction::TapLandForMana { .. })
                        })
                        .expect("tapping the Mountain is followed by the mana confirmation");
                    assert_recorded_mana_confirmation(&pair[1], owner);
                }
                let length =
                    load_replay_for_playback_inner(&exported).expect("the game recording loads");
                assert_eq!(playback_at(length), live);
            });
        }
    }

    /// The browser path drives P1's own land play, action, and pass while
    /// priority stays parked on P0: owner resolution, the derived scheduler
    /// list, and every submit stay on the teammate's own decision slot.
    #[test]
    fn browser_path_drives_teammate_land_action_and_pass_on_a_parked_window() {
        clear_game_state();
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        let forest = sc.add_land_to_hand(P1, "Forest").id();
        let bolt = sc.add_bolt_to_hand(P1);
        sc.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let victim = sc.add_creature(P2, "Target", 0, 8).id();
        let mut runner = sc.build();
        runner.state_mut().active_player = P0;
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        GAME_STATE.with(|cell| cell.set(Some(runner.state().clone())));

        assert_eq!(
            owners_of(&installed()),
            vec![
                engine::game::turn_control::DecisionBinding {
                    semantic_owner: P0,
                    authorized_actor: P0,
                },
                engine::game::turn_control::DecisionBinding {
                    semantic_owner: P1,
                    authorized_actor: P1,
                },
            ]
        );
        assert_eq!(ai_semantic_owner(&installed(), P1), Some(P1));

        // P1's own land play.
        let card_id = installed().objects[&forest].card_id;
        assert!(
            matches!(
                submit_own(
                    P1,
                    GameAction::PlayLand {
                        object_id: forest,
                        card_id,
                    }
                ),
                AiProposalSubmission::Applied { .. }
            ),
            "teammate land play must apply through the proposal path"
        );
        assert_eq!(installed().objects[&forest].zone, Zone::Battlefield);

        // P1's own action: Bolt the opposing creature.
        let card_id = installed().objects[&bolt].card_id;
        assert!(
            matches!(
                submit_own(
                    P1,
                    GameAction::CastSpell {
                        object_id: bolt,
                        card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto,
                    }
                ),
                AiProposalSubmission::Applied { .. }
            ),
            "teammate cast must apply through the proposal path"
        );
        assert!(
            matches!(
                installed().waiting_for,
                WaitingFor::TargetSelection { player, .. } if player == P1
            ),
            "teammate cast must park on P1 targeting, got {:?}",
            installed().waiting_for
        );
        let targeting = submit_own(
            P1,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(victim)),
            },
        );
        assert!(
            matches!(targeting, AiProposalSubmission::Applied { .. }),
            "teammate targeting must apply through the proposal path, got {targeting:?}"
        );
        assert!(
            installed().stack.iter().any(|entry| entry.controller == P1),
            "teammate spell must reach the stack under P1 control"
        );

        // P1's own pass over the stack it made.
        assert!(
            matches!(
                submit_own(P1, GameAction::PassPriority),
                AiProposalSubmission::Applied { .. }
            ),
            "teammate pass must apply through the proposal path"
        );
        // The verified stack-pass path installs its rechecking session and
        // records the semantic owner — never the parked representative.
        let session = installed()
            .stack_resolution_session
            .clone()
            .expect("the verified pass installs a rechecking session");
        assert!(session.verified_pass_owners.contains(&P1));
        assert!(!session.verified_pass_owners.contains(&P0));
        assert!(installed().priority_passes.contains(&P1));
        assert!(
            !installed().priority_passes.contains(&P0),
            "P1's pass must not pass for P0"
        );

        // The window never left the representative. Only the still-unpassed
        // P0 remains, so the scheduler list is omitted and the browser falls
        // back to the parked holder.
        assert!(
            matches!(
                installed().waiting_for,
                WaitingFor::Priority { player } if player == P0
            ),
            "priority must stay parked on P0, got {:?}",
            installed().waiting_for
        );
        assert!(owners_of(&installed()).is_empty());
    }

    const W2_ENDPOINT: &str = r#"{"provider":"Anthropic","apiKey":"key","model":"claude-test","decisionContext":"messageThread"}"#;

    fn w2_clock(ms: u64) -> phase_llm::ClockReading {
        phase_llm::ClockReading {
            wall_ms: ms,
            monotonic_ms: ms,
        }
    }

    fn w2_thread_snapshot() -> phase_llm::LlmThreadMemory {
        LLM_THREAD_MEMORY.with(|cell| cell.borrow().clone())
    }

    /// Install a 2HG game parked on P0 with P0 and P1 each holding a land, so
    /// both teammates' decisions offer more than the forced pass.
    fn install_w2_parked_window() {
        clear_game_state();
        set_multiplayer_mode(false);
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        sc.add_land_to_hand(P0, "Forest");
        sc.add_land_to_hand(P1, "Forest");
        let mut runner = sc.build();
        runner.state_mut().active_player = P0;
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        install_game_state(Some(runner.state().clone()));
    }

    fn w2_minted_token_count() -> usize {
        AI_PROPOSALS.with(|registry| registry.borrow().proposals.len())
    }

    /// VM-W2: every proposal/LLM endpoint short-circuits a seat with no
    /// decision to its no-proposal value — a NULL proposal, a null LLM
    /// build, and a stale-decision LLM refusal that records nothing.
    ///
    /// Native observability: a returned `JsValue` cannot be inspected
    /// natively (`is_null`/`==` are wasm imports — every `JsValue`-asserting
    /// test in this file is `wasm32`-gated), so the NULL legs assert the
    /// native-observable equivalent: the endpoint returns `Ok` while minting
    /// no proposal token (the NULL arm returns before the registry). At base
    /// this same call mints P0's token and then panics in `to_js` — red
    /// either way.
    #[test]
    fn proposal_endpoints_return_null_for_seat_with_no_decision() {
        install_w2_parked_window();

        // P2 has no decision on P0's parked window.
        assert_eq!(ai_semantic_owner(&installed(), P2), None);

        // Proposal endpoint: Ok with no token minted, not P0's proposal.
        let tokens_before = w2_minted_token_count();
        get_ai_action_proposal("Medium", 2).expect("a proposal result");
        assert_eq!(
            w2_minted_token_count(),
            tokens_before,
            "a seat with no decision must mint no proposal token"
        );
        // Positive control: the registry observation is live — a direct mint
        // for P1's own decision registers exactly one token.
        let p1_contract = AiDecisionContract::issue(&installed(), P1);
        assert!(
            issue_ai_proposal_token(p1_contract).is_some(),
            "reach: the registry mints outside the refused path"
        );
        assert_eq!(w2_minted_token_count(), tokens_before + 1);

        // Positive legs (same state): the None is seat-specific, not a dead
        // engine — P1 resolves to its own decision and builds a real request.
        assert_eq!(ai_semantic_owner(&installed(), P1), Some(P1));
        let teammate_build =
            build_llm_decision_request_inner("Medium", 1, W2_ENDPOINT, "[]", 0, w2_clock(0))
                .expect("the teammate decision builds");
        assert!(
            teammate_build["request"].is_object(),
            "P1 must build a real request on the same state: {teammate_build}"
        );

        // LLM build for the seat with no decision: null, before the thread
        // memory is touched.
        let refused_build =
            build_llm_decision_request_inner("Medium", 2, W2_ENDPOINT, "[]", 0, w2_clock(0))
                .expect("a refused build is still Ok");
        assert!(
            refused_build.is_null(),
            "a seat with no decision must build null: {refused_build}"
        );

        // LLM reply for the seat with no decision: refused as stale even when
        // the reply names P0's own live decision — and the thread memory is
        // untouched, so nothing is recorded against P0.
        let p0_build =
            build_llm_decision_request_inner("Medium", 0, W2_ENDPOINT, "[]", 0, w2_clock(0))
                .expect("P0's decision builds");
        assert!(
            p0_build["request"].is_object(),
            "P0 must build a real request: {p0_build}"
        );
        let thread_turn = p0_build["threadTurn"]
            .as_u64()
            .map(|turn| u32::try_from(turn).expect("a thread turn id"));
        let threads_before = w2_thread_snapshot();
        let resolved = get_ai_action_proposal_from_llm_response_inner(
            2,
            p0_build["fingerprint"].as_str().expect("a fingerprint"),
            thread_turn,
            "Anthropic",
            200,
            &serde_json::json!({
                "id": "msg_w2",
                "type": "message",
                "stop_reason": "end_turn",
                "content": [{ "type": "text", "text": "{\"choice\": 0}" }],
                "usage": { "input_tokens": 900, "output_tokens": 20 },
            })
            .to_string(),
            w2_clock(0),
        )
        .expect("a refused reply is still Ok");
        assert!(
            resolved["proposal"].is_null(),
            "no proposal may be minted for a seat with no decision: {resolved}"
        );
        assert_eq!(
            resolved["errorKind"]["kind"],
            serde_json::json!("staleDecision"),
            "the refusal must be a stale decision: {resolved}"
        );
        assert_eq!(
            w2_thread_snapshot(),
            threads_before,
            "the refused reply must record nothing in the thread memory"
        );

        // Hostile: with a takeback vote open, a seat with no decision still
        // resolves to NULL (the token gate composes — no hang).
        set_multiplayer_mode(true);
        install_game_state(Some(installed()));
        let submitted = submit_action_inner(P0, GameAction::PassPriority).expect("installed");
        assert!(
            matches!(submitted, SubmittedAction::Applied { .. }),
            "reach: a pass must apply so the ledger has a last action"
        );
        let reply = request_takeback_inner(P0, vec![]).expect("installed");
        assert!(
            matches!(reply, TakebackReply::Requested(_)),
            "reach: the vote must be open, got {reply:?}"
        );
        let tokens_before_vote = w2_minted_token_count();
        get_ai_action_proposal("Medium", 2).expect("a proposal result");
        assert_eq!(
            w2_minted_token_count(),
            tokens_before_vote,
            "takeback-open + no decision still mints nothing (no hang)"
        );

        cancel_takeback_inner(P0).expect("installed");
        set_multiplayer_mode(false);
        clear_game_state();
    }
}

#[cfg(test)]
#[path = "../../engine/tests/fixtures/legacy_replacement_witnesses.rs"]
mod legacy_replacement_witnesses;

/// PR #10440 B2: an old save (no `dealt_damage_kinds`, the OLD `Unrecognized`
/// Ruric static) restored through `restore_game_state_inner`. Rows i, ii, iii,
/// ix and x of the shared recipe (the engine file
/// `tests/integration/ruric_thar_magecrusher_hexproof.rs` holds the real-combat
/// rows); the latch recovery is the engine's `prepare_for_restore` authority,
/// shared with server-core.
#[cfg(test)]
mod ruric_legacy_restore_tests {
    use super::*;
    use engine::database::mtgjson::AtomicCard;
    use engine::database::synthesis::build_oracle_face;
    use engine::game::keywords::has_hexproof;
    use engine::game::layers::flush_layers;
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::{
        ContinuousModification, DamageKindFilter, StaticCondition, StaticDefinition, TargetRef,
    };
    use engine::types::card::PrintedCardRef;
    use engine::types::game_state::{DamageRecord, PersistedGameState};
    use engine::types::keywords::Keyword;
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;
    use serde_json::{json, Map, Value};

    /// Verbatim Oracle text of Ruric Thar, Magecrusher.
    const RURIC_ORACLE_TEXT: &str = "This spell can't be countered.\nReach, vigilance, trample\nRuric Thar has hexproof as long as they haven't dealt combat damage yet. (They can't be the target of spells or abilities your opponents control.)";
    const RURIC_NAME: &str = "Ruric Thar, Magecrusher";
    const RURIC_ORACLE_ID: &str = "ruric-thar-test-oracle";
    /// The condition the pre-PR parser wrote for Ruric's hexproof static.
    const OLD_RURIC_CONDITION_TEXT: &str = "they haven't dealt combat damage yet";

    fn current_ruric_condition() -> StaticCondition {
        StaticCondition::Not {
            condition: Box::new(StaticCondition::SourceHasDealtDamage {
                kind: DamageKindFilter::CombatOnly,
            }),
        }
    }

    fn hexproof_conditions<'a>(
        defs: impl IntoIterator<Item = &'a StaticDefinition>,
    ) -> Vec<Option<StaticCondition>> {
        defs.into_iter()
            .filter(|def| {
                def.modifications.iter().any(|m| {
                    matches!(
                        m,
                        ContinuousModification::AddKeyword {
                            keyword: Keyword::Hexproof
                        }
                    )
                })
            })
            .map(|def| def.condition.clone())
            .collect()
    }

    /// F1: one-face database whose Ruric face comes from the real card-data
    /// pipeline (`build_oracle_face`), with the current-static face guard.
    fn ruric_face_db() -> CardDatabase {
        let atomic: AtomicCard = serde_json::from_value(json!({
            "name": RURIC_NAME,
            "manaCost": "{5}{G}{G}",
            "colors": ["G"],
            "colorIdentity": ["G"],
            "power": "7",
            "toughness": "7",
            "text": RURIC_ORACLE_TEXT,
            "layout": "normal",
            "type": "Legendary Creature — Ogre Warrior",
            "types": ["Creature"],
            "subtypes": ["Ogre", "Warrior"],
            "supertypes": ["Legendary"],
            "keywords": ["Reach", "Trample", "Vigilance"],
            "manaValue": 7.0,
            "identifiers": {
                "scryfallOracleId": RURIC_ORACLE_ID,
                "scryfallId": "ruric-thar-test-face"
            }
        }))
        .expect("MTGJSON-shaped Ruric deserializes");
        let face = build_oracle_face(&atomic, Some(RURIC_ORACLE_ID.to_string()));
        assert_eq!(
            hexproof_conditions(&face.static_abilities),
            vec![Some(current_ruric_condition())],
            "face guard: the parser emits the current Ruric static"
        );
        let face_json = serde_json::to_value(&face).expect("CardFace serializes");
        assert!(!face_json.to_string().contains("\"Unrecognized\""));
        let mut export = Map::new();
        export.insert(face.name.to_lowercase(), face_json);
        CardDatabase::from_json_str(&Value::Object(export).to_string())
            .expect("one-face export parses")
    }

    /// F3: rewrite the object's hexproof static in both static lists to the
    /// OLD `Unrecognized` condition; returns the patch count.
    fn patch_old_static(value: &mut Value, id: ObjectId) -> usize {
        match value {
            Value::Object(map) => {
                let mut patched = 0;
                if map.get("id") == Some(&json!(id)) && map.contains_key("static_definitions") {
                    for key in ["static_definitions", "base_static_definitions"] {
                        if let Some(Value::Array(defs)) = map.get_mut(key) {
                            for def in defs.iter_mut() {
                                let gated = def.get("condition").is_some_and(|c| {
                                    c.to_string().contains("SourceHasDealtDamage")
                                });
                                if gated {
                                    def["condition"] = json!({
                                        "type": "Unrecognized",
                                        "text": OLD_RURIC_CONDITION_TEXT
                                    });
                                    patched += 1;
                                }
                            }
                        }
                    }
                }
                for child in map.values_mut() {
                    patched += patch_old_static(child, id);
                }
                patched
            }
            Value::Array(items) => items
                .iter_mut()
                .map(|item| patch_old_static(item, id))
                .sum(),
            _ => 0,
        }
    }

    /// Remove `source_incarnation` from every damage record of `source` (a
    /// save written before that field existed).
    fn strip_record_incarnation(value: &mut Value, source: ObjectId) -> usize {
        match value {
            Value::Object(map) => {
                let mut removed = 0;
                if let Some(Value::Array(records)) = map.get_mut("damage_dealt_this_turn") {
                    for record in records.iter_mut() {
                        if record.get("source_id") == Some(&json!(source)) {
                            if let Some(record) = record.as_object_mut() {
                                removed +=
                                    usize::from(record.remove("source_incarnation").is_some());
                            }
                        }
                    }
                }
                for child in map.values_mut() {
                    removed += strip_record_incarnation(child, source);
                }
                removed
            }
            Value::Array(items) => items
                .iter_mut()
                .map(|item| strip_record_incarnation(item, source))
                .sum(),
            _ => 0,
        }
    }

    /// Damage history installed by typed mutation, exactly what an old build
    /// wrote (the latch is left empty). The record shape is pinned against
    /// real combat by the engine guard test
    /// `s_guard_adapter_record_shape_matches_real_combat_record`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum History {
        /// Row x control: no damage history.
        None,
        /// Rows i and x: combat damage this turn, entered a previous turn.
        SameTurnCombat,
        /// Row iii: an Any-set entry from an earlier turn, no record.
        PreviousTurn,
        /// Row ii: entered this turn, one trusted noncombat record.
        SameTurnNoncombatEntrant,
        /// Row ix: row ii with the record's `source_incarnation` key removed.
        PreFieldNoncombatEntrant,
    }

    const HISTORIES: [History; 5] = [
        History::None,
        History::SameTurnCombat,
        History::PreviousTurn,
        History::SameTurnNoncombatEntrant,
        History::PreFieldNoncombatEntrant,
    ];

    impl History {
        /// `None`: the save cannot prove its combat history and Ruric\'s static
        /// reads it, so the restore is refused (CR 120.2a + CR 120.2b).
        /// (combat latch, noncombat latch, hexproof) after restore.
        fn expected(self) -> Option<(bool, bool, bool)> {
            match self {
                History::None => Some((false, false, true)),
                History::SameTurnCombat => Some((true, false, false)),
                // Unprovable earlier history is refused, never attributed to a kind.
                History::PreviousTurn => None,
                History::SameTurnNoncombatEntrant => Some((false, true, true)),
                // An incarnation-less record is not trusted: refused.
                History::PreFieldNoncombatEntrant => None,
            }
        }
    }

    /// F2 + F3: a printed Ruric (`add_real_card`, carrying `printed_ref`) with
    /// `history`, captured, then rewritten into an old save (no latch key, the
    /// OLD `Unrecognized` static in both lists). Returns the pre-save state,
    /// Ruric and the old-format JSON.
    fn old_save(db: &CardDatabase, history: History) -> (GameState, ObjectId, Value) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ruric = scenario.add_real_card(P0, RURIC_NAME, Zone::Battlefield, db);
        let mut state = scenario.build().state().clone();
        assert_eq!(
            state.objects[&ruric].printed_ref,
            Some(PrintedCardRef {
                oracle_id: RURIC_ORACLE_ID.to_string(),
                face_name: RURIC_NAME.to_string(),
            })
        );
        assert_eq!(
            hexproof_conditions(state.objects[&ruric].static_definitions.0.iter()),
            vec![Some(current_ruric_condition())]
        );
        let incarnation = state.objects[&ruric].incarnation;
        let turn = state.turn_number;
        if matches!(
            history,
            History::SameTurnNoncombatEntrant | History::PreFieldNoncombatEntrant
        ) {
            state
                .objects
                .get_mut(&ruric)
                .unwrap()
                .entered_battlefield_turn = Some(turn);
        }
        let record = |is_combat: bool| -> DamageRecord {
            serde_json::from_value(json!({
                "source_id": ruric,
                "source_controller": P0,
                "target": TargetRef::Player(P1),
                "amount": 7,
                "is_combat": is_combat,
                "source_incarnation": incarnation,
            }))
            .expect("old-format damage record decodes")
        };
        match history {
            History::None => {}
            History::SameTurnCombat => {
                state.objects_that_dealt_damage.insert(ruric);
                state.damage_dealt_this_turn.push_back(record(true));
            }
            History::PreviousTurn => {
                state.objects_that_dealt_damage.insert(ruric);
            }
            History::SameTurnNoncombatEntrant | History::PreFieldNoncombatEntrant => {
                state.objects_that_dealt_damage.insert(ruric);
                state.damage_dealt_this_turn.push_back(record(false));
            }
        }
        state.layers_dirty.mark_full();
        flush_layers(&mut state);
        let obj = &state.objects[&ruric];
        assert!(
            obj.dealt_damage_kinds.is_empty(),
            "an old build wrote no latch"
        );
        if matches!(
            history,
            History::SameTurnNoncombatEntrant | History::PreFieldNoncombatEntrant
        ) {
            assert_eq!(obj.entered_battlefield_turn, Some(state.turn_number));
            assert_eq!(
                state.damage_dealt_this_turn[0].source_incarnation,
                Some(obj.incarnation)
            );
        } else {
            assert_ne!(obj.entered_battlefield_turn, Some(state.turn_number));
        }
        // The unmigrated live reading: an empty latch leaves the current
        // static TRUE, so a FALSE after restore comes from the recovery.
        assert!(
            has_hexproof(obj),
            "pre-save: the empty latch reads as hexproof"
        );

        let mut json = serde_json::to_value(PersistedGameState::capture(state.clone()))
            .expect("persisted state serializes");
        assert!(
            !json.to_string().contains("dealt_damage_kinds"),
            "old format: the empty latch is elided, no latch key is saved"
        );
        assert_eq!(
            patch_old_static(&mut json, ruric),
            2,
            "both static lists patched"
        );
        let saved = json.to_string();
        assert!(
            !saved.contains("SourceHasDealtDamage"),
            "only the old static is saved"
        );
        assert!(saved.contains(OLD_RURIC_CONDITION_TEXT));
        assert!(saved.contains("printed_ref"));
        if history == History::PreFieldNoncombatEntrant {
            assert_eq!(strip_record_incarnation(&mut json, ruric), 1);
        }
        (state, ruric, json)
    }

    /// The restored-state assertions shared by every adapter row.
    fn assert_restored(history: History, pre: &GameState, restored: &GameState, ruric: ObjectId) {
        let obj = &restored.objects[&ruric];
        assert_eq!(
            hexproof_conditions(obj.static_definitions.0.iter()),
            vec![Some(current_ruric_condition())],
            "{history:?}: reapply replaced the saved Unrecognized static"
        );
        assert_eq!(
            hexproof_conditions(obj.base_static_definitions.iter()),
            vec![Some(current_ruric_condition())],
            "{history:?}"
        );
        assert_eq!(
            restored.objects_that_dealt_damage.contains(&ruric),
            pre.objects_that_dealt_damage.contains(&ruric),
            "{history:?}: the Any-set entry survives restore"
        );
        assert_eq!(
            restored.damage_dealt_this_turn.len(),
            pre.damage_dealt_this_turn.len(),
            "{history:?}: the records survive restore"
        );
        if history == History::PreFieldNoncombatEntrant {
            assert!(restored.damage_dealt_this_turn[0]
                .source_incarnation
                .is_none());
            assert!(!restored.damage_dealt_this_turn[0].is_combat);
        }
        assert!(
            !restored.layers_dirty.is_dirty(),
            "{history:?}: the restore finalized with layers flushed"
        );
        let latch = &obj.dealt_damage_kinds;
        assert_eq!(
            (
                latch.has(DamageKindFilter::CombatOnly),
                latch.has(DamageKindFilter::NoncombatOnly),
                has_hexproof(obj),
            ),
            history
                .expected()
                .expect("a restored history has expectations"),
            "{history:?}: (combat latch, noncombat latch, hexproof)"
        );
    }

    #[test]
    fn restore_game_state_inner_recovers_old_save_damage_kinds() {
        let db = std::sync::Arc::new(ruric_face_db());
        for history in HISTORIES {
            clear_game_state();
            set_multiplayer_mode(false);
            CARD_DB.with(|cell| *cell.borrow_mut() = Some(std::sync::Arc::clone(&db)));
            let (pre, ruric, json) = old_save(&db, history);
            let result = restore_game_state_inner(&json.to_string());
            if history.expected().is_none() {
                let error = result
                    .err()
                    .unwrap_or_else(|| panic!("{history:?}: an ambiguous save must be refused"));
                assert!(
                    error.to_string().contains("ambiguous"),
                    "{history:?}: refused for the ambiguity, got: {error}"
                );
                continue;
            }
            result.unwrap_or_else(|error| panic!("{history:?}: restore failed: {error}"));
            let restored =
                with_installed_state(|state| state.clone()).expect("restored state installed");
            assert_restored(history, &pre, &restored, ruric);
        }
        clear_game_state();
    }
}

#[cfg(test)]
mod accepted_limited_registration_tests {
    use super::*;
    use engine::game::deck_loading::{AcceptedLimitedCopy, AcceptedLimitedSlot};
    use engine::types::card_printing::{
        CardFinish, CardPrinting, DeckPrinting, DeckSection, FoilTreatment,
    };
    use engine::types::game_state::RandomDraw;
    use engine::types::zones::Zone;
    use rand::seq::SliceRandom;

    const RATS: &str = "Typhoid Rats";
    const GYRUDA: &str = "Gyruda, Doom of Depths";
    const CRYPT: &str = "Blood Crypt";
    const REVERSIBLE: &str = "Blood Crypt // Blood Crypt";
    const FOIL: CardFinish = CardFinish::Foil(FoilTreatment::Standard);
    const SEED: u64 = 4910;

    fn printing(set: &str, number: &str, finish: CardFinish) -> CardPrinting {
        let mut printing = CardPrinting::owner(set, number);
        printing.finish = Some(serde_json::json!(finish));
        printing
    }

    fn copy(name: &str, printing: Option<CardPrinting>) -> AcceptedLimitedCopy {
        AcceptedLimitedCopy {
            name: name.into(),
            printing,
        }
    }

    fn start(
        player: PlayerDeckList,
        registration: Option<AcceptedLimitedRegistration>,
    ) -> Result<ActionResult, serde_json::Value> {
        start_with_options(
            player,
            registration,
            Some(40),
            FormatConfig::limited(),
            InitSessionKind::Local,
        )
    }

    fn start_with_options(
        player: PlayerDeckList,
        registration: Option<AcceptedLimitedRegistration>,
        minimum: Option<u32>,
        format: FormatConfig,
        kind: InitSessionKind,
    ) -> Result<ActionResult, serde_json::Value> {
        clear_game_state();
        set_multiplayer_mode(false);
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
        CARD_DB.with(|cell| cell.replace(Some(std::sync::Arc::new(db))));
        initialize_game_inner(
            Some(Ok(DeckList {
                player,
                opponent: PlayerDeckList {
                    main_deck: vec!["Forest".into(); 40],
                    ..Default::default()
                },
                ..Default::default()
            })),
            SEED,
            Some(Ok(serde_json::to_value(format).unwrap())),
            MatchConfig::default(),
            2,
            Some(0),
            minimum,
            registration.map(|registration| Ok(vec![Some(registration), None])),
            kind,
        )
    }

    #[test]
    fn exact_draft_launch_without_a_pod_minimum_uses_limited_default() {
        let chosen = printing("isd", "120", FOIL);
        let player = PlayerDeckList {
            main_deck: std::iter::once(RATS.into())
                .chain(std::iter::repeat_n("Forest".into(), 39))
                .collect(),
            ..Default::default()
        };
        let registration = AcceptedLimitedRegistration {
            main_slots: std::iter::once(AcceptedLimitedSlot::Physical(copy(
                RATS,
                Some(chosen.clone()),
            )))
            .chain(std::iter::repeat_n(AcceptedLimitedSlot::Virtual, 39))
            .collect(),
            sideboard: vec![],
            companion_index: None,
        };
        for kind in [InitSessionKind::Local, InitSessionKind::MultiplayerHost] {
            start_with_options(
                player.clone(),
                Some(registration.clone()),
                None,
                FormatConfig::limited(),
                kind,
            )
            .expect("the engine supplies the draft minimum");
            with_installed_state(|state| {
                assert_eq!(state.format_config.deck_size.min_cards(), 40);
                let rats = state
                    .objects
                    .values()
                    .find(|object| object.name == RATS)
                    .unwrap();
                assert_eq!(rats.printing.get().as_deref(), Some(&chosen));
            })
            .expect("draft start installs an engine state");

            let mut short_deck = player.clone();
            short_deck.main_deck.truncate(20);
            let mut short_registration = registration.clone();
            short_registration.main_slots.truncate(20);
            start_with_options(
                short_deck,
                Some(short_registration),
                Some(20),
                FormatConfig::limited(),
                kind,
            )
            .expect("an explicit cube minimum authorizes the shorter deck");
            with_installed_state(|state| {
                assert_eq!(state.format_config.deck_size.min_cards(), 20);
            })
            .unwrap();
            let refusal = start_with_options(
                player.clone(),
                Some(registration.clone()),
                None,
                FormatConfig::freeform(),
                kind,
            )
            .unwrap_err();
            assert!(refusal.to_string().contains("require a Limited draft deck"));
        }
    }

    #[test]
    fn draft_wasm_loads_sparse_accepted_registration() {
        let rat_foil = printing("isd", "120", FOIL);
        let rat_nonfoil = printing("isd", "120", CardFinish::Nonfoil);
        let crypt_foil = printing("ecl", "262", FOIL);
        let crypt_reversible = printing("ecl", "349", CardFinish::Nonfoil);
        let forest_foil = printing("otj", "276", FOIL);
        let forest_art = CardPrinting::owner("m21", "272");
        let player = PlayerDeckList {
            main_deck: [RATS, CRYPT, REVERSIBLE, CRYPT]
                .into_iter()
                .map(str::to_owned)
                .chain(std::iter::repeat_n("Forest".into(), 36))
                .collect(),
            sideboard: vec![RATS.into()],
            printings: vec![
                DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: "Forest".into(),
                    count: 1,
                    printing: forest_art.clone(),
                },
                DeckPrinting {
                    section: DeckSection::Sideboard,
                    name: RATS.into(),
                    count: 1,
                    printing: CardPrinting::owner("isd", "120"),
                },
            ],
            ..Default::default()
        };

        for (chosen, remaining) in [(&rat_foil, &rat_nonfoil), (&rat_nonfoil, &rat_foil)] {
            let registration = AcceptedLimitedRegistration {
                main_slots: [
                    copy(RATS, Some(chosen.clone())),
                    copy(CRYPT, Some(crypt_foil.clone())),
                    copy(REVERSIBLE, None),
                    copy(REVERSIBLE, Some(crypt_reversible.clone())),
                    copy("Forest", Some(forest_foil.clone())),
                ]
                .into_iter()
                .map(AcceptedLimitedSlot::Physical)
                .chain(std::iter::repeat_n(AcceptedLimitedSlot::Virtual, 35))
                .collect(),
                sideboard: vec![copy(RATS, Some(remaining.clone()))],
                companion_index: None,
            };
            start(player.clone(), Some(registration)).expect("accepted sparse deck starts");
            let assert_exact_printings = |state: &GameState| {
                let mut objects: Vec<_> = state
                    .objects
                    .values()
                    .filter(|object| {
                        object.owner.0 == 0 && matches!(object.zone, Zone::Hand | Zone::Library)
                    })
                    .collect();
                objects.sort_unstable_by_key(|object| object.id);
                let mut placement: Vec<_> = (0..40).collect();
                let mut shuffle_state = GameState::new(FormatConfig::limited(), 2, SEED);
                placement.shuffle(shuffle_state.rng.draw(RandomDraw::Placement));
                assert_eq!(objects.len(), placement.len());
                let mut submitted: Vec<_> = objects.into_iter().zip(placement).collect();
                submitted.sort_unstable_by_key(|(_, ordinal)| *ordinal);
                let stamp = |ordinal: usize| {
                    submitted[ordinal]
                        .0
                        .printing
                        .get()
                        .as_deref()
                        .filter(|stamp| stamp.automatic_art_catalog_version.is_none())
                };
                assert_eq!(submitted[0].0.name, RATS);
                assert_eq!(stamp(0), Some(chosen));
                assert!(submitted[1..4]
                    .iter()
                    .all(|(object, _)| object.name == CRYPT));
                assert_eq!(
                    [stamp(1), stamp(2), stamp(3)],
                    [Some(&crypt_foil), None, Some(&crypt_reversible)]
                );
                assert_eq!(
                    [stamp(4), stamp(5)],
                    [Some(&forest_foil), Some(&forest_art)]
                );

                let pool = &state.deck_pools[0];
                let [rats] = pool.current_sideboard.as_slice() else {
                    panic!("expected one residual Rat");
                };
                assert_eq!((rats.card.name.as_str(), rats.count), (RATS, 1));
                assert_eq!(
                    pool.printings.get().as_ref().unwrap().printing_of(
                        DeckSection::Sideboard,
                        &rats.card,
                        0
                    ),
                    Some(remaining)
                );
            };
            with_installed_state(assert_exact_printings).unwrap();
            let recording = export_replay_log().expect("exact launch is exportable");
            assert_eq!(load_replay_for_playback_inner(&recording), Ok(0));
            REPLAY_PLAYER.with(|cell| {
                let mut player = cell.take().expect("replay was loaded");
                assert_exact_printings(player.seek(0).expect("replay reconstructed the draft"));
            });
        }

        start(player.clone(), None).expect("names-only draft starts");
        let recording = export_replay_log().unwrap();
        let mut older: serde_json::Value = serde_json::from_str(&recording).unwrap();
        older["format_version"] = serde_json::json!(7);
        assert!(older["header"].get("accepted_registrations").is_none());
        assert_eq!(load_replay_for_playback_inner(&older.to_string()), Ok(0));

        let unstamped = AcceptedLimitedRegistration {
            main_slots: player
                .main_deck
                .iter()
                .map(|name| AcceptedLimitedSlot::Physical(copy(name, None)))
                .collect(),
            sideboard: vec![copy(RATS, None)],
            companion_index: None,
        };
        for (registration, expected) in [
            (Some(unstamped), None),
            (None, Some(CardPrinting::owner("isd", "120"))),
        ] {
            start(player.clone(), registration).expect("both generations of registration start");
            with_installed_state(|state| {
                let owner_art_count = state
                    .objects
                    .values()
                    .filter(|object| {
                        object.owner == PlayerId(0)
                            && object.name == "Forest"
                            && object.printing.get().as_deref() == Some(&forest_art)
                    })
                    .count();
                assert_eq!(owner_art_count, usize::from(expected.is_some()));
                let pool = &state.deck_pools[0];
                let [rats] = pool.current_sideboard.as_slice() else {
                    panic!("expected the residual Rat");
                };
                assert_eq!(rats.count, 1);
                let actual = pool
                    .printings
                    .get()
                    .as_ref()
                    .and_then(|rows| rows.printing_of(DeckSection::Sideboard, &rats.card, 0));
                assert_eq!(actual, expected.as_ref());
            })
            .unwrap();
        }
    }

    #[test]
    fn draft_wasm_filters_historical_exclusions_before_companion_binding() {
        let gyruda = printing("iko", "351", FOIL);
        let mut player = PlayerDeckList {
            main_deck: vec!["Forest".into(); 40],
            companion: vec![GYRUDA.into()],
            ..Default::default()
        };
        for (excluded, collector_number) in
            [("Stone-Throwing Devils", "33"), ("Jeweled Bird", "66")]
        {
            let registration = AcceptedLimitedRegistration {
                main_slots: vec![AcceptedLimitedSlot::Virtual; 40],
                sideboard: vec![
                    copy(excluded, Some(CardPrinting::owner("arn", collector_number))),
                    copy(GYRUDA, Some(gyruda.clone())),
                    copy(RATS, None),
                ],
                companion_index: Some(1),
            };
            let started = start(player.clone(), Some(registration.clone()))
                .expect("playable complement starts");
            // CR 103.2b: The designated companion remains outside the game at reveal.
            assert!(
                matches!(started.waiting_for, WaitingFor::CompanionReveal { player: PlayerId(0), ref eligible_companions }
                if eligible_companions.iter().any(|choice| choice.name == GYRUDA))
            );
            let assert_companion = |state: &GameState| {
                let pool = &state.deck_pools[0];
                let [rats] = pool.current_sideboard.as_slice() else {
                    panic!("expected only the residual Rat");
                };
                assert_eq!((rats.card.name.as_str(), rats.count), (RATS, 1));
                let [companion] = pool.current_companion.as_slice() else {
                    panic!("expected the designated Gyruda");
                };
                assert_eq!(
                    pool.printings.get().as_ref().unwrap().printing_of(
                        DeckSection::Companion,
                        &companion.card,
                        0
                    ),
                    Some(&gyruda)
                );
            };
            with_installed_state(assert_companion).unwrap();
            let recording = export_replay_log().expect("exact launch is exportable");
            assert_eq!(load_replay_for_playback_inner(&recording), Ok(0));
            REPLAY_PLAYER.with(|cell| {
                let mut player = cell.take().expect("replay was loaded");
                assert_companion(player.seek(0).expect("replay reconstructed the companion"));
            });

            let mut invalid = registration.clone();
            invalid.companion_index = Some(0);
            player.companion[0] = excluded.into();
            let refusal = start(player.clone(), Some(invalid)).unwrap_err();
            assert!(refusal
                .to_string()
                .contains("Excluded card designated as companion"));

            player.companion[0] = GYRUDA.into();
            let mut invalid = registration;
            invalid.sideboard.push(copy("Abbey Matron", None));
            let refusal = start(player.clone(), Some(invalid)).unwrap_err();
            assert!(refusal.to_string().contains("sideboard:Abbey Matron"));
            assert!(with_installed_state(|_| ()).is_err());
        }
    }
}

/// Saves from before structured Mill counts and Stagger recipients restore
/// through the production reader and still play their printed behavior.
#[cfg(test)]
mod legacy_replacement_restore_tests {
    use super::legacy_replacement_witnesses::{
        legacy_export, replacement_export, ReplacementWitnesses,
    };
    use super::*;
    use engine::game::scenario::GameRunner;
    use engine::types::game_state::PersistedGameState;
    use serde_json::Value;
    use std::sync::Arc;

    #[test]
    fn restore_game_state_inner_plays_legacy_mill_and_stagger() {
        let export = replacement_export();
        let legacy_db = CardDatabase::from_json_str(&legacy_export(export.clone()))
            .expect("read old printed faces for the save");
        let (runner, witnesses) = ReplacementWitnesses::stage(&legacy_db);
        let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
            .expect("serialize the old live definitions");

        let mut without_faces = export.clone();
        without_faces.remove("bruvac the grandiloquent");
        without_faces.remove("lightning, army of one");
        // Restore refreshes printed definitions from any matching database faces.
        // Without those faces, the saved definitions reach the runtime fallbacks.
        for restore_export in [export, without_faces] {
            clear_game_state();
            set_multiplayer_mode(false);
            let db = CardDatabase::from_json_str(&Value::Object(restore_export).to_string())
                .expect("read installed card database");
            CARD_DB.with(|cell| *cell.borrow_mut() = Some(Arc::new(db)));
            restore_game_state_inner(&json).expect("restore legacy game state");
            let state =
                with_installed_state(|state| state.clone()).expect("restored game installed");
            let mut runner = GameRunner::from_state(state);
            witnesses.assert_mill(&mut runner);
            witnesses.assert_stagger(&mut runner);
        }
        clear_game_state();
        CARD_DB.with(|cell| *cell.borrow_mut() = None);
    }
}
