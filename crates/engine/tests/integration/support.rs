//! Shared card-data fixtures for the engine integration tests.
//!
//! These tests run under `cargo nextest`, which executes every test in its own
//! process. A process-wide `OnceLock` therefore can't be shared *across* tests —
//! each test re-pays whatever it loads. Deserializing the full ~90 MB
//! `client/public/card-data.json` costs tens of seconds per test in a debug
//! build, but the suite only references a few hundred distinct cards.
//!
//! So [`shared_card_db`] loads a small committed fixture
//! (`tests/fixtures/integration_cards/`, a strict subset of the export) that
//! parses in milliseconds. Regenerate it with `python3 scripts/gen-test-fixture.py`
//! after adding a test that references a new card; set `FORGE_TEST_FULL_DB=1` to
//! force the full export. [`shared_card_export_json`] still loads the full export
//! for the few drift-guard tests that must inspect every card.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::database::card_db::CardDatabase;
use engine::database::integration_fixture;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::trigger_source_context_for_latch;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    AbilityTag, CoinFlipResult, ControllerRef, QuantityModification, ReplacementCondition,
    ReplacementDefinition, TargetFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, ManaChoice, NamedChoiceSource, NamedChoiceSourceBinding,
    PendingTriggerSummary, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoice, InteractionChoiceId, InteractionOpportunityResponse,
    InteractionPresentationSurface, InteractionResponse, InteractionResponseSpec,
    InteractionSessionId, InteractionSubmission, SelectionConstraint, ViewerInteraction,
};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType};
use engine::types::replacements::ReplacementEvent;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;
use engine::types::{PlayerId, TargetRef};
use serde_json::{Map, Value};

/// The coins a `CoinFlipKeepChoice` offers, one row per flip; `true` is a won coin.
pub fn coin_sets(sets: &[Vec<CoinFlipResult>]) -> Vec<Vec<bool>> {
    sets.iter()
        .map(|coins| {
            coins
                .iter()
                .map(|coin| *coin == CoinFlipResult::Won)
                .collect()
        })
        .collect()
}

/// The coins of a keep prompt over exactly one flip; `true` is a won coin.
pub fn only_coin_set(sets: &[Vec<CoinFlipResult>]) -> Vec<bool> {
    let [coins] = <[Vec<bool>; 1]>::try_from(coin_sets(sets))
        .unwrap_or_else(|sets| panic!("one flip is on the table, got {sets:?}"));
    coins
}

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

fn load_fixture() -> CardDatabase {
    CardDatabase::from_integration_fixture_cached().expect("fixture should load")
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
        if std::env::var_os("FORGE_TEST_FULL_DB").is_none() && integration_fixture::exists() {
            return Some(load_fixture());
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

/// The permanents that left the battlefield in `events`, in that order.
pub fn battlefield_departures(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                ..
            } => Some(*object_id),
            _ => None,
        })
        .collect()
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
    engine::game::period_batch::apply_command(state, command).map_err(|error| format!("{error:?}"))
}

