use std::collections::HashMap;

use engine::types::game_state::{PersistedGameState, PlayerDeckPool};
use engine::types::resolution::PersistedEntryOnsetRecord;
use phase_ai::config::AiDifficulty;
use serde::{Deserialize, Serialize};

use draft_core::types::{
    DraftAction, DraftConfig, DraftPromptId, DraftSession as DraftCoreSession, DraftSource,
    SetLayout,
};
use draft_core::view::DraftPlayerView;

use seat_reducer::types::DeckChoice;

use crate::draft_session::authorize_client_draft_action;
use crate::lobby::RegisterGameRequest;
use crate::protocol::{
    answered_draft_prompt, DraftCommandKey, DraftLobbyMetadata, DraftStreamGeneration,
    NativeDraftReadings,
};
use crate::session::{AiDriverFault, FullSessionKey};

/// Serializable snapshot of a game session for disk persistence.
///
/// Fields that can be reconstructed at restore time are excluded:
/// - `connected` — all players are disconnected on restore
/// - `ai_configs` — reconstructed from `ai_difficulties` + `player_count`
/// - `decks` — the resolved payloads are rebuilt from `deck_choices`, which
///   carries the same cards in the far smaller name-only form
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedSession {
    pub game_code: String,
    #[serde(default)]
    pub state_revision: u64,
    /// A persisted native-driver failure remains terminal across process
    /// restart; omitting it decodes historical snapshots as healthy.
    #[serde(default)]
    pub ai_driver_fault: Option<AiDriverFault>,
    #[serde(default = "default_next_ai_driver_fault_id")]
    pub next_ai_driver_fault_id: u64,
    pub state: PersistedGameState,
    pub player_tokens: Vec<String>,
    /// Each seat's unresolved deck form, re-resolved on restore. `#[serde(default)]`
    /// is the migration mechanism, as for `state_revision` and `ranked`: a
    /// pre-field snapshot restores with no seat decks and refuses to start.
    /// Empty for a started snapshot, which nothing re-resolves. On the wire
    /// that still differs from a pre-field snapshot — the key is written, not
    /// omitted — but the two are load-equivalent, both resizing to all-`None`.
    #[serde(default)]
    pub deck_choices: Vec<Option<DeckChoice>>,
    pub display_names: Vec<String>,
    pub timer_seconds: Option<u32>,
    pub player_count: u8,
    /// Seat indices occupied by AI (PlayerId is a u8 newtype).
    pub ai_seats: Vec<u8>,
    /// AI difficulty per seat, keyed by seat index.
    pub ai_difficulties: HashMap<u8, AiDifficulty>,
    /// Whether the game has been started (all seats filled, engine initialized).
    pub game_started: bool,
    /// Whether the started game's lobby required a password.
    #[serde(default)]
    pub password_protected: bool,
    /// Whether the room should auto-start when every configured seat is occupied.
    #[serde(default = "default_true")]
    pub start_when_full: bool,
    #[serde(default)]
    pub ranked: bool,
    /// Host-private native Cube source. Older persisted sessions restore as
    /// `None`; the list itself intentionally preserves order and duplicates.
    #[serde(default)]
    pub booster_pack_pool: Option<Vec<String>>,
    /// Lobby metadata for games still waiting for players.
    pub lobby_meta: Option<PersistedLobbyMeta>,
    /// The deck-pool half of a persisted session, lifted out of `state` so a
    /// mutation-time persist re-serializes only the dynamic remainder. Stored
    /// in its own `deck_pools_json` column, never in a payload column.
    ///
    /// `skip_serializing` keeps the field out of the dynamic payload, which is
    /// the point of the lift; `default` lets a payload decoded without it
    /// produce an empty list that the reader then fills from the column. There
    /// is exactly one restorable row shape, so no precedence rule lives here
    /// or anywhere else.
    #[serde(default, skip_serializing)]
    pub deck_pools: Vec<PlayerDeckPool>,
}

