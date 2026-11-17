//! Shared card-data fixtures for the engine integration tests.
//!
//! These tests run under `cargo nextest`, which executes every test in its own
//! process. A process-wide `OnceLock` therefore can't be shared *across* tests —
//! each test re-pays whatever it loads. Deserializing the full ~90 MB
//! `client/public/card-data.json` costs tens of seconds per test in a debug
//! build, but the suite only references a few hundred distinct cards.
//!
//! So [`shared_card_db`] loads a small committed fixture
//! (`tests/fixtures/integration_cards.json.gz`, a strict subset of the export) that
//! parses in milliseconds. Regenerate it with `python3 scripts/gen-test-fixture.py`
//! after adding a test that references a new card; set `FORGE_TEST_FULL_DB=1` to
//! force the full export. [`shared_card_export_json`] still loads the full export
//! for the few drift-guard tests that must inspect every card.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use engine::database::card_db::CardDatabase;
use engine::game::scenario::GameRunner;
use engine::game::triggers::trigger_source_context_for_latch;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    GameState, NamedChoiceSource, NamedChoiceSourceBinding, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::TargetRef;
use flate2::read::GzDecoder;
use serde_json::{Map, Value};

/// Builds the exact object-and-resolution authority used by persisted named
/// choice fixtures. Test prompts must not retain a raw object id as authority.
pub fn exact_named_choice_source(state: &GameState, object_id: ObjectId) -> NamedChoiceSource {
    let context = trigger_source_context_for_latch(state, state.objects.get(&object_id).unwrap());
    NamedChoiceSource::from_trigger_source(
        context,
        NamedChoiceSourceBinding::ExactObjectAndResolution,
    )
}

/// Build a card database containing exactly `faces`, and install it on `state`
/// as the resolution-time draw source.
///
/// CR 707.2 + CR 202.3: `Effect::CreateTokenCopyFromPool` (the Momir Basic
/// emblem) draws its random creature from `GameState::card_db` at resolution,
/// so a test that exercises it must install a database rather than pre-seeding
/// a pool. Keeping the database tiny keeps the draw's candidate set exactly the
/// faces the test declared.
pub fn install_synthetic_card_db(state: &mut GameState, faces: &[CardFace]) -> Arc<CardDatabase> {
    let export: Map<String, Value> = faces
        .iter()
        .map(|face| {
            (
                face.name.to_lowercase(),
                serde_json::to_value(face).expect("CardFace serializes"),
            )
        })
        .collect();
    let db = Arc::new(
        CardDatabase::from_json_str(&Value::Object(export).to_string())
            .expect("synthetic export should parse"),
    );
    engine::game::install_card_db(state, Arc::clone(&db));
    db
}

/// Path to the full parsed card-data export, relative to the engine crate root.
fn export_path() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let client_export = root.join("client/public/card-data.json");
    if client_export.exists() {
        client_export
    } else {
        root.join("data/card-data.json")
    }
}

/// Path to the curated integration-test fixture (a subset of the export).
// TWIN-SYNC: keep this fixture path in lockstep with src/test_support.rs.
fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/integration_cards.json.gz")
}

fn load_fixture(path: &Path) -> CardDatabase {
    let file = File::open(path).expect("fixture should open");
    let reader = BufReader::new(file);
    let decoder = GzDecoder::new(reader);
    CardDatabase::from_export_reader(decoder).expect("fixture should load")
}

/// Returns the shared, process-wide card database, loading it on first use.
///
/// Loads the curated fixture by default (fast). Falls back to the full export
/// when `FORGE_TEST_FULL_DB=1` is set or the fixture is absent. Returns `None`
/// only when neither file exists (e.g. CI without the card-data pipeline and no
/// committed fixture); the decision is cached for the whole binary.
pub fn shared_card_db() -> Option<&'static CardDatabase> {
    static DB: OnceLock<Option<CardDatabase>> = OnceLock::new();
    DB.get_or_init(|| {
        let fixture = fixture_path();
        if std::env::var_os("FORGE_TEST_FULL_DB").is_none() && fixture.exists() {
            return Some(load_fixture(&fixture));
        }
        let path = export_path();
        if !path.exists() {
            eprintln!("skipping: full card-data export not generated");
            return None;
        }
        Some(CardDatabase::from_export(&path).expect("export should load"))
    })
    .as_ref()
}

/// Returns the raw card-data export as a JSON object, loading it on first use.
///
/// Drift-guard tests inspect the *serialized* ability structure (raw tags)
/// rather than the parsed [`CardDatabase`], so they need the untyped JSON. These
/// are the few tests that must scan every card, so they parse the full ~90 MB
/// export (~13 s in debug); the decision is cached for the whole binary. Returns
/// `None` when the export is absent.
pub fn shared_card_export_json() -> Option<&'static Map<String, Value>> {
    static JSON: OnceLock<Option<Map<String, Value>>> = OnceLock::new();
    JSON.get_or_init(|| {
        let path = export_path();
        if !path.exists() {
            eprintln!("skipping: client/public/card-data.json not generated");
            return None;
        }
        let raw = std::fs::read_to_string(&path).expect("export should be readable");
        match serde_json::from_str(&raw).expect("export should be valid JSON") {
            Value::Object(map) => Some(map),
            _ => panic!("export root should be a JSON object"),
        }
    })
    .as_ref()
}