/// The serialized state without the prompt-transition journal entries, the node markers left
/// alone by their removal, and the ordinal gaps both leave: command and settlement-node ordinals
/// are renumbered to the count of kept ones below them, wherever the state holds one.
pub fn state_modulo_journal_ordinals(state: &GameState) -> Value {
    let mut value = serde_json::to_value(state).expect("state serializes");
    let journal = &mut value["resolved_rules_journal"];
    let ordinal = |entry: &Value, key: &str| entry[key].as_u64().expect("ordinals are integers");
    let entries = journal["entries"].as_array_mut().expect("journal entries");
    let mut removed: std::collections::BTreeSet<u64> = entries
        .iter()
        .filter(|entry| entry["command"].get("PromptTransition").is_some())
        .map(|entry| ordinal(entry, "ordinal"))
        .collect();
    let markers: Vec<(u64, Value)> = entries
        .iter()
        .filter(|entry| entry.get("command").is_none_or(Value::is_null))
        .map(|entry| (ordinal(entry, "ordinal"), entry["node"].clone()))
        .collect();
    let mut removed_nodes = Vec::new();
    for node in journal["nodes"].as_array_mut().expect("journal nodes") {
        let identity = node["identity"].clone();
        let Some(ordinals) = node
            .get_mut("journal_ordinals")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let before = ordinals.len();
        ordinals.retain(|o| !removed.contains(&o.as_u64().expect("ordinals are integers")));
        let marker_only = ordinals.len() == 1
            && markers.iter().any(|(marker, marked)| {
                Some(*marker) == ordinals[0].as_u64() && *marked == identity
            });
        if ordinals.len() < before && marker_only {
            removed.insert(ordinals[0].as_u64().expect("ordinals are integers"));
            removed_nodes.push(ordinal(node, "ordinal"));
        }
    }
    let entries = journal["entries"].as_array_mut().expect("journal entries");
    entries.retain(|entry| !removed.contains(&ordinal(entry, "ordinal")));
    let kept_commands: Vec<u64> = entries.iter().map(|e| ordinal(e, "ordinal")).collect();
    let nodes = journal["nodes"].as_array_mut().expect("journal nodes");
    nodes.retain(|node| !removed_nodes.contains(&ordinal(node, "ordinal")));
    let kept_nodes: Vec<u64> = nodes.iter().map(|n| ordinal(n, "ordinal")).collect();
    let rank = |kept: &[u64], o: u64| Value::from(kept.iter().filter(|k| **k < o).count());

    fn renumber(value: &mut Value, command: &dyn Fn(u64) -> Value, node: &dyn Fn(u64) -> Value) {
        match value {
            Value::Object(map) => {
                if map.len() == 1 {
                    let (key, inner) = map.iter_mut().next().expect("one key");
                    if let Some(o) = inner.as_u64() {
                        match key.as_str() {
                            "Proposal" | "PlayerLeave" => return *inner = command(o),
                            "ActivatedMana" | "TriggeredMana" | "Payment" => {
                                return *inner = node(o)
                            }
                            _ => {}
                        }
                    }
                }
                map.values_mut()
                    .for_each(|inner| renumber(inner, command, node));
            }
            Value::Array(items) => items
                .iter_mut()
                .for_each(|inner| renumber(inner, command, node)),
            _ => {}
        }
    }
    let command = |o: u64| rank(&kept_commands, o);
    let node = |o: u64| rank(&kept_nodes, o);
    renumber(&mut value, &command, &node);
    let journal = &mut value["resolved_rules_journal"];
    journal["next_command_ordinal"] =
        command(journal["next_command_ordinal"].as_u64().expect("allocator"));
    journal["next_settlement_node_ordinal"] = node(
        journal["next_settlement_node_ordinal"]
            .as_u64()
            .expect("allocator"),
    );
    for entry in journal["entries"].as_array_mut().expect("journal entries") {
        entry["ordinal"] = command(ordinal(entry, "ordinal"));
    }
    for node_value in journal["nodes"].as_array_mut().expect("journal nodes") {
        node_value["ordinal"] = node(ordinal(node_value, "ordinal"));
        if let Some(ordinals) = node_value
            .get_mut("journal_ordinals")
            .and_then(Value::as_array_mut)
        {
            for o in ordinals.iter_mut() {
                *o = command(o.as_u64().expect("ordinals are integers"));
            }
        }
    }
    if let Some(settles) = journal.get_mut("settles").and_then(Value::as_array_mut) {
        for o in settles.iter_mut() {
            *o = command(o.as_u64().expect("ordinals are integers"));
        }
    }
    value
}

/// CR 615.13: what one parked two-phase damage batch has prevented so far — its
/// `ParkedDamageBatch::prevention_tally`, published once when the batch completes.
pub struct ParkedBatchView {
    pub tally: Vec<engine::types::game_state::PreventedDamageEntry>,
}

/// The parked damage batches on the resolution stack (each an
/// `Effect::ResumeDamageBatch` carrier), bottom first.
pub trait ParkedBatchViews {
    fn parked_batch_views(&self) -> Vec<ParkedBatchView>;
}

impl ParkedBatchViews for engine::types::game_state::GameState {
    fn parked_batch_views(&self) -> Vec<ParkedBatchView> {
        self.resolution_stack
            .iter()
            .filter_map(|frame| match frame {
                engine::types::resolution::ResolutionFrame::AbilityContinuation(frame)
                    if matches!(
                        frame.pending.chain.effect,
                        engine::types::ability::Effect::ResumeDamageBatch { .. }
                    ) =>
                {
                    Some(ParkedBatchView {
                        tally: frame
                            .pending
                            .chain
                            .context
                            .parked_damage_batch
                            .as_deref()
                            .map(|parked| parked.prevention_tally.clone())
                            .unwrap_or_default(),
                    })
                }
                _ => None,
            })
            .collect()
    }
}