impl PersistedSession {
    /// Decodes one persisted Full session row: its payload and its detached
    /// `deck_pools_json` column. The single row-decode authority; the restore
    /// reader (`load_active_full_sessions`) and the tests that model it call
    /// this rather than pairing two `serde_json` decodes themselves.
    ///
    /// The pools are lifted out of `state` before the payload is written, so
    /// the payload's own decode never walks them. They pass the engine's onset
    /// admission here instead (CR 611.2e,
    /// `PersistedEntryOnsetRecord::admit_detached_carrier`), against the record
    /// read from the payload before its decode stamps an admitted unrecorded
    /// state `Recorded`. The payload decodes first, so its own refusals keep
    /// their message precedence, as they do inside the engine's admission.
    /// Then the pools use the same trigger limit restoration as the payload.
    pub fn decode_row(session_state_json: &str, deck_pools_json: &str) -> Result<Self, String> {
        let payload: serde_json::Value =
            serde_json::from_str(session_state_json).map_err(|error| error.to_string())?;
        let onset_record = payload
            .get("state")
            .ok_or_else(|| "persisted session has no state".to_string())
            .and_then(PersistedEntryOnsetRecord::of_persisted_state);
        let mut persisted: Self =
            serde_json::from_value(payload).map_err(|error| error.to_string())?;
        let mut pools: serde_json::Value =
            serde_json::from_str(deck_pools_json).map_err(|error| error.to_string())?;
        onset_record?.admit_detached_carrier(&pools)?;
        engine::types::game_state::restore_trigger_limits(&mut pools)?;
        persisted.deck_pools = serde_json::from_value(pools).map_err(|error| error.to_string())?;
        Ok(persisted)
    }
}

/// Lobby metadata persisted alongside a waiting game.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedLobbyMeta {
    pub host_name: String,
    pub public: bool,
    pub password: Option<String>,
    pub timer_seconds: Option<u32>,
    #[serde(default = "default_true")]
    pub start_when_full: bool,
    #[serde(default)]
    pub ranked: bool,
}

fn default_true() -> bool {
    true
}

fn default_next_ai_driver_fault_id() -> u64 {
    1
}

/// Serializable snapshot of a draft session for disk persistence.
///
/// Fields excluded (reconstructed at restore time):
/// - `connected` — all players are disconnected on restore
/// - the schedule — process-local: a legacy pod restored mid-draft arms a new pick timer for the full pick window, and the saved `timer_remaining_ms` is not read to set it; a FIFO session registers a new wake from its core deadlines
///
/// A key this struct does not name is ignored on read, so a row an earlier
/// build of this server saved with a pairing's lapse field reads without it,
/// and its next save omits it: a pairing settles only from the terminal its
/// match game committed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedDraftSession {
    pub draft_code: String,
    pub session: DraftCoreSession,
    pub player_tokens: Vec<String>,
    pub display_names: Vec<String>,
    pub config: DraftConfig,
    pub active_matches: HashMap<String, MatchBinding>,
    pub lobby_meta: Option<PersistedLobbyMeta>,
    pub timer_remaining_ms: Option<u32>,
    /// One command stream per seat, written by the same save as the core
    /// result it describes. Absent on a row an earlier build wrote, which
    /// restores with every seat ungranted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_streams: Option<Vec<SeatCommandStream>>,
}

/// A pairing's game binding: the Full lifetime it was made for, or, in a row
/// an earlier build wrote, only its game code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MatchBinding {
    Lifetime(FullSessionKey),
    GameCode(String),
}

impl MatchBinding {
    /// The bound game's code, on either provenance.
    pub fn game_code(&self) -> &str {
        match self {
            MatchBinding::Lifetime(key) => &key.game_code,
            MatchBinding::GameCode(code) => code,
        }
    }

    /// The bound lifetime, when the binding names one.
    pub fn lifetime(&self) -> Option<&FullSessionKey> {
        match self {
            MatchBinding::Lifetime(key) => Some(key),
            MatchBinding::GameCode(_) => None,
        }
    }

    /// Whether this binding is for `key`'s lifetime: exactly that key, or,
    /// for a binding that names only a game code, that key's game code.
    pub fn names(&self, key: &FullSessionKey) -> bool {
        match self {
            MatchBinding::Lifetime(bound) => bound == key,
            MatchBinding::GameCode(code) => *code == key.game_code,
        }
    }
}

