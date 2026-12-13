use std::collections::HashMap;

use engine::types::game_state::{PersistedGameState, PlayerDeckPool};
use engine::types::resolution::PersistedEntryOnsetRecord;
use phase_ai::config::AiDifficulty;
use serde::{Deserialize, Serialize};

use draft_core::types::{DraftConfig, DraftSession as DraftCoreSession, DraftSource, SetLayout};

use seat_reducer::types::DeckChoice;

use crate::lobby::RegisterGameRequest;
use crate::protocol::DraftLobbyMetadata;
use crate::session::AiDriverFault;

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
    pub fn decode_row(session_state_json: &str, deck_pools_json: &str) -> Result<Self, String> {
        let payload: serde_json::Value =
            serde_json::from_str(session_state_json).map_err(|error| error.to_string())?;
        let onset_record = payload
            .get("state")
            .ok_or_else(|| "persisted session has no state".to_string())
            .and_then(PersistedEntryOnsetRecord::of_persisted_state);
        let mut persisted: Self =
            serde_json::from_value(payload).map_err(|error| error.to_string())?;
        let pools: serde_json::Value =
            serde_json::from_str(deck_pools_json).map_err(|error| error.to_string())?;
        onset_record?.admit_detached_carrier(&pools)?;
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
/// - the schedule — process-local: a legacy pod re-arms its pick timer from `timer_remaining_ms`, and a FIFO session registers a new wake from its core deadlines
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedDraftSession {
    pub draft_code: String,
    pub session: DraftCoreSession,
    pub player_tokens: Vec<String>,
    pub display_names: Vec<String>,
    pub config: DraftConfig,
    pub active_matches: HashMap<String, String>,
    pub lobby_meta: Option<PersistedLobbyMeta>,
    pub timer_remaining_ms: Option<u32>,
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
}