/// How a loop-shortcut test driver answers the prompts one repetition raises.
pub struct LoopPromptAnswers<F> {
    /// The creature targeted by an untap/tap trigger (e.g. Retreat to Coralhelm).
    pub untap: Option<ObjectId>,
    /// The land returned to hand by a bounce trigger (e.g. Azorius Chancery).
    pub bounce: Option<ObjectId>,
    /// Orders a simultaneous trigger-ordering prompt given its [`PendingTriggerSummary`] slice.
    pub order: F,
}

/// Answers prompts until the stack settles at a priority window or a loop shortcut is offered;
/// returns whether a shortcut was offered. Panics immediately on any unexpected prompt.
pub fn settle_loop_repetition<F: FnMut(&[PendingTriggerSummary]) -> Vec<usize>>(
    runner: &mut GameRunner,
    answers: &mut LoopPromptAnswers<F>,
) -> bool {
    for _ in 0..2_000 {
        match runner.state().waiting_for.clone() {
            WaitingFor::LoopShortcut { .. } => return true,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return false,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (answers.order)(&triggers);
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order the triggers");
            }
            // Retreat to Coralhelm: "You may tap or untap target creature."
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("choose the tap-or-untap mode");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: answers.untap.map(TargetRef::Object),
                    })
                    .expect("target the creature to untap");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                let land = answers
                    .bounce
                    .filter(|land| cards.contains(land))
                    .unwrap_or(cards[0]);
                runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("return the land");
            }
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                let untap = branches
                    .iter()
                    .position(|branch| {
                        branch
                            .description
                            .as_deref()
                            .is_some_and(|text| text.to_lowercase().contains("untap"))
                    })
                    .expect("an untap branch");
                runner
                    .act(GameAction::ChooseBranch { index: untap })
                    .expect("choose untap");
            }
            other => panic!("unhandled prompt: {other:?}"),
        }
    }
    panic!("the repetition did not settle");
}

/// Activates `source`'s ability `ability_index` and settles; returns whether a shortcut was
/// offered.
pub fn run_loop_repetition<F: FnMut(&[PendingTriggerSummary]) -> Vec<usize>>(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    answers: &mut LoopPromptAnswers<F>,
) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the loop's ability");
    settle_loop_repetition(runner, answers)
}

/// Repeats until a shortcut is offered, at most `limit` times; returns the repetitions performed
/// by hand.
pub fn repeat_until_shortcut_offered<F: FnMut(&[PendingTriggerSummary]) -> Vec<usize>>(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    answers: &mut LoopPromptAnswers<F>,
    limit: usize,
) -> usize {
    for performed in 1..=limit {
        if run_loop_repetition(runner, source, ability_index, answers) {
            return performed;
        }
    }
    panic!("no loop shortcut was offered in {limit} repetitions");
}

/// The fixed iteration count stated by an open `WaitingFor::LoopShortcut` offer.
pub fn offered_shortcut_count(state: &GameState) -> u32 {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!(
            "expected a loop shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    match schema.iteration_count {
        IterationCount::Fixed(n) => n,
        IterationCount::WithoutEnd => panic!("the offer states no count"),
    }
}

/// CR 733.2b + CR 733.2c: P0 proposes `n` repetitions and P1 accepts; returns the take's events.
pub fn accept_shortcut(runner: &mut GameRunner, n: u32) -> Vec<GameEvent> {
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        })
        .expect("P0 proposes the shortcut");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == P1),
        "P1 responds: {:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("P1 accepts the shortcut")
        .events;
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the take ends with P0's priority: {:?}",
        runner.state().waiting_for
    );
    events
}

/// Counts battlefield permanents with exact name `name`.
pub fn named_on_battlefield(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == name)
        .count()
}

/// A v0.137.0-shaped persisted save of `state`: the current capture with every
/// `resolving_stack_metadata` key removed, as the released writer omitted it.
pub fn strip_resolving_stack_metadata_as_v0137(
    state: &engine::types::game_state::GameState,
) -> engine::types::game_state::PersistedGameState {
    let persisted = engine::types::game_state::PersistedGameState::capture(state.clone());
    let mut value = serde_json::to_value(&persisted).expect("serialize persisted state");
    fn strip_key(val: &mut serde_json::Value) {
        match val {
            serde_json::Value::Object(map) => {
                map.remove("resolving_stack_metadata");
                for child in map.values_mut() {
                    strip_key(child);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    strip_key(child);
                }
            }
            _ => {}
        }
    }
    strip_key(&mut value);
    serde_json::from_value(value)
        .expect("v0.137.0 payload without resolving_stack_metadata decodes")
}