/// How many committed commands' results each seat keeps. A correct client
/// only ever asks about its seat's latest command.
pub const SEAT_RECEIPT_WINDOW: usize = 1;

/// A command stream keeps more receipts than its window.
pub const STREAM_OVER_WINDOW: &str = "a command stream keeps more receipts than its window";
/// A command stream's receipts are not in strictly increasing key order.
pub const STREAM_RECEIPTS_OUT_OF_ORDER: &str = "a command stream's receipts are out of key order";
/// A command stream with a receipt or a fence was never granted.
pub const STREAM_WITHOUT_GENERATION: &str =
    "a command stream with receipts or a fence names no generation";
/// A receipt or the fence names a generation the stream was never granted.
pub const STREAM_ABOVE_GENERATION: &str =
    "a command stream's receipt or fence is above its generation";
/// A receipt is at or below its stream's fence.
pub const RECEIPT_NOT_ABOVE_FENCE: &str = "a command receipt is not above its stream's fence";
/// A receipt's action is not one its seat's client could have sent.
pub const RECEIPT_ACTION_NOT_SEAT_BOUND: &str =
    "a command receipt's action is not bound to its seat";
/// A receipt's prompt is not the one its action answers.
pub const RECEIPT_PROMPT_MISMATCH: &str = "a command receipt's prompt does not match its action";

/// One committed seat command and the exact result its actor was, or will be,
/// answered with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandReceipt {
    pub key: DraftCommandKey,
    /// The authorized, seat-bound action core received.
    pub action: DraftAction,
    pub prompt_id: Option<DraftPromptId>,
    pub view: DraftPlayerView,
    /// The readings read with `view`, saved by the save that commits it;
    /// absent on a receipt an earlier build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readings: Option<NativeDraftReadings>,
}

/// A key's status in one seat's committed stream.
#[derive(Debug)]
pub enum SeatCommandStatus<'a> {
    /// The key has a receipt: its original result.
    Committed(&'a CommandReceipt),
    /// The key is at or below the fence: its outcome is no longer kept.
    ReceiptExpired,
    /// The key names a closed or never-granted generation and has no receipt.
    NotCommitted,
    /// The key is on the open generation and not above its newest receipt.
    Stale,
    /// The key may be staged.
    New,
}

/// One seat's command stream: the generation its current attachment holds,
/// the receipts of its newest committed commands, and the fence, the highest
/// key ever evicted from the window. Saved with the session it describes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatCommandStream {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<DraftStreamGeneration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    receipts: Vec<CommandReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fence: Option<DraftCommandKey>,
}

impl SeatCommandStream {
    /// The generation the seat's current attachment holds, if it was ever
    /// granted one.
    pub fn generation(&self) -> Option<DraftStreamGeneration> {
        self.generation
    }

    /// The kept receipts, oldest first.
    pub fn receipts(&self) -> &[CommandReceipt] {
        &self.receipts
    }

    /// The highest key ever evicted from the window.
    pub fn fence(&self) -> Option<DraftCommandKey> {
        self.fence
    }

    /// Opens the seat's next generation, which closes every earlier one.
    pub fn open_next(&mut self) -> Result<DraftStreamGeneration, String> {
        let next = match self.generation {
            None => DraftStreamGeneration::FIRST,
            Some(generation) => generation.checked_next()?,
        };
        self.generation = Some(next);
        Ok(next)
    }