/// Assert one exact damage event from `source_id` to `target`.
pub fn assert_damage_dealt(
    events: &[GameEvent],
    source_id: ObjectId,
    target: TargetRef,
    amount: u32,
    is_combat: bool,
) {
    let matching = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::DamageDealt {
                    source_id: actual_source,
                    target: actual_target,
                    amount: actual_amount,
                    is_combat: actual_is_combat,
                    ..
                } if *actual_source == source_id
                    && *actual_target == target
                    && *actual_amount == amount
                    && *actual_is_combat == is_combat
            )
        })
        .count();
    assert_eq!(matching, 1, "expected exactly one matching damage event");
}

/// Assert that no damage event in `events` has `target` as its recipient.
pub fn assert_no_damage_to(events: &[GameEvent], target: TargetRef) {
    assert!(
        events.iter().all(|event| !matches!(
            event,
            GameEvent::DamageDealt {
                target: actual_target,
                ..
            } if *actual_target == target
        )),
        "expected no damage event to {target:?}"
    );
}

/// Resolve the current stack through public actions and return every event those
/// actions emit. Stops at an interactive prompt the generic helper must not
/// answer on behalf of the test.
pub fn advance_until_stack_empty_and_collect_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..40 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            _ => break,
        };
        let result = runner
            .act(action)
            .expect("stack-driving action should succeed");
        events.extend(result.events);
    }
    events
}

/// Applies one recorded command through its owning authority's applier, the
/// replay a journal slice is checked by. The error is the applier's, rendered.
pub fn try_apply_resolved_command(
    state: &mut GameState,
    command: &ResolvedRulesCommand,
) -> Result<(), String> {
    fn render(error: impl std::fmt::Debug) -> String {
        format!("{error:?}")
    }
    match command {
        ResolvedRulesCommand::ManaInsert(command) => {
            state.apply_resolved_mana_insert(command).map_err(render)
        }
        ResolvedRulesCommand::ManaSpend(command) => {
            state.apply_resolved_mana_spend(command).map_err(render)
        }
        ResolvedRulesCommand::PlayerEdit(command) => {
            state.apply_resolved_player_edit(command).map_err(render)
        }
        ResolvedRulesCommand::ObjectStatus(command) => {
            engine::game::object_state::apply_resolved_object_edit(state, command).map_err(render)
        }
        ResolvedRulesCommand::ObjectCounter(command) => {
            engine::game::effects::counters::apply_resolved_counter_edit(state, command)
                .map_err(render)
        }
        ResolvedRulesCommand::ObjectTransform(command) => {
            engine::game::transform::apply_resolved_transform(state, command).map_err(render)
        }
        ResolvedRulesCommand::Attachment(command) => {
            engine::game::effects::attach::apply_resolved_attachment(state, command).map_err(render)
        }
        ResolvedRulesCommand::DelayedTriggerInstall(command) => {
            engine::game::triggers::apply_resolved_delayed_trigger(state, command.as_ref())
                .map_err(render)
        }
        ResolvedRulesCommand::ContinuousEffect(command) => state
            .apply_resolved_continuous_effect_edit(command.as_ref())
            .map_err(render),
        ResolvedRulesCommand::CombatMembership(command) => {
            engine::game::combat::apply_resolved_combat_membership(state, command).map_err(render)
        }
        ResolvedRulesCommand::ControllerOverride(command) => {
            engine::game::zones::apply_resolved_controller_override(state, command).map_err(render)
        }
        ResolvedRulesCommand::EntryProvenance(command) => {
            engine::game::zones::apply_resolved_entry_provenance(state, command).map_err(render)
        }
        ResolvedRulesCommand::ObjectCease(command) => {
            engine::game::zones::apply_resolved_object_cease(state, command).map_err(render)
        }
        ResolvedRulesCommand::PlayerLeave(command) => {
            engine::game::elimination::apply_resolved_player_leave(state, command).map_err(render)
        }
        ResolvedRulesCommand::TokenCreation(command) => {
            engine::game::effects::token::apply_resolved_token_creation(state, command)
                .map_err(render)
        }
        ResolvedRulesCommand::LedgerEdit(command) => {
            engine::game::ledger::apply_resolved_ledger_edit(state, command).map_err(render)
        }
        ResolvedRulesCommand::LibraryShuffle(command) => {
            engine::game::library::apply_resolved_library_shuffle(state, command, &mut Vec::new())
                .map_err(render)
        }
        ResolvedRulesCommand::ZoneChange(command) => {
            engine::game::zones::apply_resolved_zone_change(state, command).map_err(render)
        }
        ResolvedRulesCommand::Information(command) => {
            state.apply_resolved_information(command).map_err(render)
        }
        ResolvedRulesCommand::FrameTransition(command) => state
            .apply_resolved_frame_transition(command.as_ref())
            .map_err(render),
        ResolvedRulesCommand::TriggerCollection(command) => {
            engine::game::triggers::apply_resolved_trigger_collection(state, command)
                .map_err(render)
        }
        ResolvedRulesCommand::StackPush(command) => {
            engine::game::stack::apply_resolved_stack_push(state, command.as_ref()).map_err(render)
        }
        ResolvedRulesCommand::StackEntryFinalize(command) => {
            engine::game::stack::apply_resolved_stack_entry_finalize(state, command.as_ref())
                .map_err(render)
        }
        ResolvedRulesCommand::UncommittedTriggerRemoval(command) => {
            engine::game::stack::apply_resolved_uncommitted_trigger_removal(state, command.as_ref())
                .map_err(render)
        }
        ResolvedRulesCommand::StackRemoval(command) => {
            engine::game::stack::apply_resolved_stack_removal(state, command.as_ref())
                .map_err(render)
        }
        ResolvedRulesCommand::StackEntryEdit(command) => {
            engine::game::stack::apply_resolved_stack_entry_edit(state, command.as_ref())
                .map_err(render)
        }
    }
}