/// CR 615.7: when a finite shield can't cover every simultaneous hit, it is offered separately on
/// each live dealer. Picks one point of that choice.
#[track_caller]
pub fn prevent_point_action(
    state: &GameState,
    chooser: PlayerId,
    shield_prefix: Option<&str>,
    recipient: TargetRef,
    dealers: &[ObjectId],
    chosen: ObjectId,
) -> GameAction {
    let WaitingFor::ReplacementChoice {
        player,
        kind: engine::types::game_state::ReplacementChoiceKind::DamageBatch,
        candidates,
        candidate_count,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected {chooser:?}'s shared prevention choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, chooser);
    assert_eq!(*candidate_count, candidates.len());
    let mut offered = std::collections::BTreeSet::new();
    let mut selected = None;
    for (index, candidate) in candidates.iter().enumerate() {
        if shield_prefix.is_some_and(|prefix| !candidate.description.starts_with(prefix)) {
            continue;
        }
        let [row] = candidate.damage.as_ref().unwrap().rows.as_slice() else {
            panic!("expected one occurrence per prevention option");
        };
        assert_eq!(row.recipient, recipient);
        assert_eq!(row.max, 1);
        assert!(offered.insert(row.source.unwrap()));
        if row.source == Some(chosen) {
            selected = Some(index);
        }
    }
    assert_eq!(offered, dealers.iter().copied().collect());
    let index = selected.expect("chosen damage must still be eligible");
    let pick = engine::ai_support::candidate_actions_exact(state)
        .into_iter()
        .find(|c| matches!(c.action, GameAction::ChooseReplacement { index: i } if i == index))
        .expect("AI can select this prevention point");
    pick.action
}

/// Assert fallback only after the real producer has offered its candidates.
pub fn assert_legacy_replacement(
    state: &GameState,
    expected: engine::types::game_state::ReplacementChoiceKind,
) {
    let WaitingFor::ReplacementChoice {
        player,
        kind,
        candidates,
        candidate_count,
        ..
    } = &state.waiting_for
    else {
        panic!("missing replacement at {:?}", state.waiting_for);
    };
    assert_eq!(*kind, expected);
    assert!(!candidates.is_empty());
    assert_eq!(candidates.len(), *candidate_count);
    let viewer = engine::game::turn_control::authorized_submitter_for_player(state, *player);
    let envelope = serde_json::to_value(engine::game::derived_views::ClientGameStateRef::wrap(
        state,
        Some(viewer),
    ))
    .unwrap();
    assert_eq!(
        envelope["derived"]["unique_authorized_submitter"],
        serde_json::json!(viewer)
    );
    assert!(envelope["derived"].get("choice_presentation").is_none());
}

// --- Zabaz, the Glimmerwasp / Modular fixtures -----------------------------
//
// Shared by `zabaz_modular_trigger_counter_replacement` and
// `modular_counter_placement_origin`. Every card is built from its verbatim
// Oracle text; nothing is hand-attached.

pub const ZABAZ: &str = "Modular 1\nIf a modular triggered ability would put one or more +1/+1 counters on a creature you control, that many plus one +1/+1 counters are put on it instead.\n{R}: Destroy target artifact you control.\n{W}: Zabaz gains flying until end of turn.";
pub const ZABAZ_LINE_2: &str = "If a modular triggered ability would put one or more +1/+1 counters on a creature you control, that many plus one +1/+1 counters are put on it instead.";
pub const ARCBOUND_HYBRID: &str = "Haste\nModular 2 (This creature enters with two +1/+1 counters on it. When it dies, you may put its +1/+1 counters on target artifact creature.)";
pub const ARCBOUND_WORKER: &str = "Modular 1 (This creature enters with a +1/+1 counter on it. When it dies, you may put its +1/+1 counters on target artifact creature.)";
pub const ORNITHOPTER: &str = "Flying";
pub const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

/// CR 614.1a + CR 702.43a: the replacement Zabaz's second line denotes, derived
/// from the card text clause by clause — "If a modular triggered ability"
/// (origin gate), "would put one or more +1/+1 counters" (`AddCounter`,
/// +1/+1 only), "on a creature you control" (recipient scope), "that many plus
/// one … instead" (`Plus { value: 1 }`). Same shape as the parsed Hardened
/// Scales line plus the origin condition; carries no description.
pub fn zabaz_line2_replacement() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::AddCounter)
        .quantity_modification(QuantityModification::Plus { value: 1 })
        .counter_match(CounterMatch::OfType(CounterType::Plus1Plus1))
        .valid_card(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ))
        .condition(ReplacementCondition::PlacementByTaggedAbility {
            tag: AbilityTag::Modular,
        })
}