    /// The one authority for a key's status. A receipt with exactly this key
    /// answers first, whatever generation is current; then a key at or below
    /// the fence; then a key of any generation but the current one; then a
    /// key not above the newest receipt.
    pub fn status(&self, key: DraftCommandKey) -> SeatCommandStatus<'_> {
        if let Some(receipt) = self.receipts.iter().find(|receipt| receipt.key == key) {
            return SeatCommandStatus::Committed(receipt);
        }
        if self.fence.is_some_and(|fence| key <= fence) {
            return SeatCommandStatus::ReceiptExpired;
        }
        if self.generation != Some(key.stream_generation) {
            return SeatCommandStatus::NotCommitted;
        }
        if self.receipts.last().is_some_and(|newest| key <= newest.key) {
            return SeatCommandStatus::Stale;
        }
        SeatCommandStatus::New
    }

    /// Records a committed command's receipt, evicting the oldest receipts
    /// beyond the window into the fence.
    pub fn record(&mut self, receipt: CommandReceipt) {
        self.receipts.push(receipt);
        while self.receipts.len() > SEAT_RECEIPT_WINDOW {
            let evicted = self.receipts.remove(0).key;
            self.fence = Some(self.fence.map_or(evicted, |fence| fence.max(evicted)));
        }
    }

    /// Checks a saved stream of `seat`, each check refusing with its own text,
    /// in a fixed order.
    pub fn validate(&self, seat: usize) -> Result<(), String> {
        if self.receipts.len() > SEAT_RECEIPT_WINDOW {
            return Err(STREAM_OVER_WINDOW.to_string());
        }
        check_receipt_order(&self.receipts)?;
        if self.generation.is_none() && (!self.receipts.is_empty() || self.fence.is_some()) {
            return Err(STREAM_WITHOUT_GENERATION.to_string());
        }
        if let Some(generation) = self.generation {
            let above = self
                .receipts
                .iter()
                .map(|receipt| receipt.key)
                .chain(self.fence)
                .any(|key| key.stream_generation > generation);
            if above {
                return Err(STREAM_ABOVE_GENERATION.to_string());
            }
        }
        if let Some(fence) = self.fence {
            if self.receipts.iter().any(|receipt| receipt.key <= fence) {
                return Err(RECEIPT_NOT_ABOVE_FENCE.to_string());
            }
        }
        for receipt in &self.receipts {
            if authorize_client_draft_action(seat, receipt.action.clone()).as_ref()
                != Ok(&receipt.action)
            {
                return Err(RECEIPT_ACTION_NOT_SEAT_BOUND.to_string());
            }
            if receipt.prompt_id != answered_draft_prompt(&receipt.action) {
                return Err(RECEIPT_PROMPT_MISMATCH.to_string());
            }
        }
        Ok(())
    }
}

/// `status` reads the newest receipt as the last one, which only a strictly
/// increasing list makes true.
fn check_receipt_order(receipts: &[CommandReceipt]) -> Result<(), String> {
    if receipts.windows(2).all(|pair| pair[0].key < pair[1].key) {
        Ok(())
    } else {
        Err(STREAM_RECEIPTS_OUT_OF_ORDER.to_string())
    }
}

impl PersistedDraftSession {
    /// Lobby registration is only valid while the draft is still in the pre-start lobby.
    pub fn should_register_in_lobby(&self) -> bool {
        self.lobby_meta.is_some() && self.session.status == draft_core::types::DraftStatus::Lobby
    }
}

/// Display-safe source label for draft lobby rows.
///
/// A persisted Chaos source retains its private assignment matrix for exact
/// restart behavior. Lobby discovery advertises candidate intent instead, so
/// `DraftSource::set_code()` cannot disclose the actual assignment union
/// before a player opens their booster.
pub fn draft_lobby_source_label(source: &DraftSource) -> String {
    match source {
        DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes, ..
            },
        } => format!("Chaos:{}", candidate_codes.join("+")),
        DraftSource::Set {
            layout: SetLayout::UniformByRound { .. },
        }
        | DraftSource::Cube { .. } => source.set_code(),
    }
}

/// Build the lobby-broker registration payload for a restored draft, if and
/// only if the persisted snapshot is still joinable. This is the single
/// production seam used by startup restore in `phase-server` — callers must
/// not re-implement the status/meta gate inline.
pub fn restored_draft_lobby_register_request(
    ps: &PersistedDraftSession,
) -> Option<RegisterGameRequest> {
    if !ps.should_register_in_lobby() {
        return None;
    }
    let meta = ps.lobby_meta.as_ref()?;
    let filled = ps.player_tokens.iter().filter(|t| !t.is_empty()).count();
    Some(RegisterGameRequest {
        host_name: meta.host_name.clone(),
        public: meta.public,
        password: meta.password.clone(),
        timer_seconds: meta.timer_seconds,
        current_players: filled as u32,
        max_players: ps.config.pod_size as u32,
        draft_metadata: Some(DraftLobbyMetadata {
            set_code: draft_lobby_source_label(&ps.config.source),
            draft_kind: format!("{:?}", ps.config.kind),
            cube_name: None,
        }),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::{draft_lobby_source_label, PersistedSession};
    use draft_core::types::{DraftSource, SetLayout};

    #[test]
    fn legacy_counter_removal_prompt_loads_as_one_object_budget() {
        use engine::types::{
            ability::{
                CounterRemovalScope, Effect, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
            },
            counter::CounterType,
            format::FormatConfig,
            game_state::GameState,
            identifiers::ObjectId,
            player::PlayerId,
        };
        use serde_json::json;

        let state = GameState::new(FormatConfig::freeform(), 2, 42);
        let player = PlayerId(0);
        let source_id = ObjectId(7);
        let pending_effect = ResolvedAbility::new(
            Effect::RemoveCounter {
                counter_type: None,
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: -1 }),
                target: TargetFilter::SelfRef,
                scope: CounterRemovalScope::Single,
            },
            vec![TargetRef::Object(source_id)],
            source_id,
            player,
        );
        let counters = [
            (CounterType::Plus1Plus1, 2),
            (CounterType::Generic("charge".into()), 1),
        ];
        let legacy = json!({
            "type": "RemoveCountersChoice", "data": {
                "player": player, "source_id": source_id,
                "available": counters, "max_total": 2,
                "pending_effect": pending_effect,
            },
        });
        let current = json!([{"object_id": source_id, "counters": counters}]);

        for (mut wire, path) in [
            (serde_json::to_value(&state).unwrap(), "/waiting_for"),
            (
                serde_json::to_value(engine::types::game_state::PersistedGameState::capture(
                    state,
                ))
                .unwrap(),
                "/state/waiting_for",
            ),
        ] {
            for available in [None, Some(&current)] {
                let mut prompt = legacy.clone();
                if let Some(available) = available {
                    prompt["data"]["available"] = available.clone();
                    prompt["data"].as_object_mut().unwrap().remove("source_id");
                }
                *wire.pointer_mut(path).unwrap() = prompt;
                let payload = json!({
                    "game_code":"LEGACY", "state": wire,
                    "player_tokens":["seat-zero","seat-one"],
                    "display_names":["Seat zero","Seat one"],
                    "player_count":2,"ai_seats":[],"ai_difficulties":{},"game_started":true,
                });
                let snapshot = PersistedSession::decode_row(&payload.to_string(), "[]").unwrap();
                let restored = serde_json::to_value(snapshot.state).unwrap();
                let data = &restored.pointer(path).unwrap()["data"];
                assert_eq!(data["available"], current);
                assert_eq!(data["max_total"], 2);
                assert_eq!(data["optionality"], "Mandatory");
                assert_eq!(data["pending_effect"], legacy["data"]["pending_effect"]);
            }
        }
    }

    #[test]
    fn persisted_pregame_and_detached_pool_printing_finishes_are_lossless() {
        use engine::types::{format::FormatConfig, game_state::GameState};
        use serde_json::json;

        let printings = [
            None,
            Some(json!(null)),
            Some(json!({"foil":"future-treatment"})),
            Some(json!({"foil":7})),
            Some(json!("etched")),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, finish)| {
            let mut row = json!({
                "section":"main_deck","name":"Eternal Witness","count":index + 1,
                "printing":{"set_code":"cmm","collector_number":"286"},
            });
            if let Some(finish) = finish {
                row["printing"]["finish"] = finish;
            }
            row
        })
        .collect::<Vec<_>>();
        let payload = json!({
            "game_code":"FNISH1",
            "state": GameState::new(FormatConfig::freeform(), 2, 42),
            "player_tokens": ["seat-zero","seat-one"],
            "display_names":["Seat zero","Seat one"],
            "player_count":2,"ai_seats":[],"ai_difficulties":{},"game_started":false,
            "deck_choices":[{"type":"DeckList","data":{
                "main_deck":vec!["Eternal Witness"; 15],"printings":printings,
            }}, null],
        });
        let detached = json!([{
            "player":0,
            "registered_main":[],"registered_sideboard":[],"current_main":[],"current_sideboard":[],
            "printings":{"rows":printings,"lookup_names":[]},
        }]);
        let snapshot =
            PersistedSession::decode_row(&payload.to_string(), &detached.to_string()).unwrap();
        assert_eq!(
            serde_json::to_value(snapshot.deck_choices).unwrap()[0]["data"]["printings"],
            json!(printings),
        );
        assert_eq!(
            serde_json::to_value(snapshot.deck_pools).unwrap()[0]["printings"]["rows"],
            json!(printings),
        );
    }

    #[test]
    fn chaos_lobby_label_exposes_candidates_not_resolved_assignments() {
        let source = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["AAA".to_string(), "BBB".to_string()],
                // The actual union is intentionally only BBB. A lobby label
                // based on DraftSource::set_code would leak that draw.
                assignments: vec![vec!["BBB".to_string()]],
            },
        };

        assert_eq!(draft_lobby_source_label(&source), "Chaos:AAA+BBB");
    }

    mod command_streams {
        use super::super::*;
        use crate::draft_session::DraftSessionManager;
        use crate::protocol::{DraftCommandKey, DraftRequestId, DraftStreamGeneration};
        use draft_core::types::{
            DeckAddableCards, DraftClockPolicy, DraftFlow, DraftKind, DraftPromptId,
            DraftSessionId, PickClockPolicy, PodPolicy, SpectatorVisibility, TournamentFormat,
        };

        fn generation(value: u64) -> DraftStreamGeneration {
            DraftStreamGeneration::try_from(value).unwrap()
        }

        fn key(stream_generation: u64, request_id: u64) -> DraftCommandKey {
            DraftCommandKey {
                stream_generation: generation(stream_generation),
                request_id: DraftRequestId::try_from(request_id).unwrap(),
            }
        }

        fn legacy_config() -> DraftConfig {
            DraftConfig {
                flow: DraftFlow::LegacyBarrier,
                selection_policy: draft_core::types::DraftSelectionPolicy::default(),
                clock_policy: DraftClockPolicy::default(),
                source: DraftSource::single_set("TST".to_string()),
                set_code: "TST".to_string(),
                kind: DraftKind::Premier,
                pod_size: 8,
                cards_per_pack: 14,
                pack_count: 3,
                min_deck_size: 40,
                addable_cards: DeckAddableCards::standard_basics(),
                rng_seed: 42,
                tournament_format: TournamentFormat::Swiss,
                pod_policy: PodPolicy::Competitive,
                spectator_visibility: SpectatorVisibility::default(),
            }
        }

        fn fifo_config() -> DraftConfig {
            DraftConfig {
                flow: DraftFlow::FifoAsync,
                cards_per_pack: 2,
                clock_policy: DraftClockPolicy {
                    pick: PickClockPolicy::Fixed { duration_ms: 1000 },
                    review_duration_ms: 1000,
                },
                ..legacy_config()
            }
        }

        fn view() -> DraftPlayerView {
            let mut manager = DraftSessionManager::new();
            let (code, _, _) = manager.create_draft(legacy_config(), "Host".to_string());
            manager.sessions[&code].view_for_seat(0)
        }

        /// A selection of `seat` answering prompt generation `prompt`.
        fn select(seat: u8, prompt: u64) -> DraftAction {
            DraftAction::Select {
                seat,
                prompt_id: DraftPromptId {
                    session_id: DraftSessionId("session".to_string()),
                    seat,
                    generation: prompt,
                },
                picked_card_instance_ids: vec!["card".to_string()],
                burned_card_instance_ids: Vec::new(),
                effect_card_instance_ids: Vec::new(),
            }
        }

        fn receipt(seat: u8, stream_generation: u64, request_id: u64) -> CommandReceipt {
            let action = select(seat, request_id);
            CommandReceipt {
                key: key(stream_generation, request_id),
                prompt_id: answered_draft_prompt(&action),
                action,
                view: view(),
                readings: None,
            }
        }

        fn granted(value: u64) -> SeatCommandStream {
            SeatCommandStream {
                generation: Some(generation(value)),
                ..SeatCommandStream::default()
            }
        }

        fn status_name(stream: &SeatCommandStream, key: DraftCommandKey) -> String {
            match stream.status(key) {
                SeatCommandStatus::Committed(receipt) => {
                    format!("Committed({})", u64::from(receipt.key.request_id))
                }
                SeatCommandStatus::ReceiptExpired => "ReceiptExpired".to_string(),
                SeatCommandStatus::NotCommitted => "NotCommitted".to_string(),
                SeatCommandStatus::Stale => "Stale".to_string(),
                SeatCommandStatus::New => "New".to_string(),
            }
        }

        #[test]
        fn open_next_grants_increasing_generations() {
            let mut stream = SeatCommandStream::default();
            assert_eq!(stream.generation(), None);
            assert_eq!(stream.open_next(), Ok(generation(1)));
            assert_eq!(stream.open_next(), Ok(generation(2)));
            assert_eq!(stream.generation(), Some(generation(2)));
            let mut last = granted(draft_core::types::MAX_DRAFT_JSON_INTEGER);
            assert!(last.open_next().is_err());
            assert_eq!(
                last.generation(),
                Some(generation(draft_core::types::MAX_DRAFT_JSON_INTEGER))
            );
        }

        #[test]
        fn status_answers_each_arm_in_order() {
            // Never granted: every key names a generation the seat never held.
            assert_eq!(
                status_name(&SeatCommandStream::default(), key(1, 1)),
                "NotCommitted"
            );
            let mut stream = granted(1);
            assert_eq!(status_name(&stream, key(1, 1)), "New");
            stream.record(receipt(3, 1, 7));
            assert_eq!(status_name(&stream, key(1, 7)), "Committed(7)");
            assert_eq!(status_name(&stream, key(1, 5)), "Stale");
            assert_eq!(status_name(&stream, key(1, 8)), "New");
            assert_eq!(status_name(&stream, key(2, 8)), "NotCommitted");
            stream.record(receipt(3, 1, 9));
            assert_eq!(stream.fence(), Some(key(1, 7)));
            assert_eq!(status_name(&stream, key(1, 7)), "ReceiptExpired");
            assert_eq!(status_name(&stream, key(1, 6)), "ReceiptExpired");
            assert_eq!(status_name(&stream, key(1, 8)), "Stale");
            assert_eq!(status_name(&stream, key(1, 9)), "Committed(9)");
            // A grant closes generation 1: its receipt still answers, its
            // other keys are not committed, and generation 2 opens.
            assert_eq!(stream.open_next(), Ok(generation(2)));
            assert_eq!(status_name(&stream, key(1, 9)), "Committed(9)");
            assert_eq!(status_name(&stream, key(1, 10)), "NotCommitted");
            assert_eq!(status_name(&stream, key(1, 8)), "NotCommitted");
            assert_eq!(status_name(&stream, key(2, 1)), "New");
        }

        #[test]
        fn status_tells_two_generations_sharing_an_id_apart() {
            let mut stream = granted(1);
            stream.record(receipt(3, 1, 2));
            stream.open_next().unwrap();
            assert_eq!(status_name(&stream, key(1, 2)), "Committed(2)");
            assert_eq!(status_name(&stream, key(2, 2)), "New");
            stream.record(receipt(3, 2, 2));
            assert_eq!(status_name(&stream, key(2, 2)), "Committed(2)");
            assert_eq!(stream.receipts()[0].key, key(2, 2));
            assert_eq!(status_name(&stream, key(1, 2)), "ReceiptExpired");
        }

        #[test]
        fn record_keeps_the_window_and_raises_the_fence() {
            let mut stream = granted(1);
            for id in 1..=(SEAT_RECEIPT_WINDOW as u64 + 1) {
                stream.record(receipt(3, 1, id));
            }
            assert_eq!(stream.receipts().len(), SEAT_RECEIPT_WINDOW);
            assert_eq!(stream.fence(), Some(key(1, 1)));
            assert_eq!(
                stream.receipts().last().unwrap().key,
                key(1, SEAT_RECEIPT_WINDOW as u64 + 1)
            );
            stream.validate(3).unwrap();
        }

        #[test]
        fn validate_refuses_each_check_with_its_own_text() {
            let mut valid = granted(1);
            valid.fence = Some(key(1, 5));
            valid.receipts = vec![receipt(3, 1, 7)];
            assert_eq!(valid.validate(3), Ok(()));
            assert_eq!(SeatCommandStream::default().validate(3), Ok(()));

            let over_window = SeatCommandStream {
                receipts: (1..=(SEAT_RECEIPT_WINDOW as u64 + 1))
                    .map(|id| receipt(3, 1, id))
                    .collect(),
                ..granted(1)
            };
            let mut receipts_without_generation = valid.clone();
            receipts_without_generation.generation = None;
            receipts_without_generation.fence = None;
            let fence_without_generation = SeatCommandStream {
                fence: Some(key(1, 5)),
                ..SeatCommandStream::default()
            };
            let mut receipt_above_generation = valid.clone();
            receipt_above_generation.receipts = vec![receipt(3, 2, 7)];
            let fence_above_generation = SeatCommandStream {
                fence: Some(key(2, 1)),
                ..granted(1)
            };
            let mut receipt_at_fence = valid.clone();
            receipt_at_fence.fence = Some(key(1, 7));
            let mut other_seat = valid.clone();
            other_seat.receipts = vec![receipt(4, 1, 7)];
            let mut host_action = valid.clone();
            host_action.receipts[0].action = DraftAction::StartDraft;
            host_action.receipts[0].prompt_id = None;
            let mut prompt_mismatch = valid.clone();
            prompt_mismatch.receipts[0].prompt_id = None;

            for (stream, expected) in [
                (over_window, STREAM_OVER_WINDOW),
                (receipts_without_generation, STREAM_WITHOUT_GENERATION),
                (fence_without_generation, STREAM_WITHOUT_GENERATION),
                (receipt_above_generation, STREAM_ABOVE_GENERATION),
                (fence_above_generation, STREAM_ABOVE_GENERATION),
                (receipt_at_fence, RECEIPT_NOT_ABOVE_FENCE),
                (other_seat, RECEIPT_ACTION_NOT_SEAT_BOUND),
                (host_action.clone(), RECEIPT_ACTION_NOT_SEAT_BOUND),
                (prompt_mismatch, RECEIPT_PROMPT_MISMATCH),
            ] {
                assert_eq!(stream.validate(3), Err(expected.to_string()));
            }
            // A host-only action is bound to the host's seat.
            assert_eq!(host_action.validate(0), Ok(()));
        }

        #[test]
        fn check_receipt_order_admits_only_increasing_keys() {
            let descending = [receipt(3, 1, 9), receipt(3, 1, 7)];
            let equal = [receipt(3, 1, 7), receipt(3, 1, 7)];
            let ascending = [receipt(3, 1, 7), receipt(3, 1, 9)];
            assert_eq!(
                check_receipt_order(&descending),
                Err(STREAM_RECEIPTS_OUT_OF_ORDER.to_string())
            );
            assert_eq!(
                check_receipt_order(&equal),
                Err(STREAM_RECEIPTS_OUT_OF_ORDER.to_string())
            );
            assert_eq!(check_receipt_order(&ascending), Ok(()));
        }

        #[test]
        fn every_row_carries_one_command_stream_per_seat() {
            let mut manager = DraftSessionManager::new();
            let (code, _, _) = manager.create_draft(legacy_config(), "Host".to_string());
            let row = serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap();
            assert!(row.as_object().unwrap().contains_key("draft_code"));
            assert_eq!(row["command_streams"].as_array().map(Vec::len), Some(8));

            // A row an earlier build wrote, without the key, decodes `None`.
            let mut earlier = row.clone();
            earlier.as_object_mut().unwrap().remove("command_streams");
            let decoded: PersistedDraftSession = serde_json::from_value(earlier).unwrap();
            assert!(decoded.command_streams.is_none());

            // A FIFO row writes one stream per seat.
            let staged = manager
                .stage_private_fifo(
                    fifo_config(),
                    (0..8).map(|seat| format!("P{seat}")).collect(),
                )
                .unwrap();
            let fifo: serde_json::Value = serde_json::from_str(staged.row()).unwrap();
            assert_eq!(fifo["command_streams"].as_array().map(Vec::len), Some(8));
        }
    }
}