/// Structural reach-guard: Zabaz built from Oracle text carries exactly the
/// parsed line-2 replacement and the synthesized Modular 1 entry replacement
/// (CR 702.43a static half) — nothing hand-attached.
pub fn assert_parsed_zabaz_line2(state: &GameState, zabaz: ObjectId) {
    let defs: Vec<&ReplacementDefinition> = state.objects[&zabaz]
        .replacement_definitions
        .iter_all()
        .collect();
    assert_eq!(defs.len(), 2, "line 2 + Modular entry: {defs:?}");
    let add_counter: Vec<&&ReplacementDefinition> = defs
        .iter()
        .filter(|def| def.event == ReplacementEvent::AddCounter)
        .collect();
    assert_eq!(
        add_counter.len(),
        1,
        "exactly one parsed AddCounter replacement on Zabaz"
    );
    let mut parsed = (**add_counter[0]).clone();
    assert_eq!(parsed.description.as_deref(), Some(ZABAZ_LINE_2));
    parsed.description = None;
    assert_eq!(parsed, zabaz_line2_replacement());
    assert!(
        defs.iter().any(|def| def.event == ReplacementEvent::Moved
            && def.destination_zone == Some(Zone::Battlefield)),
        "the synthesized Modular entry replacement is present: {defs:?}"
    );
}

/// Zabaz, the Glimmerwasp from verbatim Oracle text, with one +1/+1 counter
/// (pregame board state for a 0/0 Modular 1 creature).
pub fn zabaz(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let zabaz = scenario
        .add_creature(player, "Zabaz, the Glimmerwasp", 0, 0)
        .as_artifact_creature()
        .as_legendary()
        .with_subtypes(vec!["Insect"])
        .with_mana_cost(ManaCost::generic(1))
        .from_oracle_text_with_keywords(&["Modular"], ZABAZ)
        .id();
    scenario.with_counter(zabaz, CounterType::Plus1Plus1, 1);
    zabaz
}

/// Arcbound Hybrid from verbatim Oracle text on the battlefield with its two
/// Modular 2 +1/+1 counters.
pub fn arcbound_hybrid(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let hybrid = scenario
        .add_creature(player, "Arcbound Hybrid", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Beast"])
        .with_mana_cost(ManaCost::generic(4))
        .from_oracle_text_with_keywords(&["Haste", "Modular"], ARCBOUND_HYBRID)
        .id();
    scenario.with_counter(hybrid, CounterType::Plus1Plus1, 2);
    hybrid
}

/// Arcbound Worker from verbatim Oracle text with `counters` pregame +1/+1
/// counters.
pub fn arcbound_worker(scenario: &mut GameScenario, player: PlayerId, counters: u32) -> ObjectId {
    let worker = scenario
        .add_creature(player, "Arcbound Worker", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(ManaCost::generic(1))
        .from_oracle_text_with_keywords(&["Modular"], ARCBOUND_WORKER)
        .id();
    if counters > 0 {
        scenario.with_counter(worker, CounterType::Plus1Plus1, counters);
    }
    worker
}

pub fn ornithopter(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
        .id()
}

pub fn bolt(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

pub fn p1p1(state: &GameState, object: ObjectId) -> u32 {
    state.objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Shared printed-card setup and public-action drivers for the damage census.
pub mod damage_census {
    use super::{assert_complete, shared_card_db};
    use engine::game::combat::AttackTarget;
    use engine::game::object_reads::Reader;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::GameAction;
    use engine::types::counter::CounterType;
    use engine::types::events::GameEvent;
    use engine::types::game_state::{CastPaymentMode, WaitingFor};
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;
    use engine::types::{PlayerId, TargetRef};

    pub const P2: PlayerId = PlayerId(2);

    pub fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
        s.add_real_card(
            player,
            name,
            zone,
            shared_card_db().expect("printed fixture"),
        )
    }

    pub fn fund(s: &mut GameScenario, player: PlayerId) {
        let mana = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
            ManaType::Colorless,
        ]
        .into_iter()
        .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect();
        s.with_mana_pool(player, mana);
    }

    pub fn table() -> GameScenario {
        funded_table(GameScenario::new())
    }

    fn funded_table(mut s: GameScenario) -> GameScenario {
        s.at_phase(Phase::PreCombatMain);
        fund(&mut s, P0);
        fund(&mut s, P1);
        s
    }

    pub fn zone(r: &GameRunner, id: ObjectId) -> Zone {
        r.state().objects[&id].zone
    }

    pub fn activation(source_id: ObjectId, ability_index: usize) -> GameAction {
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        }
    }

    pub fn choose(r: &mut GameRunner, target: TargetRef) {
        r.act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("choose the legal target");
    }

    pub fn three() -> GameScenario {
        let mut s = funded_table(GameScenario::new_n_player(3, 42));
        fund(&mut s, P2);
        s
    }

    pub fn exact<T: PartialEq + std::fmt::Debug>(actual: &[T], expected: &[T]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
        for item in expected {
            assert!(actual.contains(item), "{item:?} missing from {actual:?}");
        }
    }

    pub fn start(r: &mut GameRunner, object_id: ObjectId) {
        r.act(GameAction::CastSpell {
            object_id,
            card_id: r.state().objects[&object_id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce spell");
    }

    pub fn targets(r: &GameRunner, expected: &[TargetRef], optional: bool) {
        let slots = match &r.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                player: P0,
                target_slots,
                ..
            }
            | WaitingFor::TargetSelection {
                player: P0,
                target_slots,
                ..
            } => target_slots,
            other => panic!("expected P0's targets, got {other:?}"),
        };
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].optional, optional);
        exact(&slots[0].legal_targets, expected);
    }

    pub fn priority(r: &mut GameRunner, who: PlayerId) {
        for _ in 0..r.state().players.len() {
            if matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == who) {
                return;
            }
            r.pass_holding_team().expect("rotate priority");
        }
        panic!("no priority for {who:?}");
    }

    /// Everyone passes once. The events of that one round tell what resolved in it.
    pub fn round(r: &mut GameRunner) -> Vec<GameEvent> {
        (0..r.state().players.len())
            .flat_map(|_| r.pass_holding_team().expect("pass around the table"))
            .collect()
    }

    pub fn next_main(r: &mut GameRunner) {
        let turn = r.state().turn_number;
        // Empty attacks are automatic when nobody can attack. Stop at the first
        // main phase of the next turn even if no declaration prompt appeared.
        for _ in 0..32 {
            if r.state().turn_number != turn && r.state().phase == Phase::PreCombatMain {
                break;
            }
            match r.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    r.pass_holding_team().expect("advance to next main");
                }
                WaitingFor::DeclareAttackers { player, .. } => {
                    assert_eq!(player, r.state().active_player);
                    r.declare_attackers(&[]).unwrap();
                }
                ref other => panic!("unexpected prompt before next main: {other:?}"),
            }
        }
        assert_eq!(r.state().turn_number, turn + 1);
        assert_eq!(r.state().phase, Phase::PreCombatMain);
        assert_complete(r.state());
    }

    pub fn tap(r: &mut GameRunner, land: ObjectId) {
        let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
        let action = actions[&land]
            .iter()
            .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
            .unwrap()
            .clone();
        r.act(action).unwrap();
    }

    pub fn finish(r: &mut GameRunner) {
        r.advance_until_stack_empty();
        assert_complete(r.state());
    }

    pub fn marked(r: &GameRunner, id: ObjectId) -> u32 {
        r.state().objects[&id].damage_marked(Reader::Outside)
    }

    pub fn attack(r: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
        r.advance_to_combat();
        let attacks: Vec<_> = attackers
            .iter()
            .map(|&id| (id, AttackTarget::Player(defender)))
            .collect();
        r.declare_attackers(&attacks).unwrap();
        round(r);
        assert!(
            matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == defender),
            "{:?}",
            r.state().waiting_for
        );
    }

    pub fn end_combat(r: &mut GameRunner) {
        r.combat_damage();
        assert_complete(r.state());
        assert_eq!(r.state().phase, Phase::EndCombat);
    }

    pub fn count(r: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
        r.state().objects[&id]
            .counters(Reader::Outside)
            .get(&kind)
            .copied()
            .unwrap_or(0)
    }

    pub fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
        let o = &r.state().objects[&id];
        (
            o.power(Reader::Outside).unwrap(),
            o.toughness(Reader::Outside).unwrap(),
        )
    }

    pub fn hand(r: &GameRunner, seat: usize, expected: &[ObjectId]) {
        exact(
            &r.state().players[seat]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            expected,
        );
    }

    pub fn decide(r: &mut GameRunner, accept: bool) {
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
    }
}

pub fn assert_complete(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "unresolved stack: {:?}",
        state.stack
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        state.waiting_for
    );
}

/// Pass priority while the stack is non-empty and a priority window is open,
/// stopping at the first non-priority prompt (target choice, optional choice,
/// replacement choice) or once the stack is empty.
pub fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!(
        "priority passing did not reach a prompt: {:?}",
        runner.state().waiting_for
    );
}

/// The interaction view published to `actor`.
pub fn viewer_interaction(runner: &mut GameRunner, actor: PlayerId) -> ViewerInteraction {
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("counted-hand-reveal".into()),
    )
    .expect("the interaction authority binds");
    let filtered = filter_state_for_viewer(runner.state(), actor);
    derive_viewer_interaction(runner.state(), &filtered, actor)
}

/// The objects `choice` names.
pub fn choice_objects(choice: &InteractionChoice) -> Vec<ObjectId> {
    choice
        .surfaces
        .iter()
        .filter_map(|surface| match surface {
            InteractionPresentationSurface::Object { reference, .. } => {
                reference.parse().ok().map(ObjectId)
            }
            _ => None,
        })
        .collect()
}

/// `actor`'s one interaction must be a selection of `min..=max` cards over exactly
/// `offered`; submits `chosen` through it.
pub fn submit_cards(
    runner: &mut GameRunner,
    actor: PlayerId,
    (min, max): (u32, u32),
    offered: &[ObjectId],
    chosen: &[ObjectId],
) -> bool {
    submit_picks(
        runner,
        actor,
        offered,
        chosen,
        |spec| {
            matches!(spec, InteractionResponseSpec::Select { constraint, .. }
                if *constraint == SelectionConstraint::Count { min, max })
        },
        |choice_ids| InteractionResponse::Select { choice_ids },
    )
}

/// As [`submit_cards`], for a pick whose order matters: `chosen` is submitted in
/// order.
pub fn submit_ordered_cards(
    runner: &mut GameRunner,
    actor: PlayerId,
    (min, max): (u32, u32),
    offered: &[ObjectId],
    chosen: &[ObjectId],
) -> bool {
    submit_picks(
        runner,
        actor,
        offered,
        chosen,
        |spec| {
            matches!(spec, InteractionResponseSpec::Sequence { min: least, max: most, unique: true, .. }
                if (*least, *most) == (min, max))
        },
        |choice_ids| InteractionResponse::Sequence { choice_ids },
    )
}

/// Submits `chosen` through `actor`'s one interaction, which must offer exactly
/// `offered` under a spec that `expected` accepts.
fn submit_picks(
    runner: &mut GameRunner,
    actor: PlayerId,
    offered: &[ObjectId],
    chosen: &[ObjectId],
    expected: impl Fn(&InteractionResponseSpec) -> bool,
    response: impl Fn(Vec<InteractionChoiceId>) -> InteractionResponse,
) -> bool {
    let view = viewer_interaction(runner, actor);
    let [opportunity] = view.opportunities.as_slice() else {
        panic!("expected one interaction, got {:?}", view.opportunities);
    };
    let InteractionOpportunityResponse::Schema { spec, candidates } = &opportunity.response else {
        panic!("expected a card pick, got {:?}", opportunity.response);
    };
    assert!(expected(spec), "unexpected spec: {spec:?}");
    let objects: Vec<ObjectId> = candidates.iter().flat_map(choice_objects).collect();
    assert_eq!(objects, offered);
    let choice_ids = chosen
        .iter()
        .map(|card| {
            candidates
                .iter()
                .find(|choice| choice_objects(choice) == [*card])
                .expect("the card is offered")
                .id
                .clone()
        })
        .collect();
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: response(choice_ids),
    };
    submit_interaction(runner.state_mut(), actor, submission).is_ok()
}

/// The `ReplacementApplied` events `zabaz` emitted.
pub fn zabaz_applications(events: &[GameEvent], zabaz: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ReplacementApplied { source_id, .. } if *source_id == zabaz)
        })
        .count()
}

/// The game as the current writer saves it.
pub fn save(runner: &GameRunner) -> Value {
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the game serializes");
    assert!(
        save.get("state").is_some(),
        "reach: the save is the trusted envelope"
    );
    save
}

/// Load a saved game through the production restore authority, before any
/// card-data rehydration.
pub fn restore(json: &Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(json.clone())
        .expect("the saved game decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|_| Ok(()))
}

pub fn tender_mana(
    r: &mut GameRunner,
    tender: ObjectId,
    fuel: ObjectId,
    color: ManaType,
) -> Vec<GameEvent> {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "{}",
        r.waiting_for_kind()
    );
    let mut events = r
        .act(GameAction::ActivateAbility {
            source_id: tender,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .events;
    if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
        events.extend(
            r.act(GameAction::SelectCards { cards: vec![fuel] })
                .unwrap()
                .events,
        );
    }
    events.extend(
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .unwrap()
        .events,
    );
    assert_eq!(r.state().objects[&fuel].zone, Zone::Exile);
    events
}

/// CR 118.9d + CR 702.138a: escape retains the printed additional cost.
/// These three cards pay the separate exile after that cost.
pub fn add_breach(scenario: &mut GameScenario) -> [ObjectId; 3] {
    use engine::game::scenario_db::GameScenarioDbExt;
    let db = shared_card_db().unwrap();
    scenario.add_enchantment_from_oracle(P0, "Underworld Breach",
        "Each nonland card in your graveyard has escape. The escape cost is equal to the card's mana cost plus exile three other cards from your graveyard. (You may cast cards from your graveyard for their escape cost.)\nAt the beginning of the end step, sacrifice this enchantment.");
    ["Island", "Mountain", "Forest"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
}

/// CR 601.2h + CR 734.1: synthetic imposed costs leave an unfinished
/// payment after the printed cost, so cancellation can exercise its inverse.
/// Each exile is a separate choice. The source has no creature targets.
/// The nearest printed effects are Terror of the Peaks, which imposes a life
/// payment, and Underworld Breach, whose exile only applies to an escape cast
/// from the graveyard. The callers need a cast by another permission.
pub fn add_exile_tax(state: &mut GameState, legs: usize) -> Vec<ObjectId> {
    use engine::types::ability::{AbilityCost, StaticDefinition};
    use engine::types::statics::{AdditionalCostTaxAction, StaticMode};
    assert!((1..=2).contains(&legs));
    let mut create = |name: &str, owner, zone| {
        engine::game::zones::create_object(
            state,
            engine::types::identifiers::CardId(state.next_object_id),
            owner,
            name.into(),
            zone,
        )
    };
    let tax = create("Settlement tax", P1, Zone::Battlefield);
    let cards = (0..=legs)
        .map(|_| create("Exile payment", P0, Zone::Graveyard))
        .collect();
    let source = state.objects.get_mut(&tax).unwrap();
    for zone in [Zone::Graveyard, Zone::Battlefield].into_iter().take(legs) {
        let definition = StaticDefinition::new(StaticMode::ImposeAdditionalCost {
            cost: AbilityCost::Exile {
                count: 1,
                zone: Some(zone),
                filter: None,
            },
            spell_filter: None,
            action: AdditionalCostTaxAction::Cast,
        });
        source.static_definitions.push(definition.clone());
        Arc::make_mut(&mut source.base_static_definitions).push(definition);
    }
    state.layers_dirty.mark_full();
    engine::game::layers::flush_layers(state);
    cards
}

pub fn assert_exile_payment(state: &GameState) {
    use engine::types::game_state::{CostResume, PayCostKind};
    assert!(
        matches!(&state.waiting_for, WaitingFor::PayCost {
        kind: PayCostKind::ExileFromZone { .. } | PayCostKind::ExilePermanent { .. },
        resume: CostResume::SpellCost {spell, ..} | CostResume::Spell {spell}, ..
    } if spell.prepaid_actual_mana_spent.is_some()),
        "expected prepaid exile, got {:?}",
        state.waiting_for
    );
}

pub fn pick_drawer(seat: PlayerId) -> GameAction {
    GameAction::ChooseOption {
        choice: seat.0.to_string(),
    }
}

pub fn draw_order(r: &GameRunner, actor: PlayerId, seats: &[PlayerId]) {
    let expected: Vec<_> = seats.iter().map(|p| p.0.to_string()).collect();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::NamedChoice {
        player, options, purpose: Some(engine::types::game_state::NamedChoicePurpose::PerPlayerChoiceOrder), ..
    } if *player == actor && *options == expected),
        "{:?}",
        r.state().waiting_for
    );
}

pub fn draws(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|e| {
            if let GameEvent::CardDrawn { player_id, .. } = e {
                Some(*player_id)
            } else {
                None
            }
        })
        .collect()
}
