use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine::ai_support::{auto_pass_recommended, legal_actions_full as engine_legal_actions_full};
use engine::database::legality::{validate_cedh_bracket, CedhBracketError};
use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_loading::{DeckPayload, PlayerDeckPayload};
use engine::game::deck_validation::{
    supplementary_deck_violations, validate_supplied_horde_seat_supplementary_decks,
};
use engine::game::engine::{
    apply_with_rejection,
    resume_restored_stack_automation as resume_engine_restored_stack_automation, start_game,
    EngineError, RestoredStackAutomationOutcome, RestoredStackAutomationPresentation,
};
use engine::game::interaction::{bind_interaction_authority, submit_interaction_with_rejection};
use engine::game::match_flow::{apply_trusted_match_forfeit, apply_trusted_match_settlement};
use engine::game::public_state::{
    bump_state_revision, finalize_public_state, mark_public_state_all_dirty,
};
use engine::game::{
    create_debug_cards_with_rejection, debug_card_entry_source, load_and_hydrate_decks,
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    DebugCardCreateRequest,
};
use engine::types::action_rejection::ActionRejection;
use engine::types::actions::{DebugAction, GameAction};
use engine::types::events::GameEvent;
use engine::types::format::{validate_starting_life_bounds, FormatConfig, GameFormat};
use engine::types::game_state::{
    GameState, LoopRecordingKey, PersistedGameState, PlayerDeckPool, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionPreview, InteractionPreviewRequest, InteractionSessionId, InteractionSubmission,
};
use engine::types::log::GameLogEntry;
use engine::types::mana::ManaCost;
use engine::types::match_config::MatchConfig;
use engine::types::match_config::MatchForfeitCause;
use engine::types::match_config::MatchPhase;
use engine::types::player::PlayerId;
use lobby_broker::protocol::code_in_use_message;
use phase_ai::config::{AiConfig, AiDifficulty, Platform};
use phase_ai::session::AiSession;
use rand::Rng;
use seat_reducer::types::{seat_team_info, DeckChoice, SeatDelta, SeatKind, SeatState};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, MutexGuard};
use tracing::{info, warn};

use crate::filter::filter_state_for_player;
use crate::game_log::GameFileCache;
use crate::persist::{PersistedLobbyMeta, PersistedSession};
use crate::protocol::{AwaitedSeat, PlayerSlotInfo, ServerErrorCode, ServerMessage};
use crate::reconnect::{grace_seconds_left, ReconnectManager};
use crate::takeback::{takeback_ledger_for, TakebackLedger, TakebackResolution};

mod ai_run;
pub use ai_run::AiRunCursor;

const TAKEBACK_INTERACTION_SESSION_PREFIX: &str = "rewind-";

/// Bind the engine's interaction authority to a freshly created or restored state.
///
/// Every server-side `GameState` must pass through here. `GameState::new` leaves
/// `interaction_session_id` as `None`, and while it is unset
/// `derive_viewer_interaction` short-circuits to `AuthorityUnbound` with zero
/// opportunities — so every interaction-driven client surface silently goes dark.
/// `ensure_interaction_authority` cannot repair this: it only *maintains* slots for
/// an already-bound session, and clears them when the session is absent.
///
/// The game code is a sound session id: non-empty and far under the 128-byte limit.
/// Uniqueness only has to hold *within* a state — the id namespaces that state's
/// interaction ids and detects stale ones. The session registry separately rejects
/// reuse of a live game code before inserting a new game. Nor is guessability a
/// concern here: `slot_for_submission` authorizes against the authenticated actor,
/// never this id.
///
/// Always re-bind on restore rather than trusting an id carried in a persisted blob,
/// matching how this module re-stamps `hosting` and revokes unentitled debug capability.
fn bind_interaction_session(state: &mut GameState, game_code: &str) {
    bind_interaction_session_id(
        state,
        InteractionSessionId(game_code.to_string()),
        game_code,
    );
}

/// Rotate the interaction namespace after an approved takeback. The target
/// snapshot belongs to the abandoned timeline and may carry a rewound serial;
/// preserving its session id could therefore reissue a capability previously
/// handed to a client on that discarded branch.
pub(crate) fn bind_fresh_interaction_session(state: &mut GameState, game_code: &str) {
    let session = InteractionSessionId(format!(
        "{TAKEBACK_INTERACTION_SESSION_PREFIX}{:016x}",
        rand::rng().random::<u64>()
    ));
    bind_interaction_session_id(state, session, game_code);
}

fn is_takeback_interaction_session(session: &InteractionSessionId) -> bool {
    session.0.starts_with(TAKEBACK_INTERACTION_SESSION_PREFIX)
}

fn bind_interaction_session_id(
    state: &mut GameState,
    session: InteractionSessionId,
    game_code: &str,
) {
    if let Err(error) = bind_interaction_authority(state, session) {
        // Reachable only on decimal-serial exhaustion, so failing the game would be
        // disproportionate — but degrading silently is the very defect this fixes.
        warn!(
            game = %game_code,
            code = ?error.code,
            "failed to bind interaction authority; interaction surfaces unavailable for this session"
        );
    }
}

/// Result of handling a game action: raw state snapshot, events, legal actions, log entries,
/// auto-pass flag, spell costs, and per-object action grouping.
/// The caller is responsible for filtering the state per-player before sending.
pub type ActionResult = (
    GameState,
    Vec<GameEvent>,
    Vec<GameAction>,
    Vec<GameLogEntry>,
    bool, // auto_pass_recommended
    HashMap<ObjectId, ManaCost>,
    // Per-object grouping of legal actions, keyed by `GameAction::source_object()`.
    // Required by the frontend's `collectObjectActions(...)` lookup for card clicks;
    // dropping this field leaves guests unable to play lands or cast spells.
    HashMap<ObjectId, Vec<GameAction>>,
);

/// One completed authoritative transition paired with the server revision
/// allocated while the session lock was held. The transport must keep this
/// pairing intact when it fans a snapshot out to multiple viewers.
pub type RevisionedActionResult = (u64, ActionResult);

/// One applied human action, and how it ended an open takeback vote if it did.
#[derive(Debug)]
pub struct HandledAction {
    pub result: ActionResult,
    pub takeback: Option<TakebackResolution>,
    pub action: GameAction,
}

/// The atomic decision fields derived from one authoritative state.
#[derive(Debug, Clone)]
pub struct DecisionSnapshot {
    pub legal_actions: Vec<GameAction>,
    pub auto_pass_recommended: bool,
    pub spell_costs: HashMap<ObjectId, ManaCost>,
    pub legal_actions_by_object: HashMap<ObjectId, Vec<GameAction>>,
}

impl DecisionSnapshot {
    pub fn from_state(state: &GameState) -> Self {
        let (legal_actions, spell_costs, legal_actions_by_object) =
            engine_legal_actions_full(state);
        let auto_pass_recommended = auto_pass_recommended(state, &legal_actions);
        Self {
            legal_actions,
            auto_pass_recommended,
            spell_costs,
            legal_actions_by_object,
        }
    }
}

/// An AI transition retains presentation and rewind history even when no
/// decision is offered. Only the final transition in a batch has a decision.
#[derive(Debug, Clone)]
pub struct AiTransition {
    pub state_revision: u64,
    pub state: GameState,
    pub events: Vec<GameEvent>,
    pub log_entries: Vec<GameLogEntry>,
    pub decision: Option<DecisionSnapshot>,
}

impl AiTransition {
    /// A transition carrying one handled result, with its decision, for a
    /// publisher of transitions.
    pub fn from_action_result(state_revision: u64, result: ActionResult) -> Self {
        let (
            state,
            events,
            legal_actions,
            log_entries,
            auto_pass_recommended,
            spell_costs,
            by_object,
        ) = result;
        Self {
            state_revision,
            state,
            events,
            log_entries,
            decision: Some(DecisionSnapshot {
                legal_actions,
                auto_pass_recommended,
                spell_costs,
                legal_actions_by_object: by_object,
            }),
        }
    }

    /// Extract a decision-bearing transition for a single-snapshot recipient.
    pub fn into_action_result(self) -> Option<RevisionedActionResult> {
        let decision = self.decision?;
        Some((
            self.state_revision,
            (
                self.state,
                self.events,
                decision.legal_actions,
                self.log_entries,
                decision.auto_pass_recommended,
                decision.spell_costs,
                decision.legal_actions_by_object,
            ),
        ))
    }
}

/// Distinguishes an engine-owned, viewer-safe action refusal from an
/// operational session failure. Only the former is eligible for a structured
/// `ActionRejected` frame at the WebSocket boundary.
#[derive(Debug)]
pub enum SessionActionError {
    Operational(String),
    /// A request-only lifecycle operation cannot proceed. Game-action-shaped
    /// attempts use [`Self::Rejected`] so their pending client promises settle
    /// on correlated action-response frames.
    RequestRejected(String),
    Rejected(ActionRejection),
}

impl From<String> for SessionActionError {
    fn from(value: String) -> Self {
        Self::Operational(value)
    }
}

impl SessionActionError {
    fn into_legacy_reason(self) -> String {
        match self {
            Self::Operational(reason) | Self::RequestRejected(reason) => reason,
            Self::Rejected(rejection) => rejection.message,
        }
    }
}

/// The refusals a read-only preview can produce.
///
/// Deliberately narrower than [`SessionActionError`]: a preview is answered on
/// its own request-correlated channel, and every refusal here carries a message
/// the transport attaches to that request. There is no request-level variant, so
/// the uncorrelated `RequestRejected` answer — which settles no pending preview
/// promise — cannot be written at a preview transport arm.
#[derive(Debug)]
pub enum PreviewRefusal {
    Operational(String),
    Rejected(ActionRejection),
}

impl From<String> for PreviewRefusal {
    fn from(value: String) -> Self {
        Self::Operational(value)
    }
}

impl PreviewRefusal {
    fn into_legacy_reason(self) -> String {
        match self {
            Self::Operational(reason) => reason,
            Self::Rejected(rejection) => rejection.message,
        }
    }
}

/// The server-visible result of driving the native AI after an authoritative
/// transition. A non-empty `failure` is terminal for the AI driver, but does
/// not discard transitions that were already committed before that failure.
#[derive(Debug)]
pub struct AiRunOutcome {
    pub transitions: Vec<AiTransition>,
    pub failure: Option<AiDriverFailure>,
    /// The durable terminal record, when this invocation observed or created
    /// an AI driver failure. Transports must send the final state frames before
    /// publishing this record.
    pub fault: Option<AiDriverFault>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiDriverFailure {
    MissingAiConfig { player: PlayerId },
    ChooseActionNone { player: PlayerId },
    ApplyFailed { player: PlayerId, error: String },
    ActionSafetyCapReached { limit: usize },
}

/// Durable, server-authored terminal state for the native AI driver.
///
/// This is deliberately separate from `GameState`: it is a transport/runtime
/// failure, not a Magic game-rule result. The revision is allocated once when
/// the fault is recorded, so a reconnect can prove it has received the final
/// state snapshot before showing the fault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AiDriverFault {
    pub id: u64,
    /// The last state revision a client must have applied before rendering
    /// this out-of-band driver failure. The session revision is then bumped
    /// separately as a durable persistence fence.
    pub after_state_revision: u64,
    pub cause: AiDriverFailure,
}

impl AiDriverFailure {
    pub fn message(&self) -> String {
        match self {
            Self::MissingAiConfig { player } => {
                format!(
                    "Native AI driver is missing configuration for player {}.",
                    player.0
                )
            }
            Self::ChooseActionNone { player } => {
                format!(
                    "Native AI could not choose an action for player {}.",
                    player.0
                )
            }
            Self::ApplyFailed { player, error } => {
                format!(
                    "Native AI action for player {} was rejected: {error}",
                    player.0
                )
            }
            Self::ActionSafetyCapReached { limit } => {
                format!("Native AI stopped after its {limit}-action safety limit.")
            }
        }
    }
}

/// Stable identity for one lifetime of a Full authoritative session.
///
/// A game code can be retired and later reused. Persisting the generation
/// alongside it prevents delayed saves from an earlier lifetime from
/// overwriting the newer session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FullSessionKey {
    pub game_code: String,
    pub generation: u64,
}

/// A durable Full-server snapshot fenced by both session generation and the
/// session-local mutation revision. `activation_epoch` is populated only by a
/// single-user activation; shared-server sessions intentionally have none.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullPersistSnapshot {
    pub key: FullSessionKey,
    pub mutation_revision: u64,
    pub activation_epoch: Option<u64>,
    pub persisted: PersistedSession,
    /// The encoded form of this snapshot's pools, written to and read from
    /// `deck_pools_json`. Separate from `persisted`'s payload, which a
    /// mutation-time persist rewrites on every action.
    pub deck_pools_json: Arc<str>,
}

/// Runtime-only persistence authority for one lifetime of a Full session.
///
/// The key fences delayed writes from a recycled game code. The optional
/// activation epoch is the single-user singleton fence and is stamped only by
/// the persistence owner; neither value is trusted from a game snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullRuntime {
    pub key: FullSessionKey,
    pub activation_epoch: Option<u64>,
}

/// Outcome of a generation-fenced Full-server persistence operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FullPersistDisposition {
    Applied,
    SupersededOrRetired,
    NotCurrentActivation,
}

/// Broadcast-ready fields for a state snapshot taken outside the normal
/// `handle_action` flow (e.g. an approved takeback rollback): the raw state,
/// legal actions, auto-pass flag, spell costs, and per-object action grouping.
pub type BroadcastSnapshot = (
    GameState,
    Vec<GameAction>,
    bool,
    HashMap<ObjectId, ManaCost>,
    HashMap<ObjectId, Vec<GameAction>>,
);

/// Server-owned result of explicitly resuming persisted stack automation.
///
/// Persistence reconstruction remains pure: callers invoke this only after the
/// restored session has been hydrated, finalized, bound to fresh interaction
/// authority, and stamped with this process's hosting policy. The engine keeps
/// the complete event batch for server bookkeeping; the transport receives
/// only its bounded presentation plus a freshly-derived snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct RestoredStackAutomationResume {
    /// Allocated exactly once when the engine progressed or repaired a saved
    /// automation session. A no-op leaves the restored revision unchanged.
    pub state_revision: Option<u64>,
    /// Engine-authored, bounded transport presentation of the resume outcome.
    pub presentation: RestoredStackAutomationPresentation,
    /// Recomputed only for a state-changing resume. Its state and legal-action
    /// projections are the authoritative payload for the subsequent broadcast.
    pub broadcast: Option<BroadcastSnapshot>,
}

pub const PUBLIC_SEAT_RESERVATION_MS: u64 = 120_000;

pub const HOST_AWAY_REFUSAL: &str = "The host is away; try again when they return";

#[derive(Debug, Clone)]
pub struct SeatReservation {
    pub token: String,
    pub display_name: String,
    pub seat_index: usize,
    pub expires_at_ms: Option<u64>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Returns the player who must act for the given WaitingFor, or None if the game is over.
pub fn acting_player(state: &GameState) -> Option<PlayerId> {
    engine::game::turn_control::authorized_submitter(state)
}

/// CR 103.5: Set of players who may act in the current WaitingFor — full
/// pending set for simultaneous-decision states, single-element for everything
/// else. Used by multiplayer transports to broadcast legal actions to every
/// pending player concurrently.
pub fn acting_players(state: &GameState) -> Vec<PlayerId> {
    engine::game::turn_control::authorized_submitters(state)
}

/// CR 103.5: True iff `player` is one of the actors permitted to submit an
/// action for the current WaitingFor. Replaces the
/// `acting_player(state) == Some(player)` idiom at multiplayer routing sites
/// so the simultaneous-decision states (MulliganDecision,
/// OpeningHandBottomCards)
/// route legal actions to every pending player, not just the first.
pub fn is_acting(state: &GameState, player: PlayerId) -> bool {
    engine::game::turn_control::is_authorized_submitter(state, player)
}

/// Deployment shape of this `phase-server` instance. Selected once at startup
/// from `--single-user`; never per-session, because a session cannot prove it
/// is unobserved — `SpectatorJoin` admits started games by code, subject to the
/// recorded password requirement and spectator capacity. Deriving capability from the seat
/// mix would therefore open sandbox on a *shared* server to any client that
/// created an all-AI game.
///
/// Shape precedent: `phase_server::persistence::SessionRetention`, which is
/// likewise a two-variant `Copy` enum selected from the same CLI flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostingMode {
    /// A shared instance: other humans may join or spectate sessions subject to
    /// their admission rules.
    Shared,
    /// The desktop shell's sidecar. `SingleUser` asserts that no other client
    /// can reach this instance at all, and that assertion rests on the spawn
    /// arguments — `--bind 127.0.0.1` plus `--allowed-origin`
    /// (`client/src-tauri/src/native_engine.rs`), NOT on the seat mix. If the
    /// sidecar is ever bound beyond loopback, this variant stops being true
    /// and the capability it grants must be re-derived.
    SingleUser,
}

/// One AI seat's complete installation, as the shell resolved it. A 3-tuple
/// structurally cannot carry the choice beside the payload, which is how the
/// two installers came to record a deck no provenance described.
#[derive(Debug, Clone)]
pub struct AiSeatSetup {
    pub seat_index: u8,
    pub difficulty: AiDifficulty,
    /// What the host asked for; echoed back on every slot broadcast.
    pub choice: DeckChoice,
    pub resolved: PlayerDeckPayload,
}

/// Why a table refused to start.
#[derive(Debug, Clone, PartialEq)]
pub enum StartGameError {
    Bracket(CedhBracketError),
    InvalidSupplementaryDeck {
        seat_index: u8,
        reasons: Vec<String>,
    },
    /// A seat reached the start with no deck — a restored seat whose choice
    /// could not be re-resolved, or an AI seat whose deck failed resolution.
    /// Dealing it an empty library would eliminate that player on their first
    /// draw (CR 704.5b).
    ///
    /// The message names the seat but prescribes no remedy, because whether one
    /// exists depends on the seat: the host can re-set an AI seat, and can kick a
    /// joined human's seat back to open for someone who brings a deck. Seat 0 is
    /// `SeatImmutable` and its deck is written only at create, so a re-resolution
    /// failure there is the one that leaves a room nobody can start.
    SeatDeckMissing {
        seat_index: u8,
    },
    /// Horde Magic: the whole Horde roster (primary + co-Horde seats) must
    /// land on one contiguous run of AI seats — a human seat given the
    /// challenge library would be unplayable, and silently reassigning one
    /// is worse than refusing to start. The host must rearrange the seats
    /// (or add AI seats) so such a run exists.
    HordeSeatsNotAi {
        horde_seat_count: u8,
        player_count: u8,
    },
}

impl From<CedhBracketError> for StartGameError {
    fn from(inner: CedhBracketError) -> Self {
        StartGameError::Bracket(inner)
    }
}

impl std::fmt::Display for StartGameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartGameError::InvalidSupplementaryDeck {
                seat_index,
                reasons,
            } => write!(f, "Seat {seat_index} deck: {}", reasons.join("; ")),
            StartGameError::Bracket(inner) => write!(f, "Cannot start cEDH game: {inner}"),
            StartGameError::SeatDeckMissing { seat_index } => write!(
                f,
                "Seat {seat_index} has no deck; the game cannot start until it does"
            ),
            StartGameError::HordeSeatsNotAi {
                horde_seat_count,
                player_count,
            } => {
                // Actionable: a full-human room cannot be repaired in place
                // (seats can only be removed, never added), so the message
                // names both outs — convert seats or re-host.
                let seats = if *horde_seat_count == 1 {
                    "seat"
                } else {
                    "seats"
                };
                write!(
                    f,
                    "Horde needs {horde_seat_count} contiguous AI {seats} and this {player_count}-player table has no such run; \
                     the Horde roster cannot take a human seat. Switch {horde_seat_count} {seats} to AI, \
                     or re-host with an extra seat kept as AI",
                )
            }
        }
    }
}

impl std::error::Error for StartGameError {}

/// A match end an organized event settled, staged on a copy of a session's
/// match by [`GameSession::stage_settlement`] and not yet applied to it.
pub struct StagedSettlement {
    state: GameState,
    events: Vec<GameEvent>,
    revision: u64,
}

impl StagedSettlement {
    /// The match as it stands once the settlement is applied.
    pub fn state(&self) -> &GameState {
        &self.state
    }

    /// The session revision the settlement will be applied at.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

pub struct GameSession {
    pub game_code: String,
    /// Per-game JSON debug log sink (issue #7978), copied from the owning
    /// `SessionManager` at creation and re-stamped, never deserialized, at
    /// `SessionManager::restore_session` — same lifecycle as `hosting`
    /// below, for the same reason: a runtime handle, not session state.
    pub game_log: Arc<GameFileCache>,
    /// Server-issued durable identity for a Full session lifetime. This is
    /// stamped by phase-server after persistence binds the newly-created
    /// session; it is not trusted from the serialized game blob.
    pub full_runtime: Option<FullRuntime>,
    /// Monotonic server-authored revision of the current authoritative state.
    /// Read-only snapshots reuse this value; mutators advance it before their
    /// per-viewer views are captured for transport.
    pub state_revision: u64,
    /// A native AI-driver failure permanently closes this session to further
    /// game mutations. Persist it so restart/reconnect cannot turn an
    /// actionable AI priority into a silent freeze again.
    pub ai_driver_fault: Option<AiDriverFault>,
    /// Monotonic per-session identifier for durable driver faults.
    pub next_ai_driver_fault_id: u64,
    pub state: GameState,
    /// Player tokens indexed by seat (0..player_count). Empty string = seat not yet claimed.
    pub player_tokens: Vec<String>,
    pub connected: Vec<bool>,
    /// Absent seats a takeback put back into the game, which the table has yet
    /// to be told it is waiting for ([`Self::take_revived_seats`]). A seat's
    /// next connection or disconnection clears it.
    revived_absent_seats: BTreeSet<PlayerId>,
    /// The awaited seats and their deadlines as last sent to the table.
    /// Deadlines, not seconds left: those change without any news.
    announced_awaited: Vec<(PlayerId, Instant)>,
    /// Private so every write is confined to this module. Production writes
    /// both arrays in lockstep: the initializer that creates them empty, the
    /// two per-seat writers, the seat renumbering that replaces both in one
    /// loop, and the restore that rebuilds them together. Privacy is what
    /// makes that a compiler check.
    decks: Vec<Option<PlayerDeckPayload>>,
    /// The unresolved form each `decks` entry was resolved from: an AI seat's
    /// `DeckChoice` as the host picked it, a human seat's submitted list.
    /// Snapshotted with the payload it describes, never live. `None` means no
    /// provenance was recorded, which leaves that seat unrestorable.
    deck_choices: Vec<Option<DeckChoice>>,
    pub display_names: Vec<String>,
    /// Pre-deck seat reservations keyed by reservation token. Reservations
    /// are in-memory only; stale public reservations expire, and private-room
    /// reservations are released by socket cleanup.
    pub reservations: HashMap<String, SeatReservation>,
    pub timer_seconds: Option<u32>,
    /// Deployment shape of the process hosting this session, copied from the
    /// owning `SessionManager` at creation and **re-stamped, never
    /// deserialized**, at `SessionManager::restore_session`. Deliberately
    /// absent from `PersistedSession`.
    ///
    /// The stamp blocks re-*derivation* only: it stops a restored blob from
    /// claiming this process is a sidecar when it is not. The capability the
    /// derivation produces (`GameState::debug_mode` / `debug_permitted`) is
    /// a plain `#[serde(default)]` pair that rides inside the blob, so the
    /// stamp alone does not keep a sidecar's capability out of a shared
    /// server — `GameSession::revoke_unentitled_debug_capability`, called
    /// immediately after the stamp, is what does that.
    ///
    /// **Read fence.** Private, so its readers are this module's and the
    /// [`GameSession::hosting`] accessor's:
    ///
    /// - `seed_debug_capability`, reachable only via `rebuild_pregame_state`,
    ///   which is called only from `start_game` and from `apply_seat_delta`.
    /// - `revoke_unentitled_debug_capability`, right after the restore stamp.
    /// - `takeback::takeback_ledger_for`, at creation and in
    ///   [`GameSession::set_hosting`], so the ledger's turn ring always matches
    ///   this field.
    /// - phase-server's authoritative-state export, through
    ///   [`GameSession::hosting`], reached only through a registered session,
    ///   which `restore_session` has already stamped.
    ///
    /// None of them runs during the lobby re-registration window in which a
    /// restored session still holds the `from_persisted` placeholder
    /// (`HostingMode::Shared`), and that placeholder can only *under*-grant:
    /// a ledger built under it has no turn ring, so it declines to capture or
    /// publish, never over-offers.
    /// **Any new read must either sit behind `rebuild_pregame_state` or be
    /// reachable only after the restore stamp.**
    hosting: HostingMode,
    /// Number of human player seats in this game.
    pub player_count: u8,
    /// Seats controlled by AI (not occupied by a human player).
    pub ai_seats: HashSet<PlayerId>,
    /// Per-AI-player configuration (difficulty, search params, etc.).
    pub ai_configs: HashMap<PlayerId, AiConfig>,
    /// Runtime-only per-game AI cache. Rebuilt from `state.deck_pools` on
    /// start/restore, not persisted.
    pub ai_session: Option<Arc<AiSession>>,
    /// Lobby metadata for games waiting for players. Set at creation, cleared when game fills.
    /// Stored here so it's available during shutdown flush without querying the LobbyManager.
    pub lobby_meta: Option<PersistedLobbyMeta>,
    /// Retains the lobby's password requirement after the game starts.
    password_protected: bool,
    /// True once the game has started (decks loaded, `start_game` called).
    /// A room can be full (`is_full()`) but not yet started — the host must
    /// send `SeatMutation::Start` to begin. Set by the existing auto-start
    /// paths in `join_game_with_name` and `create_game_with_ai`.
    pub game_started: bool,
    /// Host preference: start automatically when every configured seat is
    /// occupied by a joined human or AI.
    pub start_when_full: bool,
    /// Ranked rooms apply rating updates when a match completes.
    pub ranked: bool,
    /// Host-private Cube source supplied only by native Full-server creation.
    pub booster_pack_pool: Option<Vec<String>>,
    /// Engine events produced by `start_game` (the d20 first-player contest's
    /// `StartingPlayerContest` event). Captured here so the INITIAL post-start
    /// broadcast can surface them to clients; cleared after that broadcast so
    /// late joiners and reconnects do not re-receive the contest. Empty when the
    /// game has not started or the events have already been broadcast.
    pub start_events: Vec<GameEvent>,
    /// The GH #1507 takeback authority: rollback history and the open vote.
    /// Deliberately not persisted: a rollback offer is a live-session
    /// affordance, not durable state. Built by `takeback::takeback_ledger_for`
    /// from `hosting`.
    pub takeback: TakebackLedger,
    /// The pools this session last serialized, paired with their encoding.
    ///
    /// Holding the pools keeps every field `Arc` inside them shared, so an
    /// engine-side `Arc::make_mut` must copy-on-write and cannot mutate a pool
    /// in place behind this cache. The comparison is then a pointer check per
    /// field; correctness rests on content equality, only speed rests on
    /// pointer identity. Starts `None`; a restored session is seeded from the
    /// `deck_pools_json` column it was rebuilt from
    /// ([`GameSession::seed_deck_pools_encoding`]), so the first persist after
    /// a restart re-serializes nothing either.
    deck_pools_cache: Option<(Vec<PlayerDeckPool>, Arc<str>)>,
    /// Runtime state for the online sustained-clicking contests (Eye to Eye,
    /// Mouth to Mouth). Never persisted; see `crate::contest`.
    pub contest: crate::contest::ContestRuntime,
    /// Active expiry claim identity for spoken payments, if one is running.
    pub active_say_expiry_claim: Option<ActiveSayPhraseExpiryClaim>,
    /// Monotonic claim allocator for spoken-payment expiry owners.
    pub next_say_expiry_claim_id: u64,
}

/// Active expiry claim identity for a live spoken-payment background expiry task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSayPhraseExpiryClaim {
    pub payment_id: u64,
    pub claim_id: u64,
}

impl GameSession {
    /// Try to claim the background expiry task for a spoken payment. Returns `Some(claim_id)`
    /// if this caller claimed it (no task was running for this payment), or `None`
    /// if a task for this payment ID is already live.
    pub fn claim_say_phrase_expiry(&mut self, payment_id: u64) -> Option<u64> {
        if self.active_say_expiry_claim.as_ref().map(|c| c.payment_id) == Some(payment_id) {
            None
        } else {
            self.next_say_expiry_claim_id += 1;
            let claim_id = self.next_say_expiry_claim_id;
            self.active_say_expiry_claim = Some(ActiveSayPhraseExpiryClaim {
                payment_id,
                claim_id,
            });
            Some(claim_id)
        }
    }

    /// Releases the active background expiry task claim if it matches `(payment_id, claim_id)`.
    pub fn release_say_phrase_expiry(&mut self, payment_id: u64, claim_id: u64) {
        if self.active_say_expiry_claim
            == Some(ActiveSayPhraseExpiryClaim {
                payment_id,
                claim_id,
            })
        {
            self.active_say_expiry_claim = None;
        }
    }
    pub fn ai_driver_fault(&self) -> Option<&AiDriverFault> {
        self.ai_driver_fault.as_ref()
    }

    pub fn hosting(&self) -> HostingMode {
        self.hosting
    }

    /// The only writer of `hosting` after construction. Rebuilds the takeback
    /// ledger so its turn ring matches the hosting mode.
    pub fn set_hosting(&mut self, hosting: HostingMode) {
        self.hosting = hosting;
        self.takeback = takeback_ledger_for(hosting, self.takeback.game_number());
    }

    /// A pregame room issues no seat while seat 0 is away.
    fn reject_if_host_away(&self) -> Result<(), String> {
        if self.is_pregame() && !self.connected[0] {
            Err(HOST_AWAY_REFUSAL.to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn reject_if_ai_driver_faulted(&self) -> Result<(), String> {
        self.ai_driver_fault
            .as_ref()
            .map(|fault| {
                format!(
                    "Native AI driver fault {}: {}",
                    fault.id,
                    fault.cause.message()
                )
            })
            .map_or(Ok(()), Err)
    }

    fn record_ai_driver_fault(&mut self, cause: AiDriverFailure) -> AiDriverFault {
        if let Some(fault) = &self.ai_driver_fault {
            return fault.clone();
        }
        let fault = AiDriverFault {
            id: self.next_ai_driver_fault_id,
            after_state_revision: self.state_revision,
            cause,
        };
        // Allocate a fresh persistence revision without inventing a state
        // transition for clients to render. This lets the database fence the
        // durable fault while delivery remains ordered after the last actual
        // state frame.
        self.advance_state_revision();
        self.next_ai_driver_fault_id = self.next_ai_driver_fault_id.saturating_add(1);
        self.ai_driver_fault = Some(fault.clone());
        fault
    }
    /// Allocates the revision for one completed authoritative state transition.
    pub fn advance_state_revision(&mut self) -> u64 {
        self.state_revision = self.state_revision.saturating_add(1);
        self.state_revision
    }

    /// Installs a seat's deck and the provenance that describes it.
    ///
    /// `choice` is `None` only where no unresolved form was available; that
    /// seat then has nothing to restore from and `start_game` refuses it.
    fn set_seat_deck(
        &mut self,
        seat: usize,
        resolved: PlayerDeckPayload,
        choice: Option<DeckChoice>,
    ) {
        self.decks[seat] = Some(resolved);
        self.deck_choices[seat] = choice;
    }

    /// Empties both arrays together: a seat with no deck has no provenance.
    fn clear_seat_deck(&mut self, seat: usize) {
        self.decks[seat] = None;
        self.deck_choices[seat] = None;
    }

    /// What an AI seat is playing, for the two projections. Read only from
    /// their `Ai` arms — the human `SeatKind` variants have no deck field, so
    /// a human seat's recorded list structurally cannot reach the wire.
    fn ai_deck_choice(&self, pid: PlayerId) -> DeckChoice {
        self.deck_choices
            .get(pid.0 as usize)
            .cloned()
            .flatten()
            .unwrap_or(DeckChoice::Random)
    }

    /// The single authority for seating an AI: display name, connection,
    /// difficulty config and deck all land together, so no caller can install
    /// a deck the recorded choice does not describe.
    pub fn seat_ai(&mut self, setup: AiSeatSetup) {
        let AiSeatSetup {
            seat_index,
            difficulty,
            choice,
            resolved,
        } = setup;
        let seat = seat_index as usize;
        let pid = PlayerId(seat_index);
        self.display_names[seat] = format!("AI ({difficulty:?})");
        self.connected[seat] = true;
        self.ai_seats.insert(pid);
        let config = phase_ai::config::create_config_for_players(
            difficulty,
            Platform::Native,
            self.player_count,
        );
        self.ai_configs.insert(pid, config);
        self.set_seat_deck(seat, resolved, Some(choice));
    }

    /// Builds the only persistence payload for an active Full runtime.
    /// Snapshot generation and revision therefore cannot be supplied by a
    /// transport caller independently of the authoritative session.
    pub fn full_persist_snapshot(&mut self) -> Option<FullPersistSnapshot> {
        // Resolve the runtime into owned locals first: the immutable borrow of
        // `self.full_runtime` has to end before the cache is borrowed mutably.
        let (key, activation_epoch) = {
            let runtime = self.full_runtime.as_ref()?;
            (runtime.key.clone(), runtime.activation_epoch)
        };
        let persisted = self.to_persisted();
        let deck_pools_json = self.encoded_deck_pools(&persisted.deck_pools);
        Some(FullPersistSnapshot {
            key,
            mutation_revision: self.state_revision,
            activation_epoch,
            persisted,
            deck_pools_json,
        })
    }

    /// The encoded pools for this snapshot, reusing the cached string when the
    /// pools are unchanged. See [`GameSession::deck_pools_cache`] for why the
    /// comparison is cheap.
    fn encoded_deck_pools(&mut self, pools: &[PlayerDeckPool]) -> Arc<str> {
        if let Some((cached, json)) = &self.deck_pools_cache {
            if cached.as_slice() == pools {
                return Arc::clone(json);
            }
        }
        let json: Arc<str> = serde_json::to_string(pools)
            .expect("deck pools serialize")
            .into();
        self.deck_pools_cache = Some((pools.to_vec(), Arc::clone(&json)));
        json
    }

    /// Seat the encoding a restore already has in hand — the `deck_pools_json`
    /// column this session was rebuilt from — beside the pools it decoded to.
    ///
    /// The restore owner calls this right after [`Self::from_persisted`], which
    /// cannot: it receives the payload alone, not the snapshot the column
    /// travels in. Without it the first persist after a restart re-serializes
    /// pools it just finished decoding.
    ///
    /// Pairs the string with the session's live pools, which requires that the
    /// restore hand back the pools the string encodes rather than altering them
    /// on the way in. That is a property of the restore path, not of this
    /// function, so it is asserted directly — see
    /// `a_restore_seeds_the_pool_encoding_it_was_rebuilt_from`. Every later
    /// persist is decided by the ordinary content comparison, so a pool edit
    /// invalidates this seed exactly as it invalidates a live encoding.
    pub fn seed_deck_pools_encoding(&mut self, json: Arc<str>) {
        self.deck_pools_cache = Some((self.state.deck_pools.clone(), json));
    }

    /// Returns the player index for the given token, if valid.
    pub fn player_for_token(&self, token: &str) -> Option<PlayerId> {
        self.player_tokens
            .iter()
            .position(|t| !t.is_empty() && t == token)
            .map(|i| PlayerId(i as u8))
    }

    /// Returns the first unclaimed human seat index, if any.
    /// AI seats are skipped — humans cannot join an AI-controlled seat.
    pub fn first_open_seat(&self) -> Option<usize> {
        self.player_tokens.iter().enumerate().position(|(i, t)| {
            t.is_empty()
                && !self.ai_seats.contains(&PlayerId(i as u8))
                && !self.reservations.values().any(|r| r.seat_index == i)
        })
    }

    /// Returns true if all seats are actually occupied by joined humans or AI.
    /// Reservations hold capacity for lobby UX but do not make a game ready
    /// to start because the reserved player has not submitted a deck yet.
    pub fn is_full(&self) -> bool {
        self.player_tokens
            .iter()
            .enumerate()
            .all(|(i, t)| !t.is_empty() || self.ai_seats.contains(&PlayerId(i as u8)))
    }

    /// Count of occupied seats — humans who have joined plus configured AI
    /// seats and active reservations. Published on the public `LobbyGame`
    /// entry so browsers can see held seats as unavailable.
    pub fn current_player_count(&self) -> u32 {
        (0..self.player_count as usize)
            .filter(|i| {
                !self.player_tokens[*i].is_empty()
                    || self.ai_seats.contains(&PlayerId(*i as u8))
                    || self.reservations.values().any(|r| r.seat_index == *i)
            })
            .count() as u32
    }

    pub fn cleanup_expired_reservations(&mut self) -> bool {
        let before = self.reservations.len();
        let now = now_ms();
        self.reservations.retain(|_, reservation| {
            reservation
                .expires_at_ms
                .is_none_or(|expires| expires > now)
        });
        before != self.reservations.len()
    }

    /// Returns true if the game hasn't started yet (mutations are still legal).
    pub fn is_pregame(&self) -> bool {
        !self.game_started
    }

    /// Build slot info for all seats in this game session.
    pub fn player_slot_info(&self) -> Vec<PlayerSlotInfo> {
        (0..self.player_count as usize)
            .map(|i| {
                let pid = PlayerId(i as u8);
                let is_ai = self.ai_seats.contains(&pid);
                let claimed = !self.player_tokens[i].is_empty();
                let reservation = self
                    .reservations
                    .values()
                    .find(|reservation| reservation.seat_index == i);

                let kind = if i == 0 {
                    SeatKind::HostHuman
                } else if is_ai {
                    let difficulty = self
                        .ai_configs
                        .get(&pid)
                        .map(|c| c.difficulty)
                        .unwrap_or(AiDifficulty::Medium);
                    SeatKind::Ai {
                        difficulty,
                        deck: self.ai_deck_choice(pid),
                    }
                } else if claimed {
                    SeatKind::JoinedHuman
                } else {
                    SeatKind::WaitingHuman
                };

                PlayerSlotInfo {
                    player_id: pid.0,
                    name: if claimed || is_ai {
                        self.display_names[i].clone()
                    } else if let Some(reservation) = reservation {
                        reservation.display_name.clone()
                    } else {
                        String::new()
                    },
                    kind,
                    team_info: seat_team_info(&self.state.format_config, pid.0),
                    reserved: reservation.is_some(),
                    reservation_expires_at_ms: reservation.and_then(|r| r.expires_at_ms),
                }
            })
            .collect()
    }

    /// The wire view a given recipient may see. An AI seat's recorded deck is
    /// the host's working state — the host matches it against its local catalog
    /// to decide whether the seat still needs a real list — and no other client
    /// surface reads it, so every other recipient sees `Random`.
    pub fn slots_for_recipient(
        slots: &[PlayerSlotInfo],
        recipient: PlayerId,
    ) -> Vec<PlayerSlotInfo> {
        let host_recipient = slots
            .iter()
            .any(|slot| slot.player_id == recipient.0 && matches!(slot.kind, SeatKind::HostHuman));
        if host_recipient {
            return slots.to_vec();
        }
        slots
            .iter()
            .cloned()
            .map(|mut slot| {
                if let SeatKind::Ai { deck, .. } = &mut slot.kind {
                    *deck = DeckChoice::Random;
                }
                slot
            })
            .collect()
    }

    pub fn seat_state(&self) -> SeatState {
        SeatState {
            seats: (0..self.player_count as usize)
                .map(|i| {
                    let pid = PlayerId(i as u8);
                    if i == 0 {
                        SeatKind::HostHuman
                    } else if self.ai_seats.contains(&pid) {
                        let difficulty = self
                            .ai_configs
                            .get(&pid)
                            .map(|c| c.difficulty)
                            .unwrap_or(AiDifficulty::Medium);
                        SeatKind::Ai {
                            difficulty,
                            deck: self.ai_deck_choice(pid),
                        }
                    } else if !self.player_tokens[i].is_empty() {
                        SeatKind::JoinedHuman
                    } else {
                        SeatKind::WaitingHuman
                    }
                })
                .collect(),
            tokens: self.player_tokens.clone(),
            format: self.state.format_config.clone(),
            game_started: self.game_started,
        }
    }

    /// Horde Magic: the lowest seat anchoring one contiguous run of AI
    /// seats covering the whole Horde roster — `None` when the layout has
    /// no such run. `GameState::new` designates seats
    /// `archenemy..archenemy+N` as the Horde (N = the number of Horde
    /// libraries; 1 for a single-Horde deck, 2 for the LOTR "Two Towers"
    /// pairing), and those seats must ALL be AI: the survivors are the
    /// humans. There is deliberately no lowest-AI-seat fallback — anchoring
    /// a partial run would load the challenge library onto a human seat.
    /// Delegates to the engine (`FormatConfig::horde_anchor`), the single
    /// authority the P2P host and the lobby display also resolve through;
    /// every path rejects the layout instead of reassigning a human seat.
    fn horde_anchor(&self, player_count: u8) -> Option<PlayerId> {
        self.state
            .format_config
            .horde_anchor(&self.ai_seat_layout(player_count))
    }

    /// Seat `i` is AI-piloted iff entry `i` is true — the layout shape the
    /// engine's Horde seating rule (`FormatConfig::horde_anchor` /
    /// `horde_seating`) consumes.
    fn ai_seat_layout(&self, player_count: u8) -> Vec<bool> {
        (0..player_count)
            .map(|s| self.ai_seats.contains(&PlayerId(s)))
            .collect()
    }

    fn seated_format_config(&self, player_count: u8) -> FormatConfig {
        let mut format_config = self.state.format_config.clone();
        // Horde Magic: the Horde is the self-piloting deck, which is played by an
        // AI seat — not the host (seat 0), who is a survivor. The default
        // `FormatConfig::horde()` points `archenemy_player` at seat 0; remap it to
        // the anchor of the lowest contiguous AI run covering the roster so the
        // engine designates those seats as the Horde — loading the challenge-deck
        // libraries there, seating the humans as the survivor team, and giving
        // the survivors the first turn.
        if format_config.format == GameFormat::Horde {
            match self.horde_anchor(player_count) {
                Some(anchor) => {
                    format_config.archenemy_player = Some(anchor);
                }
                // No AI run covers the roster: clear the default anchor so the
                // pregame state designates nothing, and let `start_game` reject
                // the layout — never silently take a human seat.
                None => {
                    format_config.archenemy_player = None;
                }
            }
        }
        format_config
    }

    fn rebuild_pregame_state(&mut self, player_count: u8) {
        let format_config = self.seated_format_config(player_count);
        let match_config = self.state.match_config;
        self.state = GameState::new(format_config, player_count, rand::rng().random());
        // CR 733.2a: re-read the immutable match config (incl. the combo-detector
        // opt-in) so a Bo3 rematch keeps a consistent detector across games. Bo3 is
        // 2-player-only; `loop_detection` is player-count-agnostic.
        let match_config = if player_count == 2 {
            match_config
        } else {
            MatchConfig {
                loop_detection: match_config.loop_detection,
                ..MatchConfig::default()
            }
        };
        self.state.set_match_config(match_config);
        self.seed_debug_capability();
        // `GameState::new` above reset the authority to `None`, exactly as it reset
        // the debug capability that `seed_debug_capability` restores.
        bind_interaction_session(&mut self.state, &self.game_code);
    }

    /// Seeds `debug_mode` / `debug_permitted` for the state just built by
    /// `rebuild_pregame_state`.
    ///
    /// That function is the only SESSION-LAYER seeding site whose result
    /// survives `start_game`: it replaces `self.state` wholesale, discarding
    /// anything seeded during construction (`create_game_n_players` seeds
    /// before `start_game` runs, so its seeding is unobservable to a client —
    /// `create_game_with_ai` starts the game before returning the game code).
    ///
    /// It is *not* the only seeding site in the codebase. The engine's
    /// between-games rebuild (`engine::game::match_flow`'s
    /// `restart_between_games_with_starting_player`) builds a fresh
    /// `GameState` that never touches `GameSession`, so it carries these two
    /// fields forward itself. A `session.rs` authority structurally cannot
    /// reach it.
    ///
    /// Note `GameState::debug_mode`'s own doc comment still reads "Always
    /// false for multiplayer games" — stale as of this commit, since the
    /// client classifies `native-ai` as multiplayer. A rider is filed against
    /// `crates/engine/src/types/game_state.rs` to correct it. That file is
    /// clean in the working tree; it is out of this change's scope because it
    /// belongs to the sibling Item 1 workstream, not because another agent
    /// holds it. (The earlier wording here claimed the latter and was wrong —
    /// an unverified ownership claim is the same failure mode as the stale
    /// comment it defers.)
    ///
    /// Both branches below read `self.player_count` as the single seat-count
    /// authority: `human_seats()` derives from it, and `apply_seat_delta`
    /// assigns it before rebuilding, so a parameter would only reintroduce
    /// the chance of the two disagreeing.
    fn seed_debug_capability(&mut self) {
        if self.state.format_config.allow_debug_actions {
            // Sandbox is a shared playground, not an admin console: every seat
            // is permitted by default. Explicit revocations from a previous
            // game are dropped, since a rebuilt pregame state is a fresh debug
            // context. (The old comment here claimed this preserved seeding
            // "through rematch" — it does not: a Bo3 rematch rebuilds in the
            // engine, never through this function.)
            self.state.debug_mode = true;
            for i in 0..self.player_count {
                self.state.debug_permitted.insert(PlayerId(i));
            }
        } else if self.hosting == HostingMode::SingleUser {
            // Desktop-solo parity with the browser engine, which enables
            // `debug_mode` unconditionally for single-player. The sandbox
            // *format* flag stays false, so own-library name exposure
            // (`engine::game::visibility`) and the host grant/revoke flow
            // (rejected above as ActionNotAllowed) remain
            // closed — this grants the debug panel, not a shared sandbox.
            //
            // Human seats only. An AI seat has no client and never submits a
            // Debug action; excluding it keeps the strict wire gate in
            // `handle_action` a meaningful per-seat check rather than a global
            // on-switch. `human_seats()` is correct here and only here: both
            // callers of `rebuild_pregame_state` have already populated
            // `ai_seats` (`start_game` <- `create_game_with_ai`;
            // `apply_seat_delta` <- its own rebuild).
            self.state.debug_mode = true;
            for seat in self.human_seats() {
                self.state.debug_permitted.insert(seat);
            }
        }
    }

    /// Drop debug capability this process is not entitled to grant.
    ///
    /// The inverse of `seed_debug_capability`, applied on the restore path.
    /// `debug_mode` / `debug_permitted` are plain `#[serde(default)]` fields
    /// on `GameState` and `to_persisted` captures the whole state, so both
    /// ride inside `PersistedGameState`; `rebuild_pregame_state` never runs
    /// on a restore, so nothing else re-examines them. Two things can entitle
    /// a session to the capability, and they belong to different owners:
    ///
    /// - `format_config.allow_debug_actions` — a property of the GAME, which
    ///   legitimately travels with the blob. A sandbox game is a sandbox game
    ///   wherever it is resumed.
    /// - `HostingMode::SingleUser` — a property of THIS PROCESS, which does
    ///   not travel. This is the one the restore stamp establishes.
    ///
    /// If neither holds, `seed_debug_capability` would take neither branch,
    /// so the capability is one this process would never have granted: a blob
    /// written by a `--single-user` sidecar (`debug_mode: true`,
    /// `debug_permitted: {0}`) must not arrive on a shared server with seat 0
    /// still past the `handle_action` debug gate. Only deployment
    /// configuration (the sidecar's separate `PHASE_GAMES_DB`) keeps that
    /// unreachable today, which is not a mechanism.
    ///
    /// An entitled session keeps its persisted values **verbatim** rather
    /// than being re-seeded. An explicit `RevokeDebugPermission` taken before
    /// the save is game state, and re-deriving would silently reinstate the
    /// revoked seat.
    fn revoke_unentitled_debug_capability(&mut self) {
        if self.state.format_config.allow_debug_actions || self.hosting == HostingMode::SingleUser {
            return;
        }
        self.state.debug_mode = false;
        self.state.debug_permitted.clear();
    }

    pub fn apply_seat_delta(
        &mut self,
        new_state: SeatState,
        delta: &SeatDelta,
        db: &CardDatabase,
        combos: &ComboTable,
    ) {
        if self.ai_driver_fault.is_some() {
            return;
        }
        let old_player_count = self.player_count;
        let new_player_count = new_state.seats.len() as u8;

        let mut old_to_new: Vec<Option<usize>> = (0..old_player_count as usize).map(Some).collect();
        if let Some(renumbering) = &delta.renumbering {
            old_to_new[renumbering.removed_index as usize] = None;
            for &(old_idx, new_idx) in &renumbering.remapping {
                old_to_new[old_idx as usize] = Some(new_idx as usize);
            }
        }

        let mut next_tokens = vec![String::new(); new_player_count as usize];
        let mut next_connected = vec![false; new_player_count as usize];
        let mut next_decks = vec![None; new_player_count as usize];
        let mut next_deck_choices = vec![None; new_player_count as usize];
        let mut next_names = vec![String::new(); new_player_count as usize];
        let mut next_reservations = HashMap::new();

        for (old_idx, maybe_new_idx) in old_to_new
            .iter()
            .enumerate()
            .take(old_player_count as usize)
        {
            let Some(new_idx) = *maybe_new_idx else {
                continue;
            };
            next_tokens[new_idx] = self.player_tokens[old_idx].clone();
            next_connected[new_idx] = self.connected[old_idx];
            next_decks[new_idx] = self.decks[old_idx].clone();
            // Same loop, so a `Remove` renumbers deck and provenance
            // identically and a surviving seat cannot inherit a neighbour's.
            next_deck_choices[new_idx] = self.deck_choices[old_idx].clone();
            next_names[new_idx] = self.display_names[old_idx].clone();
        }

        for reservation in self.reservations.values() {
            let Some(new_idx) = old_to_new
                .get(reservation.seat_index)
                .and_then(|maybe| *maybe)
            else {
                continue;
            };
            let mut reservation = reservation.clone();
            reservation.seat_index = new_idx;
            next_reservations.insert(reservation.token.clone(), reservation);
        }

        self.player_count = new_player_count;
        self.player_tokens = next_tokens;
        self.connected = next_connected;
        self.decks = next_decks;
        self.deck_choices = next_deck_choices;
        self.display_names = next_names;
        self.reservations = next_reservations;
        self.ai_seats.clear();

        let mut next_ai_configs = HashMap::new();
        for (seat_idx, kind) in new_state.seats.iter().enumerate() {
            match kind {
                SeatKind::HostHuman | SeatKind::JoinedHuman => {}
                SeatKind::WaitingHuman => {
                    self.player_tokens[seat_idx].clear();
                    self.connected[seat_idx] = false;
                    self.clear_seat_deck(seat_idx);
                    self.reservations
                        .retain(|_, reservation| reservation.seat_index != seat_idx);
                    if seat_idx != 0 {
                        self.display_names[seat_idx].clear();
                    }
                }
                SeatKind::Ai { difficulty, .. } => {
                    let pid = PlayerId(seat_idx as u8);
                    self.ai_seats.insert(pid);
                    self.player_tokens[seat_idx].clear();
                    self.connected[seat_idx] = true;
                    self.display_names[seat_idx] = format!("AI ({difficulty:?})");
                    self.reservations
                        .retain(|_, reservation| reservation.seat_index != seat_idx);
                    let config = phase_ai::config::create_config_for_players(
                        *difficulty,
                        Platform::Native,
                        new_player_count,
                    );
                    next_ai_configs.insert(pid, config);
                }
            }
        }

        // SeatDelta carries name-only `PlayerDeckList` (see DeckResolver docs);
        // server-core's `self.decks` stores the fully-resolved `PlayerDeckPayload`
        // because `start_game` and the broadcast paths consume that shape.
        // Resolve at the boundary using the live `CardDatabase`. `resolve_deck`
        // takes a `DeckData` which has the same shape as `PlayerDeckList`; the
        // engine's conversion carries every field (sticker sheets, bracket tier
        // and the printings sidecar included).
        for (seat_idx, _, ref deck) in &delta.new_ai {
            let deck_data = crate::starter_decks::DeckData::from(deck.clone());
            // The resolver (`ServerDeckResolver::resolve` in phase-server)
            // has already validated these names against the same `db`, so
            // this should never error in practice. The `Err` arm exists as
            // defense-in-depth — if it does fire, log loudly: the seat keeps no
            // deck, and `start_game` below then refuses the whole table with
            // `SeatDeckMissing`, naming this seat rather than the deck that
            // caused it.
            // The reducer compared its `SetKind` against this seat's stored
            // choice, so store back exactly what it wrote — a `Random` request
            // recorded as the resolved list would never short-circuit again.
            let choice = match new_state.seats.get(*seat_idx as usize) {
                Some(SeatKind::Ai { deck, .. }) => deck.clone(),
                _ => DeckChoice::Random,
            };
            match crate::resolve_deck(db, combos, &deck_data) {
                Ok(payload) => self.set_seat_deck(*seat_idx as usize, payload, Some(choice)),
                Err(err) => {
                    warn!(
                        seat = *seat_idx,
                        error = %err,
                        "AI deck failed re-resolution at apply_seat_delta despite \
                         passing the resolver gate; seat has no deck and \
                         `start_game` will refuse the table — investigate the \
                         resolver/DB mismatch",
                    );
                    self.clear_seat_deck(*seat_idx as usize);
                }
            }
        }
        // `removed_ai` carries pre-renumbering indices while the arrays above
        // are already renumbered, so the raw index has to be mapped before it
        // is cleared — clearing it directly wipes whichever seat shifted down
        // into the vacated slot. A `Remove` maps its own seat to `None`, and
        // the renumbering has already dropped that entry, so there is nothing
        // left to clear; the in-place transitions (an AI seat turned back into
        // a waiting one, or swapped for another AI) map to themselves.
        for &seat_idx in &delta.removed_ai {
            let Some(new_idx) = old_to_new.get(seat_idx as usize).copied().flatten() else {
                continue;
            };
            if new_idx >= self.decks.len() {
                continue;
            }
            if !delta
                .new_ai
                .iter()
                .any(|(new_ai_idx, _, _)| *new_ai_idx as usize == new_idx)
            {
                self.clear_seat_deck(new_idx);
            }
        }

        self.ai_configs = next_ai_configs;
        // `new_state.game_started` is deliberately not copied back. The reducer
        // sets it as soon as it accepts a `Start`, but only a successful
        // `start_game` may commit it: a room the start guard refuses would
        // otherwise be left flagged as started, and the reducer refuses every
        // mutation on a started room, so the host could neither repair the seat
        // nor start. For every other mutation the copy was a no-op.

        if old_player_count != new_player_count {
            // The reducer renumbers a designated archenemy with the seats. A Horde
            // is re-anchored by the rebuild.
            self.state.format_config.archenemy_player = new_state.format.archenemy_player;
            self.rebuild_pregame_state(new_player_count);
        }

        // This method writes the session's own durable fields, so the snapshot
        // that follows needs a revision of its own or `save_full_session`'s
        // fence rejects it. Unconditional, including for a no-op delta:
        // `record_ai_driver_fault` already allocates for durability without a
        // state transition to render.
        self.advance_state_revision();
    }

    pub fn is_password_protected(&self) -> bool {
        self.password_protected
            || self
                .lobby_meta
                .as_ref()
                .is_some_and(|meta| meta.password.is_some())
    }

    /// Keep spectator admission closed for a game created without lobby metadata.
    pub fn mark_password_protected(&mut self) {
        self.password_protected = true;
    }

    pub fn start_game(&mut self, db: &Arc<CardDatabase>) -> Result<(), StartGameError> {
        // A faulted game is never restarted in place: doing so would create a
        // new playable state behind the durable terminal fault record. This
        // stays first: the fault is terminal and dominant, and the no-op
        // contract is what the start arms are written against.
        if self.ai_driver_fault.is_some() {
            return Ok(());
        }
        // CR 704.5b: a seat with no recorded deck would be dealt an empty
        // library and lose on its first draw. The subject is the absent record,
        // not deck contents: a submitted list that is empty still records a deck
        // and passes here. Ahead of the cEDH gate, which filters `decks` to its
        // `Some` entries and would otherwise validate a short table.
        if let Some(seat_index) = self.decks.iter().position(Option::is_none) {
            return Err(StartGameError::SeatDeckMissing {
                seat_index: seat_index as u8,
            });
        }
        // Gate: if any AI seat is configured for cEDH difficulty, validate that
        // every submitted deck is declared at the cEDH bracket tier before
        // mutating any session state.
        let is_cedh = self
            .ai_configs
            .values()
            .any(|c| c.difficulty == AiDifficulty::CEDH);

        if is_cedh {
            let deck_refs = self
                .decks
                .iter()
                .filter_map(|slot| slot.as_ref())
                .collect::<Vec<_>>();
            validate_cedh_bracket(&deck_refs)?;
        }
        // Horde Magic: every designated Horde seat must be an AI seat. A
        // layout with no contiguous AI run covering the roster (e.g. Two
        // Towers at [human, AI, human]) is rejected here, before the rebuild
        // — designating it would load the challenge library onto a human
        // seat. Same rule as the P2P path's client-side start.
        if let Some(seating) = self
            .state
            .format_config
            .horde_seating(&self.ai_seat_layout(self.player_count))
            .filter(|seating| seating.anchor.is_none())
        {
            return Err(StartGameError::HordeSeatsNotAi {
                horde_seat_count: seating.roster_size,
                player_count: self.player_count,
            });
        }

        let horde_seats = if self.state.format_config.format == GameFormat::Horde {
            self.seated_format_config(self.player_count)
                .horde_designated_seats()
        } else {
            Vec::new()
        };
        for (seat_index, deck) in self.decks.iter().enumerate() {
            let Some(deck) = deck else { continue };
            let reasons = if horde_seats.contains(&PlayerId(seat_index as u8)) {
                validate_supplied_horde_seat_supplementary_decks(
                    &deck.attraction_deck,
                    &deck.contraption_deck,
                    &deck.sticker_sheets,
                )
                .err()
                .unwrap_or_default()
            } else {
                if deck.attraction_deck.is_empty()
                    && deck.contraption_deck.is_empty()
                    && deck.sticker_sheets.is_empty()
                {
                    continue;
                }
                let names = crate::deck_resolve::deck_data_from_payload(db, deck);
                supplementary_deck_violations(
                    db,
                    &self.state.format_config,
                    &names.attraction_deck,
                    &names.contraption_deck,
                    &names.sticker_sheets,
                )
            };
            if !reasons.is_empty() {
                return Err(StartGameError::InvalidSupplementaryDeck {
                    seat_index: seat_index as u8,
                    reasons,
                });
            }
        }

        let player_deck = self.decks[0].clone().unwrap_or_default();
        let opponent_deck = self.decks[1].clone().unwrap_or_default();
        let ai_decks: Vec<PlayerDeckPayload> = self.decks[2..]
            .iter()
            .map(|deck| deck.clone().unwrap_or_default())
            .collect();

        self.rebuild_pregame_state(self.player_count);
        // Canonical init sequence — see `engine::game::load_and_hydrate_decks`.
        // Replaces the prior `load_deck_into_state` + `rehydrate_game_from_card_db`
        // pairing that each transport layer (WASM, server-core, Tauri) used to
        // duplicate. Consolidating here is what prevents dual-faced cards
        // (Adventure, Omen, MDFC, Transform, Meld) from silently regressing
        // again when the init contract evolves.
        load_and_hydrate_decks(
            &mut self.state,
            &DeckPayload {
                booster_pack_pool: self.booster_pack_pool.clone(),
                player: player_deck,
                opponent: opponent_deck,
                ai_decks,
                // Multiplayer server does not enforce the cEDH gate at the
                // session layer (it plumbs bracket tier through separately).
                // Default to empty so old clients without ai_difficulties
                // deserialize safely.
                ai_difficulties: vec![],
            },
            Some(&**db),
        );
        // CR 707.2 + CR 202.3: resolvers that draw from the whole creature
        // corpus (the Momir Basic emblem) read the database through this
        // handle. Installed here, inside the canonical init, so no transport
        // can build a game without it.
        engine::game::install_card_db(&mut self.state, Arc::clone(db));
        self.state.log_player_names = self.display_names.clone();
        // Capture the d20 first-player contest events so the initial broadcast
        // can surface them; the broadcaster clears `start_events` afterward so
        // joiners/reconnects do not re-see the dice.
        let result = start_game(&mut self.state);
        // `start_game` advances `waiting_for` from the pregame Priority state
        // to the first real interaction (the CR 103.1 choice, or the mulligan
        // for a fixed-starter format).
        // Rebind the same trusted session after that transition so the
        // authority slots match the newly active semantic owners before the
        // first public projection.
        bind_interaction_session(&mut self.state, &self.game_code);
        // Per-game JSON debug log (issue #7978): "Game started"/"Turn 1" rows
        // — otherwise every game's events.jsonl would start mid-game.
        self.game_log
            .write_game_log_entries(&self.game_code, &result.log_entries);
        // Deliberately NOT a turn-rewind capture site, unlike the four
        // transition handlers. The batch is the CR 103.1 contest alone and
        // announces no turn: turn 1 begins in the chooser's answer, which runs
        // through `handle_action` and is captured there, as game two's
        // `ChoosePlayDraw` is.
        self.start_events = result.events;
        self.game_started = true;
        self.advance_state_revision();
        self.ai_session = Some(AiSession::arc_from_game(&self.state));
        self.password_protected = self.is_password_protected();
        self.lobby_meta = None;
        Ok(())
    }

    /// Run AI actions and return per-action broadcast data.
    ///
    /// Each entry retains its raw state, events, log entries and revision.
    /// Only the final entry carries a decision snapshot. Stack automation remains
    /// in that ordinary transition stream rather than a separate Resolve All frame.
    /// The caller is responsible for filtering the state per-player before sending.
    /// Returns an empty transition stream if the session has no AI seats.
    ///
    /// GH #1507: also a no-op while a takeback request is pending. AI moves
    /// mutate `self.state` directly (not through `handle_action`'s pending-
    /// takeback guard), so without this check an AI seat could advance the
    /// authoritative state — e.g. via a reconnecting human's follow-up AI
    /// turn — out from under the snapshot the table is voting to roll back
    /// to. Every call site (join-fills-the-room, reconnect, fresh AI-game
    /// creation) is gated here once rather than at each caller.
    pub fn run_ai(&mut self) -> AiRunOutcome {
        let mut cursor = match self.begin_ai_run() {
            std::ops::ControlFlow::Break(outcome) => return outcome,
            std::ops::ControlFlow::Continue(cursor) => cursor,
        };
        loop {
            match self.advance_ai_run(cursor) {
                std::ops::ControlFlow::Break(outcome) => return outcome,
                std::ops::ControlFlow::Continue(next) => cursor = next,
            }
        }
    }

    fn ai_seat_can_act(&self) -> bool {
        phase_ai::auto_play::ai_driver_has_work(&self.state, &self.ai_seats)
    }

    /// Recomputes the broadcast-ready fields (legal actions, auto-pass,
    /// spell costs, per-object grouping) for the session's *current* state.
    /// Used after any out-of-band mutation that doesn't go through
    /// `handle_action` — e.g. an approved takeback rollback — so the
    /// resulting `StateUpdate` carries data consistent with a normal action.
    pub fn current_broadcast_snapshot(&self) -> BroadcastSnapshot {
        let (legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
        let auto_pass = auto_pass_recommended(&self.state, &legal_actions);
        (
            self.state.clone(),
            legal_actions,
            auto_pass,
            spell_costs,
            by_object,
        )
    }

    /// Create a serializable snapshot of this session for disk persistence.
    pub fn to_persisted(&self) -> PersistedSession {
        let ai_difficulties = self
            .ai_configs
            .iter()
            .map(|(pid, config)| (pid.0, config.difficulty))
            .collect();

        // The deck pools travel in their own field, and so in their own
        // column, rather than inside the dynamic payload a mutation-time
        // persist rewrites. `from_persisted` puts them back.
        let mut captured = self.state.clone();
        let deck_pools = std::mem::take(&mut captured.deck_pools);
        if !self.game_started {
            // Persist the resolved seat's display choice even when its provenance names
            // a starter deck. The live player receives the choice when the game starts.
            for (player, deck) in captured.players.iter_mut().zip(&self.decks) {
                player.set_setup_sleeve(deck.as_ref().and_then(|deck| deck.sleeve));
            }
        }

        PersistedSession {
            game_code: self.game_code.clone(),
            state_revision: self.state_revision,
            ai_driver_fault: self.ai_driver_fault.clone(),
            next_ai_driver_fault_id: self.next_ai_driver_fault_id,
            state: PersistedGameState::capture(captured),
            player_tokens: self.player_tokens.clone(),
            // A started session's choices are never consulted again: the
            // renumbering that copies them sits behind a reducer that refuses
            // every mutation on a started room, and the seat projections fall
            // back to `Random` for a seat with no recorded choice, which is
            // what every recipient saw before the field existed. This snapshot
            // is rewritten after every action, so keeping each seat's card-name
            // list in it is write amplification.
            deck_choices: if self.game_started {
                Vec::new()
            } else {
                self.deck_choices.clone()
            },
            display_names: self.display_names.clone(),
            timer_seconds: self.timer_seconds,
            player_count: self.player_count,
            ai_seats: self.ai_seats.iter().map(|pid| pid.0).collect(),
            ai_difficulties,
            game_started: self.game_started,
            start_when_full: self.start_when_full,
            ranked: self.ranked,
            booster_pack_pool: self.booster_pack_pool.clone(),
            lobby_meta: self.lobby_meta.clone(),
            password_protected: self.password_protected,
            deck_pools,
        }
    }

    /// Reconstruct a GameSession from a persisted snapshot.
    ///
    /// Restores fields that are `#[serde(skip)]` in GameState:
    /// - `all_card_names` from the card database
    /// - card characteristics from the card database
    /// - `log_player_names` from the persisted display names
    ///
    /// It re-seeds `rng` with fresh randomness, which drops the saved high-water: that indexes
    /// the stream the old seed generated and has no meaning against the new one.
    pub fn from_persisted(
        ps: PersistedSession,
        db: &Arc<CardDatabase>,
        combos: &ComboTable,
    ) -> Result<Self, String> {
        let mut state = ps
            .state
            .prepare_for_restore(
                engine::types::game_state::PersistedRestoreFinalization::DeferUntilRehydrated,
            )
            .map_err(|error| error.to_string())?
            .finalize_after_rehydration(|state| {
                // FIRST, ahead of the rehydrate below: `rehydrate_card_db_metadata`
                // rebuilds `card_face_registry` and `booster_shelf` from
                // `state.deck_pools`, and both are `#[serde(skip)]` so both
                // rebuild gates are open after every decode. Reinstated later,
                // a pool entry with no `state.objects` member loses its
                // conjured face and the shelf can restore unstocked.
                state.deck_pools = ps.deck_pools.clone();
                state
                    .format_config
                    .validate_for_player_count(ps.player_count)?;
                state
                    .format_config
                    .reject_unimplemented_range_of_influence()?;

                // Restore #[serde(skip)] fields before the engine computes the
                // first externally visible state from this snapshot.
                state.all_card_names = db.card_names();
                state.log_player_names = ps.display_names.clone();
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                // `card_db` is `#[serde(skip)]`, so a restored snapshot has no
                // draw source until it is reinstalled.
                engine::game::install_card_db(state, Arc::clone(db));

                // Re-seed RNG with fresh randomness (stale rng_seed would produce
                // deterministic sequences identical across all restored games)
                let fresh_seed: u64 = rand::rng().random();
                state.rng_seed = fresh_seed;
                state.rng = engine::types::game_state::GameRng::seed_from_u64(fresh_seed);
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        // CR 508.1a + CR 509.1a: a save from before the scoped attacker
        // lists existed decodes them as empty, hiding every attacker on a
        // restored DeclareAttackers prompt. Rebuild the combat declaration
        // here — after the layers pass inside finalization reapplied ability
        // grants — mirroring the WASM restore boundary, so legal
        // attacker/blocker sets read the same board the live game would.
        // Staged shares are state, not prompt: mid-flow the prompt
        // legitimately sits with a teammate.
        engine::game::combat::refresh_combat_declaration_waiting_for(&mut state);
        // The rebuild writes through the journal after the engine's last check.
        state
            .refuse_exhausted_rules_journal()
            .map_err(|error| error.to_string())?;
        // Re-bind rather than trusting any id the blob carries, on the same
        // principle that `restore_session` re-stamps `hosting` and revokes an
        // unentitled debug capability: a persisted blob never drives authority.
        // A post-takeback snapshot is marked by the server-owned namespace
        // prefix. Reusing the ordinary game-code namespace here would reset
        // generation/serial to the IDs from the abandoned branch, so rotate a
        // fresh namespace again across the restart boundary.
        if state
            .interaction_session_id
            .as_ref()
            .is_some_and(is_takeback_interaction_session)
        {
            bind_fresh_interaction_session(&mut state, &ps.game_code);
        } else {
            bind_interaction_session(&mut state, &ps.game_code);
        }

        let ai_seats: HashSet<PlayerId> = ps.ai_seats.iter().map(|&s| PlayerId(s)).collect();

        let ai_configs: HashMap<PlayerId, AiConfig> = ps
            .ai_difficulties
            .iter()
            .map(|(&seat, &difficulty)| {
                let pid = PlayerId(seat);
                let config = phase_ai::config::create_config_for_players(
                    difficulty,
                    Platform::Native,
                    ps.player_count,
                );
                (pid, config)
            })
            .collect();

        let pc = ps.player_count as usize;
        // One loop over the persisted provenance, both seat kinds. Normalized
        // to `player_count` so a pre-field snapshot yields all-`None`.
        let mut deck_choices: Vec<Option<DeckChoice>> = ps.deck_choices;
        deck_choices.resize(pc, None);
        // A started session never reaches `start_game` again — the seat
        // reducer refuses every mutation once `game_started` — and `decks`
        // has no other reader, so re-resolving here is dead work whose only
        // visible effect is a warning about a seat the running game never
        // consults.
        let decks: Vec<Option<PlayerDeckPayload>> = if ps.game_started {
            vec![None; pc]
        } else {
            deck_choices
                .iter()
                .enumerate()
                .map(|(seat, choice)| {
                    let data = match choice.as_ref()? {
                        DeckChoice::DeckList(data) => (**data).clone(),
                        // A static table under a case-folded name match — the same
                        // function the create path resolves `Named` through. A
                        // build that renamed or dropped the deck leaves the seat
                        // empty, so log it: otherwise `start_game`'s refusal names
                        // a seat with nothing tying it to the vanished name.
                        DeckChoice::Named(name) => {
                            match crate::starter_decks::find_starter_deck(name) {
                                Some(mut data) => {
                                    data.sleeve = state.players.get(seat).and_then(|player| *player.sleeve.get());
                                    data
                                }
                                None => {
                                    warn!(
                                        seat,
                                        deck = %name,
                                        "restored seat names a starter deck this build no longer has; seat left empty"
                                    );
                                    return None;
                                }
                            }
                        }
                        // Re-drawing would hand the seat a different deck, so the
                        // seat stays empty and `start_game` refuses the table.
                        DeckChoice::Random => return None,
                    };
                    match crate::resolve_deck(db, combos, &data) {
                        Ok(payload) => Some(payload),
                        Err(error) => {
                            warn!(
                                seat,
                                error = %error,
                                "restored seat deck failed to re-resolve; seat left empty"
                            );
                            None
                        }
                    }
                })
                .collect()
        };
        let ai_session = if ps.game_started {
            Some(AiSession::arc_from_game(&state))
        } else {
            None
        };

        // Built under the placeholder `hosting` below; `set_hosting` rebuilds it.
        let takeback = takeback_ledger_for(HostingMode::Shared, state.game_number);

        Ok(GameSession {
            revived_absent_seats: BTreeSet::new(),
            announced_awaited: Vec::new(),
            game_code: ps.game_code,
            full_runtime: None,
            state_revision: ps.state_revision,
            ai_driver_fault: ps.ai_driver_fault,
            next_ai_driver_fault_id: ps.next_ai_driver_fault_id.max(1),
            state,
            player_tokens: ps.player_tokens,
            connected: vec![false; pc],
            decks,
            deck_choices,
            display_names: ps.display_names,
            reservations: HashMap::new(),
            timer_seconds: ps.timer_seconds,
            // Placeholder, same rationale as `hosting` below: a runtime
            // handle, not persisted state, re-stamped by
            // `SessionManager::restore_session`. `Arc::default()` is a
            // disabled (no-op) sink, so nothing is under- or over-logged
            // between here and that stamp.
            game_log: Arc::default(),
            // Least-privilege placeholder. `hosting` is a property of THIS
            // process, not of the persisted blob, and is re-stamped by
            // `SessionManager::restore_session`. Between here and that stamp
            // the value can only *under*-grant, never over-grant.
            hosting: HostingMode::Shared,
            player_count: ps.player_count,
            ai_seats,
            ai_configs,
            ai_session,
            lobby_meta: ps.lobby_meta,
            password_protected: ps.password_protected,
            game_started: ps.game_started,
            start_when_full: ps.start_when_full,
            ranked: ps.ranked,
            booster_pack_pool: ps.booster_pack_pool,
            start_events: Vec::new(),
            takeback,
            deck_pools_cache: None,
            contest: Default::default(),
            active_say_expiry_claim: None,
            next_say_expiry_claim_id: 0,
        })
    }

    /// Explicitly resumes a persisted stack automation session after the
    /// restore owner has finished attaching runtime authority.
    ///
    /// Generic [`Self::from_persisted`] intentionally does not call this: a
    /// decode is not an implicit priority pass. The restore owner invokes this
    /// once after it has supplied process-owned hosting policy, then broadcasts
    /// the returned bounded presentation with the recomputed snapshot.
    pub fn resume_restored_stack_automation(
        &mut self,
    ) -> Result<RestoredStackAutomationResume, EngineError> {
        let resumed = resume_engine_restored_stack_automation(&mut self.state)?;
        let presentation = resumed.presentation.clone();
        if presentation.outcome == RestoredStackAutomationOutcome::Noop {
            return Ok(RestoredStackAutomationResume {
                state_revision: None,
                presentation,
                broadcast: None,
            });
        }

        // The engine's complete event batch stays server-internal. In
        // particular, a collapsed session can contain far more lifecycle
        // events than a transport frame may carry, while rewind bookkeeping
        // still needs to observe every one of them.
        let post_state = self.state.clone();
        self.observe_transition(&resumed.action_result().events, &post_state);
        // Per-game JSON debug log (issue #7978): stack automation replayed
        // after a server restart is exactly the post-crash scenario this log
        // exists to make debuggable — it must not be invisible here.
        self.game_log
            .write_game_log_entries(&self.game_code, &resumed.action_result().log_entries);
        let revision = self.advance_state_revision();
        let (legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
        let auto_pass = auto_pass_recommended(&self.state, &legal_actions);

        Ok(RestoredStackAutomationResume {
            state_revision: Some(revision),
            presentation,
            broadcast: Some((post_state, legal_actions, auto_pass, spell_costs, by_object)),
        })
    }

    // ---- Relocated from `impl SessionManager` -------------------------------
    // Operations that need only this session. Each lost its registry-lookup
    // preamble and its `game_code` parameter; the lookup is now the caller's,
    // through `SessionManager::session`/`try_session`. Bodies are otherwise
    // unchanged.

    /// Returns the exact mana sources automatic payment would use without
    /// changing the authenticated game session.
    pub fn preview_mana_payment(
        &self,
        player_token: &str,
        action: &GameAction,
    ) -> Result<Vec<ObjectId>, String> {
        self.preview_mana_payment_with_rejection(player_token, action)
            .map_err(PreviewRefusal::into_legacy_reason)
    }

    /// Viewer-safe preview form for the Full transport.
    pub fn preview_mana_payment_with_rejection(
        &self,
        player_token: &str,
        action: &GameAction,
    ) -> Result<Vec<ObjectId>, PreviewRefusal> {
        self.reject_if_ai_driver_faulted()?;
        let player = self
            .player_for_token(player_token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        engine::game::preview::preview_auto_payment_sources_with_rejection(
            &self.state,
            player,
            action,
        )
        .map_err(PreviewRefusal::Rejected)
    }

    /// Answers the preview a player authored without moving the authenticated
    /// session. Sibling of `handle_interaction_with_rejection` minus everything
    /// that mutates: no `session.state` write, no `push_takeback_state`, no
    /// `log_player_names` write, no `observe_transition`, no game-log write and
    /// no broadcast. `&self`, not `&mut self`, so that subtraction is enforced
    /// by the borrow checker before any test runs.
    ///
    /// `preview_interaction` — not `preview_interaction_with_rejection` — is
    /// the callee on purpose: it is the function `preview_interaction_js`
    /// already calls, so a networked seat's answer is byte-identical to the
    /// local seat's for the same request, and every engine-level refusal rides
    /// inside `InteractionPreviewStatus::Rejected` rather than needing a
    /// rejection channel of its own.
    pub fn preview_interaction_with_rejection(
        &self,
        player_token: &str,
        request: &InteractionPreviewRequest,
    ) -> Result<InteractionPreview, PreviewRefusal> {
        self.reject_if_ai_driver_faulted()?;
        let player = self
            .player_for_token(player_token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        // GH #1507: the authoritative state must not move while the table is
        // voting on a rollback. Copied from `handle_interaction_with_rejection`
        // rather than from `preview_mana_payment_with_rejection`, which carries
        // no such interlock — a divergence from the traced sibling, taken
        // because a preview answered mid-vote describes a board the vote is
        // about to discard.
        self.takeback
            .refuse_while_pending()
            .map_err(PreviewRefusal::Rejected)?;

        Ok(engine::game::interaction::preview_interaction(
            &self.state,
            player,
            request,
        ))
    }

    /// Handle a game action from a player.
    /// Returns (filtered_states_per_player, events, legal_actions_for_next_actor) on success.
    #[allow(clippy::type_complexity)]
    pub fn handle_action(
        &mut self,
        player_token: &str,
        action: GameAction,
    ) -> Result<ActionResult, String> {
        self.handle_action_with_card_db(player_token, action, None)
    }

    /// Handle a game action whose transport can resolve debug card names through
    /// its live card database. The engine owns materialization and entry; this
    /// boundary only resolves the player-entered card name into a card face.
    #[allow(clippy::type_complexity)]
    pub fn handle_action_with_card_db(
        &mut self,
        player_token: &str,
        action: GameAction,
        card_db: Option<&CardDatabase>,
    ) -> Result<ActionResult, String> {
        self.handle_action_with_card_db_outcome(player_token, action, card_db)
            .map(|handled| handled.result)
            .map_err(SessionActionError::into_legacy_reason)
    }

    /// Rich form used by the Full WebSocket transport. Engine rejection DTOs
    /// remain distinct from session/database failures so the transport never
    /// has to infer meaning from a diagnostic string.
    #[allow(clippy::type_complexity)]
    pub fn handle_action_with_card_db_outcome(
        &mut self,
        player_token: &str,
        action: GameAction,
        card_db: Option<&CardDatabase>,
    ) -> Result<HandledAction, SessionActionError> {
        self.handle_action_with_card_db_outcome_at(player_token, action, card_db, now_ms())
    }

    /// [`Self::handle_action_with_card_db_outcome`] with the host's ingress
    /// instant supplied by the transport.
    ///
    /// Un-card (no CR entry): a spoken-payment observation is judged by the
    /// instant the HOST received it, not by the time its queued handler finally
    /// runs. The WebSocket ingress captures that instant before the application
    /// queue, and passes it here so an earlier action's publication, broadcast
    /// and AI work cannot make a timely saying look late.
    pub fn handle_action_with_card_db_outcome_at(
        &mut self,
        player_token: &str,
        action: GameAction,
        card_db: Option<&CardDatabase>,
        host_received_at_ms: u64,
    ) -> Result<HandledAction, SessionActionError> {
        self.reject_if_ai_driver_faulted()?;

        let player = self
            .player_for_token(player_token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        // Un-card (no CR entry): the instant of a spoken-payment observation is
        // evidence the engine judges, so the server never trusts the one a
        // client claims — it stamps the observation at its own receipt, in the
        // epoch-millisecond domain every host uses (`GameAction::stamped_by_host`).
        // In SingleUser hosting mode (e.g. desktop sidecar acting as a local engine
        // for a P2P host), the browser host already stamped the trusted WebRTC
        // ingress time before forwarding over the loopback socket. Preserve that
        // non-zero stamp rather than overwriting it with the later loopback receipt.
        let action = if self.hosting == HostingMode::SingleUser {
            match action {
                GameAction::SayPhrase { at_ms, .. } if at_ms != 0 => action,
                _ => action.stamped_by_host(host_received_at_ms),
            }
        } else {
            action.stamped_by_host(host_received_at_ms)
        };

        // GH #1507: while a takeback request is awaiting approval, the
        // authoritative state must not move out from under it — a new
        // action here would either invalidate the snapshot the table is
        // voting on or silently discard the action once the rollback lands.
        self.takeback
            .admit_action(&action)
            .map_err(SessionActionError::Rejected)?;

        // Debug capability gate. `debug_permitted` is the single authority:
        // a `Debug(_)` is accepted iff the submitting player is in the set.
        // `seed_debug_capability` fills it from one of two sources — every
        // seat when the game is sandbox-flagged, or the human seats when this
        // process is a `HostingMode::SingleUser` desktop instance — and the
        // host adjusts it afterwards via `GrantDebugPermission` /
        // `RevokeDebugPermission` (sandbox games only). Naming a mode in the
        // refusal would be wrong for the single-user source, so the message
        // stays on the seat, which is what was actually checked.
        if let GameAction::Debug(debug_action) = &action {
            engine::game::preflight_debug_action_with_rejection(&self.state, player, debug_action)
                .map_err(SessionActionError::Rejected)?;
        }

        // Grant/Revoke debug permission: host-only, and only meaningful in a
        // sandbox session. The host is always PlayerId(0). The host cannot
        // revoke their own permission (would leave nobody able to debug).
        const HOST_PLAYER: PlayerId = PlayerId(0);
        match &action {
            GameAction::GrantDebugPermission { .. } | GameAction::RevokeDebugPermission { .. } => {
                if !self.state.format_config.allow_debug_actions {
                    return Err(SessionActionError::Rejected(ActionRejection::new(
                        engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed,
                    )));
                }
                if player != HOST_PLAYER {
                    return Err(SessionActionError::Rejected(ActionRejection::new(
                        engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed,
                    )));
                }
                if let GameAction::RevokeDebugPermission {
                    player_id: target, ..
                } = &action
                {
                    if *target == HOST_PLAYER {
                        return Err(SessionActionError::Rejected(ActionRejection::new(
                            engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed,
                        )));
                    }
                }
            }
            _ => {}
        }

        // The engine is the sole admission authority for game actions. Session
        // policy above authenticates the actor and controls takeback/debug
        // access; the engine validates actor authorization and action shape.
        // Candidate enumeration is advisory for clients and AI, not a second
        // legality gate: several legal action classes are combinatorial.
        if matches!(&action, GameAction::Debug(debug_action) if debug_action.is_zero_count_create())
        {
            let (legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
            let auto_pass = auto_pass_recommended(&self.state, &legal_actions);
            return Ok(HandledAction {
                result: (
                    self.state.clone(),
                    Vec::new(),
                    legal_actions,
                    Vec::new(),
                    auto_pass,
                    spell_costs,
                    by_object,
                ),
                takeback: None,
                action,
            });
        }
        let debug_card_source = match &action {
            GameAction::Debug(DebugAction::CreateCard { card_name, .. }) => {
                let card_db = card_db.ok_or_else(|| {
                    "Debug::CreateCard requires a card database at the transport boundary"
                        .to_string()
                })?;
                let face = card_db
                    .get_face_by_name(card_name)
                    .ok_or_else(|| "Engine error: card not found in database".to_string())?;
                Some(debug_card_entry_source(card_db, face))
            }
            _ => None,
        };

        let capture = TakebackLedger::capture(&self.state, Some(&action));

        // Set player names for log resolution.
        self.state.log_player_names = self.display_names.clone();

        // Apply action. `player` is the PlayerId authenticated from the
        // WebSocket session (resolved from the join token) — never from the
        // action payload. The engine's guard in `apply` enforces
        // `player == authorized_submitter(state)`, so a spoofed action at the
        // wire is rejected inside the engine as well as here.
        let action_type = action.variant_name();
        let mut result = match &action {
            GameAction::Debug(DebugAction::CreateCard {
                owner,
                zone,
                count,
                attach_to,
                run_etb,
                nonlegendary,
                creation_kind,
                ..
            }) => {
                let result = create_debug_cards_with_rejection(
                    &mut self.state,
                    DebugCardCreateRequest {
                        actor: player,
                        source: debug_card_source
                            .expect("nonzero debug CreateCard source was bound before mutation"),
                        owner: *owner,
                        zone: *zone,
                        count: *count,
                        attach_to: *attach_to,
                        run_etb: *run_etb,
                        nonlegendary: *nonlegendary,
                        creation_kind: *creation_kind,
                    },
                )
                .map_err(SessionActionError::Rejected)?;
                bump_state_revision(&mut self.state);
                mark_public_state_all_dirty(&mut self.state);
                finalize_public_state(&mut self.state);
                result
            }
            _ => apply_with_rejection(&mut self.state, player, action.clone())
                .map_err(SessionActionError::Rejected)?,
        };

        info!(
            game = %self.game_code,
            player = ?player,
            action_type,
            event_count = result.events.len(),
            "action applied"
        );

        let ai_seats = self.ai_seat_list();
        let eliminated_before = self.state.eliminated_players.clone();
        let takeback = self.takeback.record_human_action(
            &mut self.state,
            player,
            capture,
            &action,
            &result,
            &ai_seats,
        );
        if takeback == Some(TakebackResolution::Approved) {
            self.after_takeback_approved();
            self.note_revived_seats(&eliminated_before);
            // The batches describe the discarded branch, not the restored state.
            result.events.clear();
            result.log_entries.clear();
        }

        // Computed after the takeback bookkeeping: an approved rollback
        // returns the restored state with its own decision inputs.
        let (new_legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
        let auto_pass = auto_pass_recommended(&self.state, &new_legal_actions);
        let post_state = self.state.clone();

        // Per-game JSON debug log (issue #7978): written here, at the point
        // the engine's `GameLogEntry` rows are minted, not by each transport
        // call site — so every path that reaches this function (and
        // `handle_interaction_with_rejection`, and AI transitions via
        // `run_ai_action_batch`) is covered without remembering a hook per
        // caller.
        self.game_log
            .write_game_log_entries(&self.game_code, &result.log_entries);

        Ok(HandledAction {
            result: (
                post_state,
                result.events,
                new_legal_actions,
                result.log_entries,
                auto_pass,
                spell_costs,
                by_object,
            ),
            takeback,
            action,
        })
    }

    /// Apply one engine-authored interaction submission from a player.
    ///
    /// Deliberately shaped as the exact sibling of [`Self::handle_action`]: it
    /// returns the same [`ActionResult`], so the transport's broadcast path is
    /// shared rather than duplicated.
    ///
    /// The acting `PlayerId` is resolved from the join-token-authenticated
    /// session, never from the payload — the wire frame carries no actor field
    /// at all (`protocol.rs`: "The authenticated session, rather than the
    /// client, determines the actor"). `submit_interaction` then re-authorizes
    /// the actor against the interaction slot inside the engine, so a forged
    /// `interaction_id` belonging to another seat is rejected twice.
    ///
    /// There is deliberately no debug-capability gate here, unlike
    /// `handle_action`. `materialize_response` dispatches on
    /// `human_response_model`, and its `Choose` fallthrough sources actions from
    /// `actor_candidates` ->
    /// `ai_support::validated_candidate_actions_for_semantic_owner`. An
    /// engine-wide grep shows no production constructor of
    /// `GameAction::Debug`, `GrantDebugPermission`, or `RevokeDebugPermission`
    /// anywhere in that chain — only classification and ordering matches — so
    /// guarding here would be validation for a case that cannot occur. The
    /// engine test
    /// `published_interaction_choices_never_offer_a_debug_action_in_a_sandbox_game`
    /// (`crates/engine/tests/integration/interaction_contract.rs`) fails the day
    /// that stops being true.
    pub fn handle_interaction(
        &mut self,
        player_token: &str,
        submission: InteractionSubmission,
    ) -> Result<ActionResult, String> {
        self.handle_interaction_with_rejection(player_token, submission)
            .map(|handled| handled.result)
            .map_err(SessionActionError::into_legacy_reason)
    }

    /// Rich interaction form for the authenticated Full transport, stamped at
    /// the moment this call runs. A transport that captured an earlier ingress
    /// instant uses [`Self::handle_interaction_with_rejection_at`].
    #[allow(clippy::type_complexity)]
    pub fn handle_interaction_with_rejection(
        &mut self,
        player_token: &str,
        submission: InteractionSubmission,
    ) -> Result<HandledAction, SessionActionError> {
        self.handle_interaction_with_rejection_at(player_token, submission, now_ms())
    }

    /// [`Self::handle_interaction_with_rejection`] with the host's ingress
    /// instant supplied by the transport.
    ///
    /// Un-card (no CR entry): a spoken saying chosen through the generic
    /// interaction projection carries no instant of its own, so — exactly as
    /// [`Self::handle_action_with_card_db_outcome_at`] does for a direct
    /// `SayPhrase` — the server stamps it with the instant the socket read the
    /// submission, never one a client claims.
    #[allow(clippy::type_complexity)]
    pub fn handle_interaction_with_rejection_at(
        &mut self,
        player_token: &str,
        submission: InteractionSubmission,
        host_received_at_ms: u64,
    ) -> Result<HandledAction, SessionActionError> {
        self.reject_if_ai_driver_faulted()?;

        let player = self
            .player_for_token(player_token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        // GH #1507: the authoritative state must not move while the table is
        // voting on a rollback. Same interlock, same reason, as `handle_action`.
        self.takeback
            .refuse_while_pending()
            .map_err(SessionActionError::Rejected)?;

        // Captured BEFORE `log_player_names` is written, matching
        // `handle_action`'s order exactly. The two handlers are siblings; the
        // ordering is part of that. The action is not known until
        // `submit_interaction` returns, so the capture always snapshots and
        // the ledger applies the preference rule afterwards.
        let capture = TakebackLedger::capture(&self.state, None);

        // Set player names for log resolution.
        self.state.log_player_names = self.display_names.clone();

        let applied = submit_interaction_with_rejection(
            &mut self.state,
            player,
            submission,
            host_received_at_ms,
        )
        .map_err(SessionActionError::Rejected)?;

        info!(
            game = %self.game_code,
            player = ?player,
            action_type = applied.action.variant_name(),
            event_count = applied.result.events.len(),
            "interaction applied"
        );

        let ai_seats = self.ai_seat_list();
        // No vote is open here (refused above), so no resolution can result.
        let _ = self.takeback.record_human_action(
            &mut self.state,
            player,
            capture,
            &applied.action,
            &applied.result,
            &ai_seats,
        );

        let (new_legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
        let auto_pass = auto_pass_recommended(&self.state, &new_legal_actions);
        let post_state = self.state.clone();

        // Per-game JSON debug log (issue #7978) — see `handle_action`'s
        // sibling comment above; this is the interaction-path mint point.
        self.game_log
            .write_game_log_entries(&self.game_code, &applied.result.log_entries);

        Ok(HandledAction {
            result: (
                post_state,
                applied.result.events,
                new_legal_actions,
                applied.result.log_entries,
                auto_pass,
                spell_costs,
                by_object,
            ),
            takeback: None,
            action: applied.action,
        })
    }

    /// Applies the payload-free match-concede intent after binding its
    /// requester to an authenticated player token. The closed cause is chosen
    /// here, never by the wire payload or a game action.
    pub fn handle_match_concede(
        &mut self,
        player_token: &str,
    ) -> Result<RevisionedActionResult, String> {
        self.handle_match_concede_outcome(player_token)
            .map(|(revision, handled)| (revision, handled.result))
            .map_err(SessionActionError::into_legacy_reason)
    }

    /// Three-way result for the transport-owned match-concede request.
    ///
    /// Authentication/session availability remains operational. A request that
    /// is validly authenticated but cannot forfeit the current match is a
    /// requester-visible lifecycle refusal instead.
    pub fn handle_match_concede_outcome(
        &mut self,
        player_token: &str,
    ) -> Result<(u64, HandledAction), SessionActionError> {
        let player = self
            .player_for_token(player_token)
            .ok_or_else(|| "Invalid player token".to_string())?;
        self.forfeit_match(player, MatchForfeitCause::MatchConcede)
    }

    /// End this session's match as a forfeit by `player`. The caller is the
    /// trusted transport boundary that established both the seat and the
    /// cause; the engine decides the resulting match score and winner.
    pub fn forfeit_match(
        &mut self,
        player: PlayerId,
        cause: MatchForfeitCause,
    ) -> Result<(u64, HandledAction), SessionActionError> {
        self.reject_if_ai_driver_faulted()?;

        let events = apply_trusted_match_forfeit(&mut self.state, player, cause)
            .map_err(SessionActionError::RequestRejected)?;
        let (revision, result, takeback) = self.finish_trusted_match_end(events);
        Ok((
            revision,
            HandledAction {
                result,
                takeback,
                action: GameAction::Concede { player_id: player },
            },
        ))
    }

    /// The match end this session's organized event settled, `winner` or no
    /// result, computed on a copy of the match: the session itself is not
    /// changed until [`Self::apply_settlement`]. The caller is the transport
    /// boundary holding the event's settlement, which records the staged
    /// outcome durably first, so a failed write leaves the match as it was.
    /// Unlike [`Self::forfeit_match`] it also replaces the outcome of a match
    /// the games already completed. `None` when the match already shows this
    /// outcome, so there is nothing new to apply or publish.
    pub fn stage_settlement(
        &self,
        winner: Option<PlayerId>,
    ) -> Result<Option<StagedSettlement>, String> {
        let mut state = self.state.clone();
        let events = apply_trusted_match_settlement(&mut state, winner)?;
        if events.is_empty() {
            return Ok(None);
        }
        Ok(Some(StagedSettlement {
            state,
            events,
            revision: self.state_revision.saturating_add(1),
        }))
    }

    /// Apply a settlement staged from this session, once its outcome is
    /// recorded. The session must not have changed since it was staged; the
    /// caller holds it throughout.
    ///
    /// No player acted, so it returns the result to publish, not a
    /// [`HandledAction`].
    pub fn apply_settlement(&mut self, staged: StagedSettlement) -> (u64, ActionResult) {
        self.state = staged.state;
        let (revision, result, _takeback) = self.finish_trusted_match_end(staged.events);
        debug_assert_eq!(
            revision, staged.revision,
            "a staged settlement is applied to the session it was staged from"
        );
        (revision, result)
    }

    /// The session half of a match ended outside `apply`: withdraw any
    /// takeback, advance the revision and build the result to publish.
    fn finish_trusted_match_end(
        &mut self,
        events: Vec<GameEvent>,
    ) -> (u64, ActionResult, Option<TakebackResolution>) {
        let takeback = self.takeback.observe_match_forfeit();
        let (legal_actions, spell_costs, by_object) = engine_legal_actions_full(&self.state);
        let auto_pass = auto_pass_recommended(&self.state, &legal_actions);
        let revision = self.advance_state_revision();
        // Included rather than skipped: the guard is the event scan itself, so
        // "can conceding a match start a turn?" never has to be proved.
        let post_state = self.state.clone();
        self.observe_transition(&events, &post_state);
        (
            revision,
            (
                post_state,
                events,
                legal_actions,
                Vec::new(),
                auto_pass,
                spell_costs,
                by_object,
            ),
            takeback,
        )
    }

    /// Whether `player` is out of a game that goes on without them: eliminated
    /// (CR 104.5: a player who loses leaves the game) while some human seat is still
    /// playing. Leaving such a seat's connection ends nothing, so its reconnect
    /// grace never lapses.
    ///
    /// False in a two-player game, between the games of a match (whose
    /// eliminated player still has a part in it), once the game is over, and in
    /// a game only AI seats are still in, whose absent humans' grace is what
    /// reclaims it.
    pub fn is_out_of_running_game(&self, player: PlayerId) -> bool {
        let eliminated = |seat: PlayerId| {
            self.state
                .players
                .get(usize::from(seat.0))
                .is_some_and(|p| p.is_eliminated)
        };
        self.game_started
            && self.player_count > 2
            && self.state.match_phase == MatchPhase::InGame
            && !matches!(self.state.waiting_for, WaitingFor::GameOver { .. })
            && eliminated(player)
            && self.human_seats().into_iter().any(|seat| !eliminated(seat))
    }

    /// Notes every absent seat that was out before an approved takeback and is
    /// back in after it.
    pub(crate) fn note_revived_seats(&mut self, eliminated_before: &[PlayerId]) {
        for &seat in eliminated_before {
            if !self.state.eliminated_players.contains(&seat)
                && !self.connected[usize::from(seat.0)]
                && !self.ai_seats.contains(&seat)
            {
                self.revived_absent_seats.insert(seat);
            }
        }
    }

    /// Whether a takeback put the absent `player` back in and the table has
    /// not been told.
    pub fn is_revived_absent_seat(&self, player: PlayerId) -> bool {
        self.revived_absent_seats.contains(&player)
    }

    /// Hands the caller, who tells the table, the seats a takeback revived.
    pub fn take_revived_seats(&mut self) -> BTreeSet<PlayerId> {
        std::mem::take(&mut self.revived_absent_seats)
    }

    /// The seats the table waits for and until when, in seat order: every
    /// absent human seat that was at the table and whose lapse would end the
    /// game.
    pub fn awaited_seats(&self, reconnect: &ReconnectManager) -> Vec<(PlayerId, Instant)> {
        let mut awaited = Vec::new();
        let over = matches!(self.state.waiting_for, WaitingFor::GameOver { .. });
        if over {
            return awaited;
        }
        for seat in self.human_seats() {
            if self.connected[usize::from(seat.0)] {
                continue;
            }
            let out = self.is_out_of_running_game(seat);
            if out {
                continue;
            }
            if let Some(lapses_at) = reconnect.awaited_until(&self.game_code, seat) {
                awaited.push((seat, lapses_at));
            }
        }
        awaited
    }

    /// The awaited seats the table was last told of.
    pub fn announced_awaited(&self) -> &[(PlayerId, Instant)] {
        &self.announced_awaited
    }

    /// Keeps `awaited` as what the table was last told, and returns the frame
    /// that tells it.
    pub fn announce_awaited(&mut self, awaited: Vec<(PlayerId, Instant)>) -> ServerMessage {
        let now = Instant::now();
        let seats = awaited
            .iter()
            .map(|&(player, lapses_at)| AwaitedSeat {
                player,
                grace_seconds: grace_seconds_left(lapses_at.saturating_duration_since(now)),
            })
            .collect();
        self.announced_awaited = awaited;
        ServerMessage::AwaitedSeats {
            full_key: self
                .full_runtime
                .as_ref()
                .map(|runtime| runtime.key.clone()),
            seats,
        }
    }

    /// Mark a seat disconnected. The registry half — recording the grace-period
    /// entry — is `SessionManager::record_disconnect`, called by the same
    /// caller under the same held session guard.
    pub fn mark_disconnected(&mut self, player: PlayerId) {
        self.mark_disconnected_at(player, std::time::Instant::now());
    }

    /// Preserve transport detection time across cleanup and session-lease waits.
    pub fn mark_disconnected_at(&mut self, player: PlayerId, observed_at: std::time::Instant) {
        if !self.connected[player.0 as usize] {
            return;
        }
        self.revived_absent_seats.remove(&player);
        self.connected[player.0 as usize] = false;
        // CR 733.2a: a departed client sends no release, so its seat's window closes here.
        self.state
            .set_loop_recording_key(player, LoopRecordingKey::Released);
        // Queue host-stamped presence; the admitted contest driver applies it.
        self.queue_contest_connection_at(
            player,
            crate::contest::ContestPresence::Disconnected,
            observed_at,
        );
    }

    /// Mark a seat connected again, after the registry half
    /// (`SessionManager::attempt_reconnect`) has decided the grace period
    /// allows it.
    pub fn mark_connected(&mut self, player: PlayerId) {
        self.mark_connected_at(player, std::time::Instant::now());
    }

    /// Use the same receipt time that the registry accepted for reconnect grace.
    pub fn mark_connected_at(&mut self, player: PlayerId, observed_at: std::time::Instant) {
        if self.connected[player.0 as usize] {
            return;
        }
        self.revived_absent_seats.remove(&player);
        self.connected[player.0 as usize] = true;
        self.queue_contest_connection_at(
            player,
            crate::contest::ContestPresence::Connected,
            observed_at,
        );
    }

    pub fn reserve_seat(&mut self, display_name: String) -> Result<SeatReservation, String> {
        self.reject_if_ai_driver_faulted()?;
        self.reject_if_host_away()?;
        self.cleanup_expired_reservations();
        if self.game_started {
            return Err("Game has already started".to_string());
        }

        let seat = self
            .first_open_seat()
            .ok_or_else(|| "Game is already full".to_string())?;
        let token = generate_player_token();
        let expires_at_ms = Some(now_ms() + PUBLIC_SEAT_RESERVATION_MS);
        let reservation = SeatReservation {
            token: token.clone(),
            display_name,
            seat_index: seat,
            expires_at_ms,
        };
        self.reservations.insert(token, reservation.clone());
        Ok(reservation)
    }

    pub fn release_reservation(&mut self, reservation_token: &str) -> bool {
        self.reservations.remove(reservation_token).is_some()
    }

    pub fn has_active_reservation(&mut self, reservation_token: &str) -> bool {
        self.cleanup_expired_reservations();
        self.reservations.contains_key(reservation_token)
    }

    /// Claim a seat in this game, honouring a prior reservation when its token
    /// is supplied. Returns the issued player token and the joiner's filtered
    /// state; [`SessionManager::index_token`] is the registry half, called by
    /// the same caller under the same held session guard.
    ///
    /// `deck_choice` is the joining seat's provenance, carrying the same
    /// obligation as on `create_game`: `None` leaves that seat unrestorable.
    pub fn join_with_reservation(
        &mut self,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
        display_name: String,
        reservation_token: Option<String>,
    ) -> Result<(String, GameState), String> {
        self.reject_if_host_away()?;
        self.cleanup_expired_reservations();
        let reservation = match reservation_token.as_deref() {
            Some(token) => Some(
                self.reservations
                    .remove(token)
                    .ok_or_else(|| "Seat reservation expired or was released".to_string())?,
            ),
            None => None,
        };
        let seat = if let Some(reservation) = &reservation {
            reservation.seat_index
        } else {
            self.first_open_seat()
                .ok_or_else(|| "Game is already full".to_string())?
        };

        let player_token = generate_player_token();
        let player_id = PlayerId(seat as u8);
        self.player_tokens[seat] = player_token.clone();
        self.connected[seat] = true;
        self.set_seat_deck(seat, deck, deck_choice);
        self.display_names[seat] = if display_name.is_empty() {
            reservation
                .as_ref()
                .map(|reservation| reservation.display_name.clone())
                .unwrap_or_default()
        } else {
            display_name
        };
        // Writes `player_tokens`, `display_names` and `deck_choices` — all
        // persisted, so the following snapshot needs its own revision to clear
        // the fence.
        self.advance_state_revision();

        info!(game = %self.game_code, player = ?player_id, seat, "player joined session");

        let filtered = filter_state_for_player(&self.state, player_id);
        Ok((player_token, filtered))
    }

    /// Set the full list of card names on this session for "name a card" validation.
    /// Pass `CardDatabase::card_names()`, which every session shares.
    pub fn set_card_names(&mut self, names: Arc<[String]>) {
        self.state.all_card_names = names;
    }
}

/// The refusal every registry lookup that cannot find a game answers with.
///
/// Single authority for the message the relocated `ok_or_else` preambles used
/// to build inline in two `format!` styles that render identically. A caller
/// whose base answer to an absent game is something else — a default value, a
/// different message, or no message — does not use this.
pub fn game_not_found(game_code: &str) -> String {
    format!("Game not found: {game_code}")
}

/// Why a Full-mode create was refused.
///
/// A typed split so a held requested code reaches the wire as
/// [`ServerErrorCode::CodeInUse`] without any caller matching message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateGameError {
    /// A client-requested code is already held — by a live session, a draft
    /// or one of its matches, an active persisted row, or (for a ranked
    /// create) ranked history.
    CodeInUse { game_code: String },
    /// Any other refusal, as the prose the client is shown.
    Rejected(String),
}

impl From<String> for CreateGameError {
    fn from(message: String) -> Self {
        Self::Rejected(message)
    }
}

impl std::fmt::Display for CreateGameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CodeInUse { game_code } => f.write_str(&code_in_use_message(game_code)),
            Self::Rejected(message) => f.write_str(message),
        }
    }
}

impl From<CreateGameError> for ServerMessage {
    fn from(error: CreateGameError) -> Self {
        match error {
            CreateGameError::CodeInUse { .. } => {
                ServerMessage::error_with_code(ServerErrorCode::CodeInUse, error.to_string())
            }
            CreateGameError::Rejected(message) => ServerMessage::error(message),
        }
    }
}

pub struct SessionManager {
    /// Private: every handle comes from an accessor, so the accessor list is
    /// the complete audit list of registry->session crossings. Each game owns
    /// its own lock, so one game's transition no longer excludes another's.
    sessions: HashMap<String, Arc<Mutex<GameSession>>>,
    pub reconnect: ReconnectManager,
    /// Deployment shape of this process, stamped onto every session this
    /// manager creates or restores. See `HostingMode`.
    pub hosting: HostingMode,
    /// Maps player_token -> game_code for token-based lookups.
    token_to_game: HashMap<String, String>,
    /// Per-game JSON debug log sink (issue #7978), stamped onto every session
    /// this manager creates or restores — same lifecycle as `hosting`.
    /// Disabled (no-op writes) unless the transport wires a real one in
    /// (`phase-server` does this once at startup, from `PHASE_LOG_DIR`).
    pub game_log: Arc<GameFileCache>,
    /// The last game to end on a single-user instance; see [`EndedGame`].
    ended_game: Option<EndedGame>,
}

/// A finished local game's final state, kept after its session retires so its
/// host can still export the game they are looking at (issue #9079). A shared
/// instance never exports authoritative state, so it keeps none.
#[derive(Clone)]
pub struct EndedGame {
    /// Seat zero's token. It names one game lifetime, so a later game that
    /// reuses the code neither serves this state nor is served by it.
    host_token: String,
    state: Arc<GameState>,
}

impl EndedGame {
    /// The record `session` leaves behind, `None` on a shared instance.
    pub fn of(session: &GameSession) -> Option<Self> {
        match session.hosting {
            HostingMode::Shared => None,
            HostingMode::SingleUser => Some(Self {
                host_token: session.player_tokens.first()?.clone(),
                state: Arc::new(session.state.clone()),
            }),
        }
    }
}

impl SessionManager {
    /// A shared instance: other humans may join or spectate.
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            reconnect: ReconnectManager::default(),
            hosting: HostingMode::Shared,
            token_to_game: HashMap::new(),
            game_log: Arc::default(),
            ended_game: None,
        }
    }

    /// The desktop shell's sidecar: one user, loopback-bound, no other client
    /// can reach it. `grace_period` sets the reconnect window, which a
    /// single-user instance makes effectively unbounded.
    pub fn single_user(grace_period: Duration) -> Self {
        Self {
            sessions: HashMap::new(),
            reconnect: ReconnectManager::new(grace_period),
            hosting: HostingMode::SingleUser,
            token_to_game: HashMap::new(),
            game_log: Arc::default(),
            ended_game: None,
        }
    }

    /// Keeps `ended` for export in place of any earlier ended game.
    pub fn retain_ended_game(&mut self, ended: EndedGame) {
        self.ended_game = Some(ended);
    }

    /// The final state of the retained ended game `player_token` hosted.
    pub fn ended_game_state(&self, player_token: &str) -> Option<Arc<GameState>> {
        self.ended_game
            .as_ref()
            .filter(|ended| !player_token.is_empty() && ended.host_token == player_token)
            .map(|ended| Arc::clone(&ended.state))
    }

    /// Clone this game's lock handle out of the registry. The only way to
    /// obtain one, so the registry guard can be released before the session
    /// guard is awaited — see the lock order declared on
    /// `phase-server`'s `lock_session`.
    pub fn session(&self, game_code: &str) -> Option<Arc<Mutex<GameSession>>> {
        self.sessions.get(game_code).cloned()
    }

    /// Exclusive access while the manager is provably the sole owner of the
    /// handle — the creation/restore window and nothing else.
    ///
    /// `None` is not an error path: it is the type system saying a handle is
    /// outstanding, so take the lock like everyone else. A sync bypass that
    /// could silently race is structurally unrepresentable.
    pub fn session_exclusive(&mut self, game_code: &str) -> Option<&mut GameSession> {
        Arc::get_mut(self.sessions.get_mut(game_code)?).map(Mutex::get_mut)
    }

    /// Observe a session without suspending. Synchronous, so a registry-level
    /// sweep can make a decision while holding the registry guard without an
    /// ordering hazard — a `try_lock` never waits and so cannot close a cycle.
    ///
    /// `None` means a transition is in flight; the caller defers rather than
    /// waits. This is also the accessor the in-crate tests use, which is what
    /// keeps `server-core` free of `.await`.
    pub fn try_session(&self, game_code: &str) -> Option<MutexGuard<'_, GameSession>> {
        self.sessions.get(game_code)?.try_lock().ok()
    }

    pub fn game_codes(&self) -> impl Iterator<Item = &String> {
        self.sessions.keys()
    }

    pub fn game_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn contains_game(&self, game_code: &str) -> bool {
        self.sessions.contains_key(game_code)
    }

    fn generate_available_game_code<F>(&self, mut generate: F) -> String
    where
        F: FnMut() -> String,
    {
        loop {
            let game_code = generate();
            if !self.sessions.contains_key(&game_code) {
                return game_code;
            }
        }
    }

    /// The registry half of the Full-mode code claim: a requested code is
    /// honored only if no live session holds it, and `None` mints a free one.
    /// Runs inside the create that inserts, under the same `&mut self` borrow
    /// (the caller's registry lock), so the check and the insert are atomic.
    fn claim_game_code<F>(
        &self,
        requested: Option<String>,
        generate: F,
    ) -> Result<String, CreateGameError>
    where
        F: FnMut() -> String,
    {
        match requested {
            Some(game_code) if self.contains_game(&game_code) => {
                Err(CreateGameError::CodeInUse { game_code })
            }
            Some(game_code) => Ok(game_code),
            None => Ok(self.generate_available_game_code(generate)),
        }
    }

    /// Create a new game session (2-player default). Returns (game_code, player_token).
    ///
    /// `deck_choice` is seat 0's provenance, forwarded verbatim to
    /// `create_game_n_players`. It is a parameter rather than a hardcoded
    /// `None` so a caller has to state that intent: a seat installed without
    /// provenance cannot be rebuilt after a restart, and seat 0 is
    /// `SeatImmutable`, so no later reseat can repair it.
    pub fn create_game(
        &mut self,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
    ) -> (String, String) {
        self.create_game_n_players(
            deck,
            deck_choice,
            String::new(),
            None,
            2,
            MatchConfig::default(),
            None,
        )
        .expect("the standard format must be supported")
    }

    /// Create a new N-player game session. Returns (game_code, player_token).
    ///
    /// `deck_choice` is the unresolved form `deck` was resolved from, recorded
    /// as seat 0's provenance so a restart can rebuild it. `None` leaves the
    /// host seat unrestorable and is only for callers with no such form.
    #[allow(clippy::too_many_arguments)]
    pub fn create_game_n_players(
        &mut self,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
        display_name: String,
        timer_seconds: Option<u32>,
        player_count: u8,
        match_config: MatchConfig,
        format_config: Option<FormatConfig>,
    ) -> Result<(String, String), String> {
        self.create_game_n_players_with_code(
            deck,
            deck_choice,
            display_name,
            timer_seconds,
            player_count,
            match_config,
            format_config,
            None,
        )
        .map_err(|e| e.to_string())
    }

    /// [`Self::create_game_n_players`], claiming `requested_code` instead of
    /// minting when it is `Some`. A code a live session already holds is
    /// refused with [`CreateGameError::CodeInUse`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_game_n_players_with_code(
        &mut self,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
        display_name: String,
        timer_seconds: Option<u32>,
        player_count: u8,
        match_config: MatchConfig,
        format_config: Option<FormatConfig>,
        requested_code: Option<String>,
    ) -> Result<(String, String), CreateGameError> {
        self.create_game_n_players_with_generator(
            deck,
            deck_choice,
            display_name,
            timer_seconds,
            player_count,
            match_config,
            format_config,
            requested_code,
            generate_game_code,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_game_n_players_with_generator<F>(
        &mut self,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
        display_name: String,
        timer_seconds: Option<u32>,
        player_count: u8,
        match_config: MatchConfig,
        format_config: Option<FormatConfig>,
        requested_code: Option<String>,
        generate: F,
    ) -> Result<(String, String), CreateGameError>
    where
        F: FnMut() -> String,
    {
        // A defaulted config is not a declaration: when the caller does not
        // specify a format, use the engine's single shared authority for
        // picking a registry-compatible default for the REQUESTED seat
        // count (also used by the WASM `initialize_game_impl` ingress, so
        // the two never drift) — see `FormatConfig::default_for_player_count`
        // for the full rationale.
        let format_config =
            format_config.unwrap_or_else(|| FormatConfig::default_for_player_count(player_count));
        format_config.validate_for_player_count(player_count)?;
        format_config.reject_unimplemented_range_of_influence()?;
        // Defense in depth alongside the two checks above: every production
        // caller of this `pub` constructor already passes a config that went
        // through `FormatConfig::deserialize` (which calls this same bound
        // via both `built_in_axes_no_looser_than_rules` and the Custom arm)
        // or through the engine's own registry builders, but this function's
        // visibility does not guarantee that — see
        // `validate_starting_life_bounds`'s own doc comment for the other
        // two callers that close this same gap.
        validate_starting_life_bounds(&format_config)?;

        let game_code = self.claim_game_code(requested_code, generate)?;
        let player_token = generate_player_token();
        let pc = player_count as usize;

        let mut player_tokens = vec![String::new(); pc];
        player_tokens[0] = player_token.clone();
        let mut connected = vec![false; pc];
        connected[0] = true;
        let mut display_names = vec![String::new(); pc];
        display_names[0] = display_name;

        let mut state = GameState::new(format_config, player_count, rand::rng().random());
        // CR 733.2a: Bo3 is inherently 2-player, but the combo-detector opt-in is
        // player-count-agnostic (infinite loops are a Commander staple), so carry
        // `loop_detection` through for any table size while resetting `match_type`.
        // `set_match_config` is the single authority that projects the opt-in onto
        // the runtime `GameState::loop_detection` gate.
        let match_config = if player_count == 2 {
            match_config
        } else {
            MatchConfig {
                loop_detection: match_config.loop_detection,
                ..MatchConfig::default()
            }
        };
        state.set_match_config(match_config);
        // Sandbox capability: the engine-level `debug_mode` gate must agree
        // with the transport-level `allow_debug_actions` flag, otherwise a
        // sandbox-permitted action would pass the server gate only to be
        // rejected inside `apply`. Every seat is permitted by default — a
        // sandbox is a shared playground, not an admin console. The host's
        // grant/revoke flow remains (for the rare "kick this seat out of
        // debug" case) but is no longer the gate for normal sandbox use.
        if state.format_config.allow_debug_actions {
            state.debug_mode = true;
            for i in 0..player_count {
                state.debug_permitted.insert(PlayerId(i));
            }
        }

        bind_interaction_session(&mut state, &game_code);

        let takeback = takeback_ledger_for(self.hosting, state.game_number);
        let mut session = GameSession {
            revived_absent_seats: BTreeSet::new(),
            announced_awaited: Vec::new(),
            game_code: game_code.clone(),
            full_runtime: None,
            state_revision: 0,
            ai_driver_fault: None,
            next_ai_driver_fault_id: 1,
            state,
            player_tokens,
            connected,
            decks: vec![None; pc],
            deck_choices: vec![None; pc],
            display_names,
            reservations: HashMap::new(),
            timer_seconds,
            hosting: self.hosting,
            game_log: Arc::clone(&self.game_log),
            player_count,
            ai_seats: HashSet::new(),
            ai_configs: HashMap::new(),
            ai_session: None,
            lobby_meta: None,
            password_protected: false,
            game_started: false,
            start_when_full: true,
            ranked: false,
            booster_pack_pool: None,
            start_events: Vec::new(),
            takeback,
            deck_pools_cache: None,
            contest: Default::default(),
            active_say_expiry_claim: None,
            next_say_expiry_claim_id: 0,
        };
        // Seat 0 is installed the way every other seat is, through the
        // per-seat setter, rather than seeded into the struct literal.
        session.set_seat_deck(0, deck, deck_choice);

        self.token_to_game
            .insert(player_token.clone(), game_code.clone());
        self.sessions
            .insert(game_code.clone(), Arc::new(Mutex::new(session)));

        info!(game = %game_code, player_count, "game session created");

        Ok((game_code, player_token))
    }

    /// Index a freshly issued player token against its game.
    ///
    /// The map half of a join: [`GameSession::join_with_reservation`] issues the
    /// token, this records it. A caller holds the session guard across both.
    pub fn index_token(&mut self, player_token: String, game_code: &str) {
        self.token_to_game
            .insert(player_token, game_code.to_string());
    }

    /// Create a game with AI opponents. Returns (game_code, player_token) for the host.
    ///
    /// The host occupies seat 0. AI players are placed in the requested seats with
    /// their decks, configs, and display names. The game starts immediately.
    ///
    /// `host_choice` is seat 0's provenance as the caller received it. Seat 0 is
    /// `SeatImmutable`, so a restart rebuilds it from this value alone.
    #[allow(clippy::too_many_arguments)]
    pub fn create_game_with_ai(
        &mut self,
        host_deck: PlayerDeckPayload,
        host_choice: DeckChoice,
        display_name: String,
        timer_seconds: Option<u32>,
        match_config: MatchConfig,
        ai_requests: Vec<AiSeatSetup>,
        card_names: Arc<[String]>,
        format_config: Option<FormatConfig>,
        db: &Arc<CardDatabase>,
    ) -> Result<(String, String), String> {
        self.create_game_with_ai_with_booster_pack_pool(
            host_deck,
            host_choice,
            display_name,
            timer_seconds,
            match_config,
            ai_requests,
            card_names,
            format_config,
            None,
            None,
            db,
        )
        .map_err(|e| e.to_string())
    }

    /// Creates and immediately starts an AI game, retaining the native Cube
    /// source privately until `start_game` can pass it to the engine.
    #[allow(clippy::too_many_arguments)]
    pub fn create_game_with_ai_with_booster_pack_pool(
        &mut self,
        host_deck: PlayerDeckPayload,
        host_choice: DeckChoice,
        display_name: String,
        timer_seconds: Option<u32>,
        match_config: MatchConfig,
        ai_requests: Vec<AiSeatSetup>,
        card_names: Arc<[String]>,
        format_config: Option<FormatConfig>,
        booster_pack_pool: Option<Vec<String>>,
        requested_code: Option<String>,
        db: &Arc<CardDatabase>,
    ) -> Result<(String, String), CreateGameError> {
        let total_players = 1 + ai_requests.len() as u8;
        let (game_code, player_token) = self.create_game_n_players_with_code(
            host_deck,
            Some(host_choice),
            display_name,
            timer_seconds,
            total_players,
            match_config,
            format_config,
            requested_code,
        )?;

        let session = self
            .session_exclusive(&game_code)
            .expect("a freshly created session has no outstanding handle");
        session.booster_pack_pool = booster_pack_pool;
        for setup in ai_requests {
            session.seat_ai(setup);
        }

        session.state.all_card_names = card_names;
        // Both arms are reachable from `CreateGameWithSettings`: a cEDH AI seat
        // with a non-cEDH deck, and a seat left deckless. Refuse the create
        // rather than panicking the connection task.
        if let Err(error) = session.start_game(db) {
            self.remove_game(&game_code);
            return Err(CreateGameError::Rejected(error.to_string()));
        }

        Ok((game_code, player_token))
    }

    /// Record a seat's disconnect against this manager's default grace period.
    ///
    /// The registry half of a disconnect; `GameSession::mark_disconnected` is
    /// the session half. Both run under one held session guard, so the presence
    /// gate the single `handle_disconnect` used to get from its registry lookup
    /// is supplied by the guard plus this call in the same critical section.
    pub fn record_disconnect(
        &mut self,
        game_code: &str,
        player: PlayerId,
        disconnected_at: Instant,
    ) {
        let default_grace = self.reconnect.grace_period;
        self.reconnect
            .record_disconnect(game_code, player, default_grace, disconnected_at);
        info!(game = %game_code, player = ?player, "player disconnected");
    }

    /// Time a seat that has not attached to its game yet, against this
    /// manager's default grace period.
    pub fn record_unattached(&mut self, game_code: &str, player: PlayerId, at: Instant) {
        let default_grace = self.reconnect.grace_period;
        self.reconnect
            .record_unattached(game_code, player, default_grace, at);
    }

    /// The grace-period half of a reconnect. `GameSession::mark_connected` and
    /// `filter_state_for_player` are the session half.
    pub fn attempt_reconnect(
        &mut self,
        game_code: &str,
        player: PlayerId,
        received_at: Instant,
    ) -> crate::reconnect::ReconnectResult {
        self.reconnect
            .attempt_reconnect(game_code, player, received_at)
    }

    /// Look up game_code by player_token.
    pub fn game_for_token(&self, token: &str) -> Option<&str> {
        self.token_to_game.get(token).map(|s| s.as_str())
    }

    /// Drop the given tokens from the token-to-game index.
    ///
    /// A seat mutation (kick, replace-with-AI, remove) invalidates the affected
    /// seats' player tokens. `GameSession::apply_seat_delta` clears the per-seat
    /// token arrays, but it cannot reach this index (which lives on the
    /// manager), so without this the invalidated tokens keep resolving to the
    /// game via [`game_for_token`] — a stale mapping that lets a kicked client's
    /// token still point at a game it is no longer part of, and that is never
    /// reclaimed. Callers pass `SeatDelta::invalidated_tokens` here right after
    /// applying the delta. Empty strings (vacant seats) are skipped, never a
    /// real index key. Mirrors the index cleanup done when a whole game is
    /// removed from the manager.
    pub fn unindex_tokens(&mut self, tokens: &[String]) {
        for token in tokens {
            self.unindex_token(token);
        }
    }

    /// Drop a game from the registry and erase everything the registry indexes
    /// under its code. Destructive and unconditional: the returned `bool` is
    /// "the map had an entry", the only question the map can answer exactly.
    /// Nothing here asks whether a handle is outstanding. A handle obtained
    /// before this call keeps working on a session nothing can reach again; its
    /// persist is refused by the row's generation/`retired = 0` guard.
    ///
    /// The two index erases are `retain` over a stored field, not a keyed
    /// `remove`, because neither map is keyed by game code alone:
    /// `token_to_game` is keyed by token and `ReconnectManager::disconnected`
    /// by `(game, seat)`. Taking the tokens from the registry's own inverse
    /// index rather than from `session.player_tokens` erases exactly the
    /// entries naming this game.
    ///
    /// Also releases this game's cached per-game log writers (issue #7978
    /// follow-up): every removal path — normal game-over cleanup, restored-
    /// terminal cleanup, and reconnect-grace expiry — funnels through here,
    /// and some of those (restored-terminal, expiry) run before any
    /// `game_session` tracing span exists, so `GameFileLayer::on_close`
    /// never fires for them. Closing here, once, covers all of them instead
    /// of requiring every removal call site to remember it.
    ///
    /// `game_log.close` stays here because the cache is the registry's, keyed
    /// by game code, and closing it needs no session. It is not a lifetime
    /// guarantee: `logging.rs`'s `GameFileLayer` holds a second `Arc` to the
    /// same cache and can re-open this entry with the next tracing event in
    /// the socket's span, exactly as it can today.
    pub fn remove_game(&mut self, game_code: &str) -> bool {
        if self.sessions.remove(game_code).is_none() {
            return false;
        }
        self.token_to_game.retain(|_, code| code != game_code);
        self.reconnect.remove_game(game_code);
        self.game_log.close(game_code);
        true
    }

    fn unindex_token(&mut self, token: &str) {
        if !token.is_empty() {
            self.token_to_game.remove(token);
        }
    }

    /// Restore a pre-built session (e.g., from disk persistence).
    /// Registers all player tokens in the token-to-game index.
    ///
    /// # Errors
    /// Refuses an exhausted journal before registering the session or any tokens.
    pub fn restore_session(&mut self, mut session: GameSession) -> Result<(), String> {
        // Deployment shape is a property of THIS process, never of the
        // persisted blob. Re-stamped here, never deserialized. This is the
        // sole entry for a restored session into a manager (`sessions.insert`
        // has exactly two call sites: create, and this one).
        session.set_hosting(self.hosting);
        session.game_log = Arc::clone(&self.game_log);
        // The stamp above only stops the blob from driving a future
        // *derivation*. `debug_mode` / `debug_permitted` are serialized state
        // and arrive already set, so a sidecar's capability would otherwise
        // walk straight into a shared server. Order matters: this reads the
        // `hosting` just stamped.
        session.revoke_unentitled_debug_capability();
        // A contest's clock epoch did not survive the restart.
        session.cancel_contest_after_restore()?;
        let game_code = session.game_code.clone();
        for token in &session.player_tokens {
            if !token.is_empty() {
                self.token_to_game.insert(token.clone(), game_code.clone());
            }
        }
        self.sessions
            .insert(game_code, Arc::new(Mutex::new(session)));
        Ok(())
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

pub fn generate_game_code() -> String {
    let mut rng = rand::rng();
    let chars: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
    (0..6)
        .map(|_| chars[rng.random_range(0..chars.len())])
        .collect()
}

pub fn generate_player_token() -> String {
    let mut rng = rand::rng();
    (0..32)
        .map(|_| format!("{:x}", rng.random_range(0u8..16)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::object_reads::Reader;
    use engine::types::game_state::CounterRemovalResponse;
    use std::collections::{BTreeMap, BTreeSet};

    use engine::ai_support::legal_actions_for_viewer;
    use engine::database::card_db::CardDatabase;
    use engine::game::deck_loading::DeckEntry;
    use engine::game::engine::apply;
    use engine::game::interaction::derive_viewer_interaction;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::game::zones::{add_to_zone, remove_from_zone};
    use engine::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetRef};
    use engine::types::actions::{
        DebugCardCreationKind, MulliganChoice, PrecastCopyShortcutResponse,
        ResolveAllConsentDecision, ResolveAllScope,
    };
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::counter::CounterType;
    use engine::types::format::ChallengeDeck;
    use engine::types::game_state::{
        AutoPassMode, CastPaymentMode, PersistedGameState, StackEntry, StackEntryKind,
        StackResolutionAutoPassOverlay, StackResolutionBudget, StackResolutionEntryFence,
        StackResolutionPolicy, StackResolutionSession, WaitingFor,
    };
    use engine::types::interaction::{
        InteractionAvailability, InteractionChoiceId, InteractionReasonCode, InteractionResponse,
        InteractionSlotKind, MAX_INTERACTION_LIST_LEN,
    };
    use engine::types::mana::ManaCost;
    use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
    use engine::types::zones::Zone;
    use seat_reducer::types::SeatMutation;

    /// The two production statements a join is now made of: the session issues
    /// the token, the registry indexes it. Every test that used to call the
    /// one-statement `SessionManager::join_game` goes through here, so the
    /// pair cannot drift from what the transport does.
    fn join_game(
        mgr: &mut SessionManager,
        game_code: &str,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
    ) -> Result<(String, GameState), String> {
        join_game_with_name(mgr, game_code, deck, deck_choice, String::new())
    }

    fn join_game_with_name(
        mgr: &mut SessionManager,
        game_code: &str,
        deck: PlayerDeckPayload,
        deck_choice: Option<DeckChoice>,
        display_name: String,
    ) -> Result<(String, GameState), String> {
        let (player_token, filtered) = {
            let mut session = mgr
                .try_session(game_code)
                .ok_or_else(|| game_not_found(game_code))?;
            session.join_with_reservation(deck, deck_choice, display_name, None)?
        };
        mgr.index_token(player_token.clone(), game_code);
        Ok((player_token, filtered))
    }

    /// Session half then registry half, the pair `handle_disconnect` used to
    /// be. An absent game is a no-op, as it was.
    fn handle_disconnect(mgr: &mut SessionManager, game_code: &str, player: PlayerId) {
        {
            let Some(mut session) = mgr.try_session(game_code) else {
                return;
            };
            session.mark_disconnected(player);
        }
        mgr.record_disconnect(game_code, player, std::time::Instant::now());
    }

    /// The pair `handle_reconnect` used to be: the session resolves the token,
    /// the registry decides the grace period, the session records the result.
    fn handle_reconnect(
        mgr: &mut SessionManager,
        game_code: &str,
        player_token: &str,
    ) -> Result<GameState, String> {
        let player = {
            let session = mgr
                .try_session(game_code)
                .ok_or_else(|| game_not_found(game_code))?;
            session
                .player_for_token(player_token)
                .ok_or_else(|| "Invalid player token".to_string())?
        };
        let outcome = mgr.attempt_reconnect(game_code, player, std::time::Instant::now());
        let mut session = mgr
            .try_session(game_code)
            .ok_or_else(|| game_not_found(game_code))?;
        match outcome {
            // `NotFound` means the player was never marked disconnected, which
            // has always been allowed to reconnect anyway.
            crate::reconnect::ReconnectResult::Ok { .. }
            | crate::reconnect::ReconnectResult::NotFound => {
                session.mark_connected(player);
                Ok(filter_state_for_player(&session.state, player))
            }
            crate::reconnect::ReconnectResult::Expired => {
                Err("Reconnect grace period expired".to_string())
            }
        }
    }

    fn make_deck() -> PlayerDeckPayload {
        PlayerDeckPayload {
            main_deck: vec![DeckEntry {
                card: CardFace {
                    name: "Forest".to_string(),
                    mana_cost: ManaCost::NoCost,
                    card_type: CardType {
                        supertypes: vec![],
                        core_types: vec![engine::types::card_type::CoreType::Land],
                        subtypes: vec!["Forest".to_string()],
                    },
                    power: None,
                    toughness: None,
                    loyalty: None,
                    defense: None,
                    oracle_text: None,
                    non_ability_text: None,
                    flavor_name: None,
                    keywords: vec![],
                    abilities: vec![],
                    triggers: vec![],
                    static_abilities: vec![],
                    replacements: vec![],
                    cleave_variant: None,
                    color_override: None,
                    color_identity: vec![],
                    scryfall_oracle_id: None,
                    modal: None,
                    additional_cost: None,
                    strive_cost: None,
                    casting_restrictions: vec![],
                    casting_options: vec![],
                    solve_condition: None,
                    parse_warnings: vec![],
                    brawl_commander: false,
                    is_commander: false,
                    is_oathbreaker: false,
                    deck_copy_limit: None,
                    deck_size_override: None,
                    pregame_color_choice: None,
                    metadata: Default::default(),
                    rarities: Default::default(),
                    attraction_lights: vec![],
                },
                count: 10,
            }],
            sideboard: Vec::new(),
            commander: Vec::new(),
            ..Default::default()
        }
    }

    /// An AI seat whose recorded choice re-resolves to the payload it is
    /// installed with, so a test that round-trips it gets the same cards.
    fn ai_setup(
        seat_index: u8,
        difficulty: AiDifficulty,
        resolved: PlayerDeckPayload,
    ) -> AiSeatSetup {
        AiSeatSetup {
            seat_index,
            difficulty,
            choice: DeckChoice::DeckList(Box::new(crate::deck_resolve::deck_data_from_payload(
                &CardDatabase::default(),
                &resolved,
            ))),
            resolved,
        }
    }

    #[test]
    fn create_game_returns_code_and_token() {
        let mut mgr = SessionManager::new();
        let (code, token) = mgr.create_game(make_deck(), None);
        assert_eq!(code.len(), 6);
        assert_eq!(token.len(), 32);
    }

    #[test]
    fn awaited_seats_are_none_once_the_game_is_over() {
        let mut manager = SessionManager::new();
        let (game_code, _) = manager.create_game(make_deck(), None);
        manager.record_disconnect(&game_code, PlayerId(0), Instant::now());
        let mut session = manager.try_session(&game_code).unwrap();
        session.mark_disconnected(PlayerId(0));
        assert_eq!(
            session.awaited_seats(&manager.reconnect).len(),
            1,
            "reach guard: an absent player is awaited"
        );
        session.state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(1)),
        };
        assert!(session.awaited_seats(&manager.reconnect).is_empty());
    }

    #[test]
    fn full_persist_snapshot_roundtrips_exact_generation_and_revision() {
        let mut manager = SessionManager::new();
        let (game_code, _) = manager.create_game(make_deck(), None);
        let persisted = manager.try_session(&game_code).unwrap().to_persisted();
        let snapshot = FullPersistSnapshot {
            key: FullSessionKey {
                game_code,
                generation: 7,
            },
            mutation_revision: 11,
            activation_epoch: Some(3),
            persisted,
            deck_pools_json: "[]".into(),
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        let restored: FullPersistSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.key, snapshot.key);
        assert_eq!(restored.mutation_revision, 11);
        assert_eq!(restored.activation_epoch, Some(3));
    }

    #[test]
    fn a_pregame_room_issues_no_seat_while_its_host_is_away() {
        let mut mgr = SessionManager::new();
        let (code, _host) = mgr.create_game(make_deck(), None);
        let held = mgr
            .try_session(&code)
            .unwrap()
            .reserve_seat("G".to_string())
            .expect("reserve while the host is present");
        let mut session = mgr.try_session(&code).unwrap();
        session.mark_disconnected(PlayerId(0));
        let tokens_before = session.player_tokens.clone();

        assert_eq!(
            session.reserve_seat("H".to_string()).err().as_deref(),
            Some(HOST_AWAY_REFUSAL)
        );
        assert_eq!(
            session
                .join_with_reservation(make_deck(), None, String::new(), Some(held.token.clone()))
                .err()
                .as_deref(),
            Some(HOST_AWAY_REFUSAL)
        );
        assert_eq!(session.reservations.len(), 1);
        assert!(session.reservations.contains_key(&held.token));
        assert_eq!(session.player_tokens, tokens_before);

        session.mark_connected(PlayerId(0));
        session
            .join_with_reservation(make_deck(), None, String::new(), Some(held.token))
            .expect("the held reservation is honoured once the host returns");
    }

    #[test]
    fn a_started_game_is_not_refused_as_host_away() {
        let mut mgr = SessionManager::new();
        let (code, _host) = mgr.create_game(make_deck(), None);
        let mut session = mgr.try_session(&code).unwrap();
        session.mark_disconnected(PlayerId(0));
        session.game_started = true;
        assert_eq!(
            session.reserve_seat("G".to_string()).err().as_deref(),
            Some("Game has already started")
        );
    }

    #[test]
    fn create_then_join_works() {
        let mut mgr = SessionManager::new();
        let (code, _token1) = mgr.create_game(make_deck(), None);
        let result = join_game(&mut mgr, &code, make_deck(), None);
        assert!(result.is_ok());
        let (token2, _state) = result.unwrap();
        assert_eq!(token2.len(), 32);
    }

    #[test]
    fn native_session_delivers_assigned_basic_art_on_play_and_reconnect() {
        use engine::types::actions::MulliganChoice;
        use engine::types::card_type::{CoreType, Supertype};
        use engine::types::{phase::Phase, zones::Zone};
        use serde_json::{json, to_value};

        let mut face = make_deck().main_deck.remove(0).card;
        face.card_type.supertypes = vec![Supertype::Basic];
        assert!(face.card_type.core_types.contains(&CoreType::Land));
        face.scryfall_oracle_id = Some("b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6".into());
        let mut forest = to_value(face).unwrap();
        forest["legalities"] = json!({"standard": "legal"});
        let db =
            Arc::new(CardDatabase::from_json_str(&json!({"forest": forest}).to_string()).unwrap());
        let (mut manager, code) = seated_room(&db, &name_deck("Forest", 60));

        let (guest_token, id, card_id, expected) = {
            let mut session = manager.try_session(&code).unwrap();
            session.start_game(&db).expect("both decks start");
            let tokens = session.player_tokens.clone();
            let WaitingFor::ChooseStartingPlayer { player, .. } = session.state.waiting_for else {
                panic!("expected starting-player choice");
            };
            session
                .handle_action(
                    &tokens[usize::from(player.0)],
                    GameAction::ChooseStartingPlayer {
                        player: PlayerId(0),
                    },
                )
                .unwrap();
            assert!(matches!(
                session.state.waiting_for,
                WaitingFor::MulliganDecision { .. }
            ));
            let id = *session.state.players[0].hand.front().expect("opening hand");
            let key = id.0.to_string();
            let card_id = session.state.objects[&id].card_id;
            let owner = to_value(filter_state_for_player(&session.state, PlayerId(0))).unwrap();
            let guest = to_value(filter_state_for_player(&session.state, PlayerId(1))).unwrap();
            let private = &guest["objects"][&key];
            assert!(private.is_object());
            assert_eq!(owner["objects"][&key]["name"], "Forest");
            assert_eq!(owner["objects"][&key]["card_id"], card_id.0);
            let printing = &owner["objects"][&key]["printing"];
            let collector = printing["collector_number"]
                .as_str()
                .expect("assigned collector");
            assert!(matches!(collector, "272" | "273"));
            let expected = json!({
                "set_code": "m21", "collector_number": collector, "automatic_art_catalog_version": 1
            });
            for field in ["printing", "base_printing"] {
                assert_eq!(owner["objects"][&key][field], expected);
                assert!(private.get(field).is_none());
            }
            for token in &tokens {
                session
                    .handle_action(
                        token,
                        GameAction::MulliganDecision {
                            choice: MulliganChoice::Keep,
                        },
                    )
                    .unwrap();
            }
            for _ in 0..8 {
                if session.state.phase == Phase::PreCombatMain {
                    break;
                }
                let WaitingFor::Priority { player } = session.state.waiting_for else {
                    panic!("expected priority on the way to main phase");
                };
                session
                    .handle_action(&tokens[usize::from(player.0)], GameAction::PassPriority)
                    .unwrap();
            }
            let (broadcast, ..) = session
                .handle_action(
                    &tokens[0],
                    GameAction::PlayLand {
                        object_id: id,
                        card_id,
                    },
                )
                .expect("host plays the stamped land");
            assert_eq!(broadcast.objects[&id].zone, Zone::Battlefield);
            for seat in [PlayerId(0), PlayerId(1)] {
                let wire = to_value(filter_state_for_player(&broadcast, seat)).unwrap();
                let public = &wire["objects"][&key];
                assert_eq!(public["name"], "Forest");
                assert_eq!(public["card_id"], card_id.0);
                for field in ["printing", "base_printing"] {
                    assert_eq!(public[field], expected);
                }
            }
            session.mark_disconnected(PlayerId(1));
            (tokens[1].clone(), id, card_id, expected)
        };
        manager.record_disconnect(&code, PlayerId(1), std::time::Instant::now());
        let restored = handle_reconnect(&mut manager, &code, &guest_token).expect("guest rejoins");
        assert_eq!(restored.objects[&id].zone, Zone::Battlefield);
        let wire = to_value(restored).unwrap();
        let public = &wire["objects"][id.0.to_string()];
        assert_eq!(public["name"], "Forest");
        assert_eq!(public["card_id"], card_id.0);
        for field in ["printing", "base_printing"] {
            assert_eq!(public[field], expected);
        }
    }

    #[test]
    fn native_session_serializes_marked_art_only_for_disclosed_faces() {
        use engine::game::zones::create_object;
        use engine::types::{display_only::DisplayOnly, identifiers::CardId, zones::Zone};

        let mut mgr = SessionManager::new();
        let (code, host_token) = mgr.create_game(make_deck(), None);
        let (guest_token, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let marked = serde_json::json!({
            "set_code":"m21","collector_number":"272","automatic_art_catalog_version":1
        });
        let [public, hand, foretold] = {
            let mut session = mgr.try_session(&code).unwrap();
            [Zone::Battlefield, Zone::Hand, Zone::Exile].map(|zone| {
                let id = create_object(
                    &mut session.state,
                    CardId(271),
                    PlayerId(0),
                    "Forest".into(),
                    zone,
                );
                let object = session.state.objects.get_mut(&id).unwrap();
                if zone == Zone::Exile {
                    object.face_down = true;
                    object.foretold = true;
                }
                let printing = serde_json::from_value(marked.clone()).unwrap();
                object.printing = DisplayOnly::new(Some(std::sync::Arc::new(printing)));
                object.base_printing = object.printing.clone();
                id
            })
        };
        for (token, sees_hand) in [(&host_token, true), (&guest_token, false)] {
            let state = handle_reconnect(&mut mgr, &code, token).unwrap();
            let wire = serde_json::to_value(state).unwrap();
            for carrier in ["printing", "base_printing"] {
                assert_eq!(wire["objects"][public.0.to_string()][carrier], marked);
                for id in [hand, foretold] {
                    let private = &wire["objects"][id.0.to_string()];
                    assert!(private.is_object());
                    if sees_hand {
                        assert_eq!(private[carrier], marked);
                    } else {
                        assert!(private.get(carrier).is_none());
                    }
                }
            }
        }
    }

    /// `GameState::new` leaves `interaction_session_id` as `None`, and while it is
    /// unset every `derive_viewer_interaction` call returns `AuthorityUnbound` with
    /// zero opportunities. Nothing self-heals it: `ensure_interaction_authority`
    /// only maintains slots for an already-bound session.
    #[test]
    fn created_session_binds_interaction_authority() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);

        assert_eq!(
            mgr.try_session(&code).unwrap().state.interaction_session_id,
            Some(InteractionSessionId(code.clone())),
            "a created session must carry interaction authority"
        );
    }

    /// The behavioural half: authority actually reaches `derive_viewer_interaction`.
    ///
    /// Guarded against vacuity in-test. `derive_viewer_interaction` checks terminal
    /// and `can_submit` *before* the authority check, so a state that never reaches
    /// the third guard would pass this trivially. Clearing the binding on a copy and
    /// asserting the unbound verdict *does* appear proves the assertion discriminates.
    #[test]
    fn bound_session_does_not_report_authority_unbound() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        join_game(&mut mgr, &code, make_deck(), None).expect("second seat joins");

        let state = mgr.try_session(&code).unwrap().state.clone();
        let filtered = filter_state_for_player(&state, PlayerId(0));

        let unbound_reason = InteractionAvailability::Unsupported {
            reason: InteractionReasonCode::AuthorityUnbound,
        };

        let bound = derive_viewer_interaction(&state, &filtered, PlayerId(0));
        assert_ne!(
            bound.availability, unbound_reason,
            "a bound session must not report AuthorityUnbound"
        );

        // Clearing the slots alongside the session is not cosmetic: the engine
        // asserts that an unbound state holds no slots
        // (`debug_assert_interaction_consistency`), and clearing them is exactly
        // what the unbound production path did before this fix
        // (`ensure_interaction_authority`). Dropping only the session id builds a
        // state the engine considers impossible.
        let mut stripped = state.clone();
        stripped.interaction_session_id = None;
        stripped.active_interaction_slots.clear();
        let unbound = derive_viewer_interaction(&stripped, &filtered, PlayerId(0));
        assert_eq!(
            unbound.availability, unbound_reason,
            "probe is vacuous: this state does not reach the authority check at all, \
             so the assertion above proves nothing"
        );
    }

    /// A restored blob must be re-bound, not trusted. Mirrors how `restore_session`
    /// re-stamps `hosting` and revokes an unentitled debug capability.
    ///
    /// The blob is deliberately poisoned with a foreign session id first. Without
    /// that step the test would be vacuous: `interaction_session_id` is an ordinary
    /// serialized field, so a snapshot of an already-bound session round-trips its
    /// id and the assertion would hold whether or not `from_persisted` re-binds.
    #[test]
    fn restored_session_rebinds_interaction_authority() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        mgr.try_session(&code).unwrap().state.interaction_session_id =
            Some(InteractionSessionId("some-other-game".to_string()));
        let persisted = mgr.try_session(&code).unwrap().to_persisted();

        let db = Arc::new(CardDatabase::default());
        let restored = GameSession::from_persisted(persisted, &db, &ComboTable::default())
            .expect("supported persisted format config");

        assert_eq!(
            restored.state.interaction_session_id,
            Some(InteractionSessionId(code)),
            "the restored session's authority must come from the game code, not \
             from whatever id the persisted blob happened to carry"
        );
    }

    /// `from_persisted` is the one call site checked against a PERSISTED
    /// `player_count` rather than one just supplied on an inbound request
    /// (see `FormatConfig::validate_for_player_count`'s own doc comment),
    /// which makes its rejection irreversible: a session already saved with
    /// a `player_count` outside its format's registry range can never be
    /// restored again. `create_game` builds a Standard (registry range 2-2)
    /// session; the persisted blob's own `player_count` field (what
    /// `from_persisted` actually validates, independent of
    /// `state.players.len()`) is mutated to 5 here to land squarely outside
    /// that range.
    #[test]
    fn from_persisted_rejects_a_persisted_player_count_outside_the_format_registry_range() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let mut persisted = mgr.try_session(&code).unwrap().to_persisted();
        persisted.player_count = 5;

        let error = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .err()
        .expect("a persisted player_count outside the format's registry range must be rejected");
        assert!(error.contains("player_count"));
    }

    #[test]
    fn persisted_session_with_limited_range_restores() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let mut persisted = mgr.try_session(&code).unwrap().to_persisted();
        let mut state = persisted
            .state
            .into_game_state()
            .expect("test snapshot satisfies the checked restore contract");
        state.format_config.range_of_influence =
            Some(Box::new(engine::types::format::RangeOfInfluenceConfig {
                default_range: 0,
                player_overrides: std::collections::BTreeMap::new(),
            }));
        persisted.state = PersistedGameState::capture(state);

        let restored = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .expect("a supported limited-range session restores");
        assert_eq!(
            restored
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
    fn player_slot_info_omits_team_metadata_for_individual_formats() {
        for format in [FormatConfig::standard(), FormatConfig::commander()] {
            let mut mgr = SessionManager::new();
            let (code, _) = mgr
                .create_game_n_players(
                    make_deck(),
                    None,
                    "Host".to_string(),
                    None,
                    2,
                    MatchConfig::default(),
                    Some(format),
                )
                .expect("supported format config");

            let slots = mgr.try_session(&code).unwrap().player_slot_info();
            assert_eq!(slots.len(), 2);
            assert!(slots.iter().all(|slot| slot.team_info.is_none()));

            let json = serde_json::to_value(&slots[0]).unwrap();
            assert!(json.get("teamInfo").is_none());
        }
    }

    #[test]
    fn player_slot_info_includes_two_headed_giant_team_metadata() {
        let mut mgr = SessionManager::new();
        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                Some(FormatConfig::two_headed_giant()),
            )
            .expect("supported format config");

        let slots = mgr.try_session(&code).unwrap().player_slot_info();
        let team_indices: Vec<u8> = slots
            .iter()
            .map(|slot| slot.team_info.unwrap().team_index)
            .collect();
        let positions: Vec<u8> = slots
            .iter()
            .map(|slot| slot.team_info.unwrap().position_in_team)
            .collect();

        assert_eq!(team_indices, vec![0, 0, 1, 1]);
        assert_eq!(positions, vec![0, 1, 0, 1]);
    }

    #[test]
    fn create_game_opens_supported_limited_range() {
        let mut mgr = SessionManager::new();
        let mut format_config = FormatConfig::standard();
        format_config.range_of_influence =
            Some(Box::new(engine::types::format::RangeOfInfluenceConfig {
                default_range: 0,
                player_overrides: std::collections::BTreeMap::new(),
            }));

        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                Some(format_config),
            )
            .expect("range 0 with 2 players opens now that range is implemented");
        assert!(!code.is_empty());
        assert!(mgr.game_count() == 1);

        // Negative: range 2 exceeds max_radius 1 for 2 players.
        let mut too_far = FormatConfig::standard();
        too_far.range_of_influence =
            Some(Box::new(engine::types::format::RangeOfInfluenceConfig {
                default_range: 2,
                player_overrides: std::collections::BTreeMap::new(),
            }));
        assert!(mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                Some(too_far),
            )
            .expect_err("range 2 with 2 players exceeds max_radius 1")
            .contains("at most"));
        assert!(mgr.game_count() == 1);
    }

    /// Phase 1d production seam: `create_game_n_players` is the only inbound
    /// gate `format_config.validate_for_player_count` runs behind on the
    /// native session-creation path — a deleted `?` here would let a
    /// `player_count` outside the format's own registry range through to
    /// `GameState::new`, which seats exactly that many players regardless of
    /// format legality. Standard's registry range is 2..=2, so 3 seats must
    /// be rejected.
    #[test]
    fn create_game_rejects_player_count_outside_format_registry_range() {
        let mut mgr = SessionManager::new();

        let err = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(FormatConfig::standard()),
            )
            .expect_err("Standard's registry range (2..=2) must reject a 3-seat session");
        assert!(err.contains("player_count"));
        assert!(mgr.game_count() == 0);
    }

    /// A defaulted config is not a declaration: an undeclared `format_config`
    /// above two seats must not silently keep Standard (registry range
    /// 2..=2), which `validate_for_player_count` would then refuse. Asserts
    /// on the resulting format, not just on success — a regression that
    /// defaults to Standard regardless of seat count would still succeed for
    /// `player_count <= 2` elsewhere, so this must check which format was
    /// actually chosen.
    #[test]
    fn create_game_defaults_undeclared_config_to_a_seat_compatible_format() {
        let mut mgr = SessionManager::new();

        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                None,
            )
            .expect("an undeclared config at 4 seats must resolve to a format that admits them");

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.format_config.format,
            engine::types::format::GameFormat::FreeForAll,
            "4 seats exceed Standard's registry range (2..=2); the default must be a format \
             whose own range admits 4, not a struct-literal widening of Standard"
        );
        assert_eq!(session.state.players.len(), 4);
    }

    /// Companion to the above: an undeclared config at 2 seats must keep
    /// today's Standard default rather than jumping to Free-for-All
    /// unconditionally.
    #[test]
    fn create_game_defaults_undeclared_config_to_standard_at_two_seats() {
        let mut mgr = SessionManager::new();

        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                None,
            )
            .expect("an undeclared config at 2 seats must resolve to Standard");

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.format_config.format,
            engine::types::format::GameFormat::Standard,
        );
    }

    /// The property that makes the seat-compatible default correct rather
    /// than merely convenient: a session created undeclared at 4 seats must
    /// survive a `to_persisted` -> `from_persisted` round-trip. A defaulted
    /// Standard config (registry range 2..=2) would fail exactly here, since
    /// `from_persisted`'s rejection of an out-of-range persisted
    /// `player_count` is irreversible (see
    /// `from_persisted_rejects_a_persisted_player_count_outside_the_format_registry_range`).
    #[test]
    fn undeclared_config_session_at_four_seats_survives_persist_round_trip() {
        let mut mgr = SessionManager::new();
        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                None,
            )
            .expect("an undeclared config at 4 seats must resolve to a format that admits them");

        let persisted = mgr.try_session(&code).unwrap().to_persisted();
        let restored = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .expect(
            "a session created undeclared at 4 seats must restore cleanly: its resolved \
                 format's own registry range already admits 4 players",
        );
        assert_eq!(
            restored.state.format_config.format,
            engine::types::format::GameFormat::FreeForAll
        );
        assert_eq!(restored.state.players.len(), 4);
    }

    /// Round-6 finding: `create_game_n_players` is `pub` and validated seat
    /// count and range-of-influence but not `starting_life`, so a caller that
    /// builds its own `FormatConfig` (rather than deserializing one) could
    /// seat a game whose life total loses every seat at the very first
    /// state-based-action check (CR 704.5a). All three config-supplying
    /// production callers today happen to pass a deserialized or
    /// registry-built config, but this function's own visibility does not
    /// guarantee that.
    #[test]
    fn create_game_rejects_starting_life_outside_bounds() {
        let mut mgr = SessionManager::new();
        let mut format_config = FormatConfig::standard();
        format_config.starting_life = 0;

        let err = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                Some(format_config),
            )
            .expect_err("0 starting life loses every seat at the first SBA check (CR 704.5a)");
        assert!(err.contains("starting_life"));
        assert!(mgr.game_count() == 0);
    }

    /// CR 103.4: each player begins with a starting life total of 20, and some
    /// variant games use a different one — so a host-configured `starting_life`
    /// is the authority, not the format's default.
    ///
    /// This is the server-side half of the desktop (Tauri) solo/host route: the
    /// native engine is this phase-server running as a sidecar, and the client
    /// hands it the edited `FormatConfig` in `CreateGameWithSettings`. Dropping
    /// it here would silently seat every player at the format default.
    ///
    /// REVERT-FAIL: make `create_game_n_players` ignore its `format_config`
    /// argument (or re-derive one from `format_config.format`) ⇒ life is 40.
    #[test]
    fn create_game_honors_a_configured_starting_life() {
        let mut mgr = SessionManager::new();
        let mut format_config = FormatConfig::commander();
        format_config.starting_life = 25;

        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                Some(format_config),
            )
            .expect("a custom starting life is a supported configuration");

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(session.state.format_config.starting_life, 25);
        for player in &session.state.players {
            assert_eq!(
                player.life, 25,
                "every seat must start on the configured life total, not Commander's 40"
            );
        }

        // The between-games rebuild re-reads the session's own format config, so
        // game 2 of a match must not silently revert to the format default.
        drop(session);
        mgr.try_session(&code).unwrap().rebuild_pregame_state(2);
        for player in &mgr.try_session(&code).unwrap().state.players {
            assert_eq!(
                player.life, 25,
                "the rebuild must preserve the configured life total"
            );
        }
    }

    /// CR 733.2a (#4603 opt-in, Best-of-N): the combo-detector opt-in lives on the
    /// immutable `MatchConfig` and is projected onto `GameState::loop_detection` by
    /// `set_match_config` at BOTH game creation AND the between-games rebuild, so a Bo3
    /// match keeps a consistent detector across every game. No mid-game action can flip
    /// it (removed as the security fix) — the config is the sole provenance.
    ///
    /// REVERT-FAIL: change either provenance site (create_game_n_players or
    /// rebuild_pregame_state) back to a raw `state.match_config = …` assignment that
    /// drops the `loop_detection` projection ⇒ the corresponding assertion flips. The config
    /// is a legacy `On` save, which loads as `Interactive`.
    #[test]
    fn loop_detection_config_persists_across_bo3_rebuild() {
        use engine::types::game_state::LoopDetectionMode;

        let config: MatchConfig =
            serde_json::from_str(r#"{"match_type":"Bo3","loop_detection":{"type":"On"}}"#)
                .expect("a legacy On config must still load");
        let mut mgr = SessionManager::new();
        let (code, _) = mgr
            .create_game_n_players(make_deck(), None, "Host".to_string(), None, 2, config, None)
            .expect("supported format config");

        // Game 1: the creation site projects the opt-in onto the runtime flag.
        assert_eq!(
            mgr.try_session(&code).unwrap().state.loop_detection,
            LoopDetectionMode::Interactive,
            "the MatchConfig opt-in must enable the detector at game-1 creation"
        );

        // Between-games rebuild (game 2): the immutable config is re-read, so the
        // detector stays consistent across the whole Bo3 match.
        mgr.try_session(&code).unwrap().rebuild_pregame_state(2);
        let state = &mgr.try_session(&code).unwrap().state;
        assert_eq!(
            state.loop_detection,
            LoopDetectionMode::Interactive,
            "the Bo3 between-games rebuild must re-derive the detector from the immutable MatchConfig"
        );
        assert_eq!(
            serde_json::to_value(state.match_config).unwrap()["loop_detection"]["type"],
            "Interactive"
        );
    }

    #[test]
    fn join_nonexistent_game_fails() {
        let mut mgr = SessionManager::new();
        let result = join_game(&mut mgr, "NOPE00", make_deck(), None);
        assert!(result.is_err());
    }

    #[test]
    fn join_full_game_fails() {
        let mut mgr = SessionManager::new();
        let (code, _) = mgr.create_game(make_deck(), None);
        let _ = join_game(&mut mgr, &code, make_deck(), None);
        let result = join_game(&mut mgr, &code, make_deck(), None);
        assert!(result.is_err());
    }

    #[test]
    fn unindex_tokens_removes_only_named_tokens() {
        let mut mgr = SessionManager::new();
        let (code, token1) = mgr.create_game(make_deck(), None);
        let (token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        assert_eq!(mgr.game_for_token(&token1), Some(code.as_str()));
        assert_eq!(mgr.game_for_token(&token2), Some(code.as_str()));

        // Simulate a seat mutation invalidating player 2's token (kick / replace
        // / remove). An empty entry (vacant seat) in the list is ignored.
        mgr.unindex_tokens(&[token2.clone(), String::new()]);

        // The invalidated token no longer resolves; the surviving seat is intact.
        assert_eq!(mgr.game_for_token(&token2), None);
        assert_eq!(mgr.game_for_token(&token1), Some(code.as_str()));
    }

    #[test]
    fn seat_mutation_unindexes_invalidated_human_token() {
        struct UnusedResolver;

        impl seat_reducer::types::DeckResolver for UnusedResolver {
            fn resolve(
                &self,
                _choice: &DeckChoice,
            ) -> Result<engine::game::deck_loading::PlayerDeckList, String> {
                panic!("human seat removal must not resolve a deck")
            }
        }

        let mut mgr = SessionManager::new();
        let (code, token1) = mgr.create_game(make_deck(), None);
        let (token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let db = Arc::new(engine::database::CardDatabase::default());
        let resolver = UnusedResolver;
        let ctx = seat_reducer::types::ReducerCtx {
            platform: Platform::Native,
            deck_resolver: &resolver,
        };

        let mut seat_state = mgr.try_session(&code).unwrap().seat_state();
        let delta = seat_reducer::apply(
            &mut seat_state,
            SeatMutation::SetKind {
                seat_index: 1,
                expected_kind: None,
                kind: SeatKind::WaitingHuman,
            },
            &ctx,
        )
        .unwrap();
        mgr.try_session(&code).unwrap().apply_seat_delta(
            seat_state,
            &delta,
            &db,
            &ComboTable::default(),
        );
        mgr.unindex_tokens(&delta.invalidated_tokens);

        assert_eq!(delta.invalidated_tokens, vec![token2.clone()]);
        assert_eq!(mgr.game_for_token(&token2), None);
        assert_eq!(mgr.game_for_token(&token1), Some(code.as_str()));
    }

    /// Two seats of the removed game and one seat of a second game: the second
    /// seat is what discriminates an erase that stops at the first match, the
    /// second game what discriminates a whole-map `clear`.
    #[test]
    fn remove_game_clears_token_index_and_reconnect_entries() {
        let mut mgr = SessionManager::new();
        let (code, token1) = mgr.create_game(make_deck(), None);
        let (token2, _state) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (other_code, other_token) = mgr.create_game(make_deck(), None);

        mgr.record_disconnect(&code, PlayerId(0), std::time::Instant::now());
        mgr.record_disconnect(&code, PlayerId(1), std::time::Instant::now());
        mgr.record_disconnect(&other_code, PlayerId(0), std::time::Instant::now());

        // While the game exists, both players' tokens resolve to it and both
        // seats hold a disconnect record.
        assert_eq!(mgr.game_for_token(&token1), Some(code.as_str()));
        assert_eq!(mgr.game_for_token(&token2), Some(code.as_str()));
        assert!(mgr.reconnect.is_disconnected(&code, PlayerId(0)));
        assert!(mgr.reconnect.is_disconnected(&code, PlayerId(1)));

        assert!(mgr.remove_game(&code));

        // After removal, the session, both token-index entries and both
        // per-seat reconnect entries are gone — no orphaned mappings linger.
        assert!(!mgr.contains_game(&code));
        assert_eq!(mgr.game_for_token(&token1), None);
        assert_eq!(mgr.game_for_token(&token2), None);
        assert!(!mgr.reconnect.is_disconnected(&code, PlayerId(0)));
        assert!(!mgr.reconnect.is_disconnected(&code, PlayerId(1)));

        // The untouched second game keeps everything the erase must not reach.
        assert!(mgr.contains_game(&other_code));
        assert_eq!(mgr.game_for_token(&other_token), Some(other_code.as_str()));
        assert!(mgr.reconnect.is_disconnected(&other_code, PlayerId(0)));
    }

    #[test]
    fn remove_nonexistent_game_reports_no_entry() {
        let mut mgr = SessionManager::new();
        assert!(!mgr.remove_game("NOPE00"));
    }

    /// The creation-window bypass answers `Some` only while the manager is the
    /// sole owner; the `None` leg is the direction production must never reach.
    #[test]
    fn session_exclusive_refuses_while_a_handle_is_outstanding() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);

        assert!(mgr.session_exclusive(&code).is_some());

        let handle = mgr.session(&code).expect("the game exists");
        assert!(mgr.session_exclusive(&code).is_none());
        drop(handle);
        assert!(mgr.session_exclusive(&code).is_some());
    }

    #[test]
    fn try_session_is_none_while_contended_and_some_when_idle() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);

        assert!(mgr.try_session(&code).is_some());
        assert!(mgr.try_session("NOPE00").is_none());

        let handle = mgr.session(&code).expect("the game exists");
        let held = handle.try_lock().expect("uncontended");
        assert!(mgr.try_session(&code).is_none());
        drop(held);
        assert!(mgr.try_session(&code).is_some());
    }

    /// One game's held guard does not exclude another game, which is the whole
    /// point of the retype.
    #[test]
    fn two_games_lock_independently() {
        let mut mgr = SessionManager::new();
        let (code_a, _) = mgr.create_game(make_deck(), None);
        let (code_b, _) = mgr.create_game(make_deck(), None);

        let handle_a = mgr.session(&code_a).expect("game a exists");
        let held_a = handle_a.try_lock().expect("uncontended");
        assert!(mgr.try_session(&code_b).is_some());
        assert!(mgr.try_session(&code_a).is_none());
        drop(held_a);
    }

    #[test]
    fn action_from_wrong_player_rejected() {
        let mut mgr = SessionManager::new();
        let (code, token1) = mgr.create_game(make_deck(), None);
        let (token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        // Determine which player has priority
        let session = mgr.try_session(&code).unwrap();
        let acting = match &session.state.waiting_for {
            WaitingFor::Priority { player } => *player,
            // CR 103.5: simultaneous mulligan — pick the first pending player
            // as the "acting" target for the wrong-token test.
            WaitingFor::MulliganDecision { pending, .. } => pending[0].player,
            other => panic!("unexpected waiting_for: {:?}", other),
        };

        // Use the wrong player's token
        let wrong_token = if acting == PlayerId(0) {
            &token2
        } else {
            &token1
        };

        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(wrong_token, GameAction::PassPriority);
        assert!(result.is_err());
    }

    #[test]
    fn disconnect_and_reconnect_works() {
        let mut mgr = SessionManager::new();
        let (code, token1) = mgr.create_game(make_deck(), None);
        let _ = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        handle_disconnect(&mut mgr, &code, PlayerId(0));
        let result = handle_reconnect(&mut mgr, &code, &token1);
        assert!(result.is_ok());
    }

    #[test]
    fn reconnect_restores_between_games_waiting_state() {
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let _ = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        session.state.match_phase = engine::types::match_config::MatchPhase::BetweenGames;
        session.state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: engine::types::match_config::MatchScore {
                p0_wins: 1,
                p1_wins: 0,
                draws: 0,
            },
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        drop(session);
        handle_disconnect(&mut mgr, &code, PlayerId(0));
        let filtered = handle_reconnect(&mut mgr, &code, &token0).unwrap();
        assert!(matches!(
            filtered.waiting_for,
            WaitingFor::BetweenGamesSideboard {
                player: PlayerId(0),
                game_number: 2,
                ..
            }
        ));
    }

    #[test]
    fn game_code_is_uppercase_alphanumeric() {
        let code = generate_game_code();
        assert!(code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    }

    /// The minted shape and the requestable shape are one shape: a minted code
    /// always passes the guard a requested one must pass.
    #[test]
    fn every_generated_code_is_a_valid_requested_code() {
        for _ in 0..256 {
            let code = generate_game_code();
            assert_eq!(
                lobby_broker::validation::validate_requested_game_code(&code),
                Ok(()),
                "{code}"
            );
        }
    }

    #[test]
    fn game_code_generation_skips_a_live_session_code() {
        let mut mgr = SessionManager::new();
        let (occupied_code, _) = mgr.create_game(make_deck(), None);
        let mut attempts = [occupied_code.clone(), "ZZZZZZ".to_string()].into_iter();

        let generated = mgr.generate_available_game_code(|| {
            attempts
                .next()
                .expect("test generator should provide a free code")
        });

        assert_eq!(generated, "ZZZZZZ");
        assert!(mgr.sessions.contains_key(&occupied_code));
    }

    #[test]
    fn create_game_path_skips_occupied_code_before_inserting_session() {
        let mut mgr = SessionManager::new();
        let (occupied_code, original_token) = mgr.create_game(make_deck(), None);
        let mut attempts = [occupied_code.clone(), "ZZZZZZ".to_string()].into_iter();

        let (new_code, new_token) = mgr
            .create_game_n_players_with_generator(
                make_deck(),
                None,
                String::new(),
                None,
                2,
                MatchConfig::default(),
                None,
                None,
                || {
                    attempts
                        .next()
                        .expect("test generator should provide a free code")
                },
            )
            .expect("the production creation path should retry an occupied code");

        assert_eq!(new_code, "ZZZZZZ");
        assert_ne!(new_code, occupied_code);
        assert!(mgr.sessions.contains_key(&occupied_code));
        assert!(mgr.sessions.contains_key(&new_code));
        assert_eq!(
            mgr.game_for_token(&original_token),
            Some(occupied_code.as_str())
        );
        assert_eq!(mgr.game_for_token(&new_token), Some(new_code.as_str()));
    }

    #[test]
    fn player_token_is_hex() {
        let token = generate_player_token();
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    }

    // Helper: create a two-player game and advance past mulligans so both players
    // have Priority-phase waiting state. Returns (mgr, code, token0, token1).
    fn setup_two_player_game() -> (SessionManager, String, String, String) {
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        keep_opening_hands(&mgr, &code, &[token0.clone(), token1.clone()]);
        (mgr, code, token0, token1)
    }

    /// Advance through mulligan decisions until every player has kept a hand.
    /// `tokens` is indexed by seat. We loop at most 20 times to avoid infinite
    /// loops in unexpected states.
    fn keep_opening_hands(mgr: &SessionManager, code: &str, tokens: &[String]) {
        for _ in 0..20 {
            let session = mgr.try_session(code).unwrap();
            match &session.state.waiting_for.clone() {
                // CR 103.5: simultaneous mulligan — submit a Keep for each
                // pending player using their own token.
                WaitingFor::MulliganDecision { pending, .. } => {
                    drop(session);
                    for entry in pending {
                        let _ = mgr.try_session(code).unwrap().handle_action(
                            &tokens[usize::from(entry.player.0)],
                            GameAction::MulliganDecision {
                                choice: engine::types::actions::MulliganChoice::Keep,
                            },
                        );
                    }
                }
                WaitingFor::Priority { .. } => break,
                _ => break,
            }
        }
    }

    /// Proves a production mint point (`handle_action` ->
    /// `handle_action_with_card_db_outcome`'s write hook) actually reaches a
    /// real `GameFileCache`, not just that `write_game_log_entries` works in
    /// isolation. Attaching the cache post-hoc on `setup_two_player_game`'s
    /// manager would not do this: `GameSession.game_log` is copied from
    /// `SessionManager.game_log` at session-creation time, so the cache must
    /// be installed before `create_game`. This is also the exact wiring gap
    /// (`GameCodeVisitor::record_debug` never captured the span field) that
    /// the second review round caught — a test reaching the real hook is what
    /// would have caught it directly.
    #[test]
    fn handle_action_hook_writes_real_events_stream_file() {
        let dir = tempfile::tempdir().unwrap();
        let games_dir = dir.path().join("games");
        std::fs::create_dir_all(&games_dir).unwrap();

        let mut mgr = SessionManager::new();
        mgr.game_log = std::sync::Arc::new(GameFileCache::new(games_dir.clone()));
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        for _ in 0..20 {
            let session = mgr.try_session(&code).unwrap();
            match &session.state.waiting_for.clone() {
                WaitingFor::MulliganDecision { pending, .. } => {
                    for entry in pending {
                        let tok = if entry.player == PlayerId(0) {
                            token0.clone()
                        } else {
                            token1.clone()
                        };
                        let _ = mgr.try_session(&code).unwrap().handle_action(
                            &tok,
                            GameAction::MulliganDecision {
                                choice: engine::types::actions::MulliganChoice::Keep,
                            },
                        );
                    }
                }
                WaitingFor::Priority { .. } => break,
                _ => break,
            }
        }

        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {other:?}"),
        };
        let acting_token = if priority_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(acting_token, GameAction::PassPriority);
        assert!(result.is_ok(), "PassPriority should succeed: {result:?}");

        let events_path = games_dir.join(format!("{code}.events.jsonl"));
        let content = std::fs::read_to_string(&events_path)
            .expect("a real production action hook must have written the events stream file");
        assert!(
            !content.trim().is_empty(),
            "events stream file exists but is empty"
        );
        let row: serde_json::Value = serde_json::from_str(content.lines().next().unwrap())
            .expect("each row must be valid JSON");
        assert!(
            row.get("category").is_some(),
            "row must carry the engine's LogCategory field: {row}"
        );
        assert!(row.get("ts").is_some(), "row must carry a ts field: {row}");
    }

    /// Proves `GameSession::start_game`'s write hook is reachable, not just
    /// present in source — `create_game_n_players`/`join_game` never call
    /// `start_game` (see `handle_action_hook_writes_real_events_stream_file`'s
    /// doc comment), so `create_game_with_ai` is the only `SessionManager`
    /// path that reaches it, mirroring `takeback_auto_approves_for_sole_human_seat`'s setup.
    #[test]
    fn start_game_hook_writes_real_events_stream_file() {
        let dir = tempfile::tempdir().unwrap();
        let games_dir = dir.path().join("games");
        std::fs::create_dir_all(&games_dir).unwrap();

        let mut mgr = SessionManager::new();
        mgr.game_log = std::sync::Arc::new(GameFileCache::new(games_dir.clone()));
        let db = Arc::new(engine::database::CardDatabase::default());
        let (code, _token) = mgr
            .create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");

        let events_path = games_dir.join(format!("{code}.events.jsonl"));
        let content = std::fs::read_to_string(&events_path)
            .expect("start_game's write hook must have written the events stream file");
        assert!(
            !content.trim().is_empty(),
            "events stream file exists but is empty"
        );
    }

    /// Maintainer review finding on PR #8245: `GameFileCache` cached a
    /// writer for every game it ever logged and never released it —
    /// `GameFileCache::close` existed, but nothing called it from
    /// `SessionManager::remove_game`, so every removal path (game-over,
    /// restored-terminal cleanup, reconnect-grace expiry) leaked the cached
    /// `BufWriter`/file handle for the process lifetime. This setup has no
    /// tracing span at all (server-core doesn't do tracing) — deliberately
    /// exercising the "no active `game_session` span" removal shape the
    /// finding named, where `GameFileLayer::on_close` (the OTHER eviction
    /// path, span-teardown-triggered) never fires.
    #[test]
    fn remove_game_evicts_cached_log_writers() {
        let dir = tempfile::tempdir().unwrap();
        let games_dir = dir.path().join("games");
        std::fs::create_dir_all(&games_dir).unwrap();

        let mut mgr = SessionManager::new();
        mgr.game_log = std::sync::Arc::new(GameFileCache::new(games_dir));
        let db = Arc::new(engine::database::CardDatabase::default());
        let (code, _token) = mgr
            .create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");

        assert!(
            mgr.game_log.cached_entry_count() > 0,
            "start_game's write hook should have opened and cached a writer"
        );

        mgr.remove_game(&code);

        assert_eq!(
            mgr.game_log.cached_entry_count(),
            0,
            "remove_game must evict this game's cached writers, not just the session"
        );
    }

    /// `SetPhaseStops` is keyed to the authenticated player and delegated to the
    /// engine write-handler (keyed by `actor`), so a non-priority player's stops
    /// land on their OWN entry — not the priority holder's. Mirrors the
    /// `SetPriorityYield` delegate precedent.
    #[test]
    fn set_phase_stops_lands_on_authenticated_players_entry() {
        let (mgr, code, token0, token1) = setup_two_player_game();

        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        // Dispatch from the player who does NOT hold priority.
        let (non_priority_player, non_priority_token) = if priority_player == PlayerId(0) {
            (PlayerId(1), token1)
        } else {
            (PlayerId(0), token0)
        };

        let stops = vec![PhaseStop {
            phase: Phase::DeclareBlockers,
            scope: PhaseStopScope::OpponentsTurns,
        }];
        let result = mgr.try_session(&code).unwrap().handle_action(
            &non_priority_token,
            GameAction::SetPhaseStops {
                stops: stops.clone(),
            },
        );
        assert!(
            result.is_ok(),
            "SetPhaseStops from a non-priority player should succeed: {:?}",
            result.err()
        );

        let state = &mgr.try_session(&code).unwrap().state;
        assert_eq!(
            state.phase_stops.get(&non_priority_player),
            Some(&stops),
            "the write must land on the authenticated (non-priority) player's entry"
        );
        assert!(
            !state.phase_stops.contains_key(&priority_player),
            "the priority holder's entry must remain untouched"
        );
    }

    #[test]
    fn priority_passing_mode_route_updates_recommendation_without_history_or_advance() {
        use std::sync::Arc;

        use engine::game::zones::create_object;
        use engine::types::ability::{
            AbilityDefinition, AbilityKind, Effect, QuantityExpr, TargetFilter,
        };
        use engine::types::game_state::PriorityPassingMode;
        use engine::types::identifiers::CardId;

        let (mgr, code, token0, _token1) = setup_two_player_game();
        let mut session = mgr.try_session(&code).unwrap();
        session.state.active_player = PlayerId(0);
        session.state.priority_player = PlayerId(0);
        session.state.phase = Phase::End;
        session.state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let source = create_object(
            &mut session.state,
            CardId(900),
            PlayerId(0),
            "Priority Test Source".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut session.state.objects.get_mut(&source).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ),
        );
        let waiting_before = session.state.waiting_for.clone();
        let stack_before = session.state.stack.clone();
        let pass_before = session.state.priority_passes.clone();
        let history_before = session.takeback.history().len();

        drop(session);
        let (_, events, _, logs, standard, _, _) = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token0,
                GameAction::SetPriorityPassingMode {
                    mode: PriorityPassingMode::Standard,
                    boundary: None,
                },
            )
            .expect("Standard preference route");
        assert!(!standard, "meaningful End-step action holds in Standard");
        assert!(events.is_empty() && logs.is_empty());

        let (_, events, _, logs, skips_low_use_window, _, _) = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token0,
                GameAction::SetPriorityPassingMode {
                    mode: PriorityPassingMode::SkipLowUseWindows,
                    boundary: None,
                },
            )
            .expect("low-use-window preference route");
        assert!(
            skips_low_use_window,
            "the opt-in mode passes the player's own empty End window"
        );
        assert!(events.is_empty() && logs.is_empty());
        assert_eq!(
            mgr.try_session(&code).unwrap().state.priority_passing_modes,
            HashMap::from([(PlayerId(0), PriorityPassingMode::SkipLowUseWindows)])
        );

        let (_, _, _, _, standard_again, _, _) = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token0,
                GameAction::SetPriorityPassingMode {
                    mode: PriorityPassingMode::Standard,
                    boundary: None,
                },
            )
            .expect("return to sparse Standard");
        assert!(!standard_again);
        let session = mgr.try_session(&code).unwrap();
        assert!(session.state.priority_passing_modes.is_empty());
        assert_eq!(session.state.waiting_for, waiting_before);
        assert_eq!(session.state.stack, stack_before);
        assert_eq!(session.state.priority_passes, pass_before);
        assert_eq!(session.takeback.history().len(), history_before);
    }

    /// A seat's standing Auto-pass ends when its turn begins, and the state each
    /// seat is sent shows only that seat's own mode and return memory.
    #[test]
    fn auto_pass_expiry_reaches_each_seats_filtered_state_privately() {
        use engine::types::game_state::PriorityPassingMode::{
            AutoPass, FullControl, SkipLowUseWindows,
        };

        let (mgr, code, host, guest) = setup_two_player_game();
        let mut session = mgr.try_session(&code).unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::End);
        session.state = scenario.build().state().clone();
        session.state.active_player = P1;
        session.state.priority_player = P1;
        session.state.waiting_for = WaitingFor::Priority { player: P1 };
        bind_fresh_interaction_session(&mut session.state, &code);
        for (token, seat, mode) in [
            (&host, P0, FullControl),
            (&host, P0, AutoPass),
            (&guest, P1, SkipLowUseWindows),
            (&guest, P1, AutoPass),
        ] {
            let pick = GameAction::pick_priority_passing_mode(&session.state, seat, mode);
            session.handle_action(token, pick).unwrap();
        }

        // The guest passes its end step; the host's standing pass closes it.
        session
            .handle_action(&guest, GameAction::PassPriority)
            .unwrap();
        assert_eq!(session.state.active_player, P0, "reach guard: turn changed");
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::Priority { player: P0 }
        );

        let host_view = filter_state_for_player(&session.state, P0);
        assert_eq!(
            host_view.priority_passing_modes,
            HashMap::from([(P0, FullControl)])
        );
        assert!(host_view.priority_passing_returns.is_empty());
        let guest_view = filter_state_for_player(&session.state, P1);
        assert_eq!(
            guest_view.priority_passing_modes,
            HashMap::from([(P1, AutoPass)])
        );
        assert_eq!(guest_view.priority_passing_returns.len(), 1);
        assert_eq!(
            guest_view.priority_passing_returns.get(&P1),
            Some(&SkipLowUseWindows)
        );
    }

    /// `ReorderHand` succeeds even when the sender is not the priority holder.
    /// The hand is reordered to the requested permutation.
    #[test]
    fn reorder_hand_succeeds_while_opponent_has_priority() {
        let (mgr, code, token0, token1) = setup_two_player_game();
        let history_before = mgr.try_session(&code).unwrap().takeback.history().len();

        // Determine which player has priority; inject two ObjectIds into the
        // *other* player's hand so we can test off-priority reordering.
        let (priority_player, off_priority_token, off_priority_id) = {
            let session = mgr.try_session(&code).unwrap();
            match &session.state.waiting_for {
                WaitingFor::Priority { player } if *player == PlayerId(0) => {
                    (PlayerId(0), token1.clone(), 1usize)
                }
                _ => (PlayerId(1), token0.clone(), 0usize),
            }
        };
        let _ = priority_player; // acknowledged

        // Inject two synthetic ObjectIds directly into the off-priority player's hand.
        let id_a = ObjectId(900);
        let id_b = ObjectId(901);
        {
            let mut session = mgr.try_session(&code).unwrap();
            session.state.players[off_priority_id].hand = engine::im::vector![id_a, id_b];
        }

        // Request reverse order [b, a].
        let result = mgr.try_session(&code).unwrap().handle_action(
            &off_priority_token,
            GameAction::ReorderHand {
                order: vec![id_b, id_a],
            },
        );
        assert!(
            result.is_ok(),
            "ReorderHand should succeed: {:?}",
            result.err()
        );

        let session = mgr.try_session(&code).unwrap();
        let hand: Vec<ObjectId> = session.state.players[off_priority_id]
            .hand
            .iter()
            .copied()
            .collect();
        assert_eq!(hand, vec![id_b, id_a]);
        assert_eq!(
            session.takeback.history().len(),
            history_before,
            "a cosmetic hand reorder must not create a takeback checkpoint"
        );
    }

    /// `ReorderHand` with a non-permutation (wrong element) is rejected by the
    /// engine-owned validation path and leaves the hand unchanged.
    #[test]
    fn reorder_hand_invalid_permutation_is_rejected() {
        let (mgr, code, token0, token1) = setup_two_player_game();

        let (off_priority_token, off_priority_id) = {
            let session = mgr.try_session(&code).unwrap();
            match &session.state.waiting_for {
                WaitingFor::Priority { player } if *player == PlayerId(0) => {
                    (token1.clone(), 1usize)
                }
                _ => (token0.clone(), 0usize),
            }
        };

        let id_a = ObjectId(902);
        let id_b = ObjectId(903);
        let id_bogus = ObjectId(999);
        {
            let mut session = mgr.try_session(&code).unwrap();
            session.state.players[off_priority_id].hand = engine::im::vector![id_a, id_b];
        }
        let history_before = mgr.try_session(&code).unwrap().takeback.history().len();

        // Send [a, bogus] — not a permutation of [a, b].
        let result = mgr.try_session(&code).unwrap().handle_action(
            &off_priority_token,
            GameAction::ReorderHand {
                order: vec![id_a, id_bogus],
            },
        );
        // Should return an error from the engine-owned permutation validator.
        assert!(result.is_err(), "Invalid ReorderHand should be rejected");
        let session = mgr.try_session(&code).unwrap();
        let hand: Vec<ObjectId> = session.state.players[off_priority_id]
            .hand
            .iter()
            .copied()
            .collect();
        assert_eq!(
            hand,
            vec![id_a, id_b],
            "Hand should be unchanged after invalid reorder"
        );
        assert_eq!(
            session.takeback.history().len(),
            history_before,
            "a rejected engine action must not create a takeback checkpoint"
        );
    }

    #[test]
    fn hosted_guest_cannot_spend_a_superseded_pass_and_keeps_only_the_mode_in_game_two() {
        use engine::types::game_state::PriorityPassingMode;
        use engine::types::interaction::{
            InteractionActionCode, InteractionOpportunityResponse, InteractionPresentationSurface,
        };
        use engine::types::match_config::{DeckCardCount, MatchType};

        let (mgr, code, host, guest) = setup_two_player_game();
        let mut session = mgr.try_session(&code).unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let island = scenario.add_land_to_hand(P1, "Island").id();
        let ankh = scenario
            .add_artifact_from_oracle(
                P0,
                "Ankh of Mishra",
                "Whenever a land enters, this artifact deals 2 damage to that land's controller.",
            )
            .id();
        session.state = scenario.build().state().clone();
        seed_deck_pools(&mut session);
        session.state.match_config.match_type = MatchType::Bo3;
        session.state.active_player = P1;
        session.state.priority_player = P1;
        session.state.waiting_for = WaitingFor::Priority { player: P1 };
        bind_fresh_interaction_session(&mut session.state, &code);
        for (token, seat, mode) in [
            (&host, P0, PriorityPassingMode::FullControl),
            (&guest, P1, PriorityPassingMode::SkipLowUseWindows),
            (&guest, P1, PriorityPassingMode::AutoPass),
        ] {
            let pick = GameAction::pick_priority_passing_mode(&session.state, seat, mode);
            session.handle_action(token, pick).unwrap();
        }
        let view = |state: &GameState, seat| {
            derive_viewer_interaction(state, &filter_state_for_player(state, seat), seat)
        };
        let before = view(&session.state, P1);
        assert!(before.auto_pass_recommended);
        let opportunity = &before.opportunities[0];
        let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
            panic!("priority has exact choices");
        };
        let pass = choices
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|s| {
                    matches!(
                        s,
                        InteractionPresentationSurface::Action {
                            code: InteractionActionCode::PassPriority,
                            ..
                        }
                    )
                })
            })
            .expect("the guest can pass");
        let queued = InteractionSubmission {
            interaction_id: opportunity.interaction_id.clone(),
            response: InteractionResponse::Choose {
                choice_id: pass.id.clone(),
            },
        };
        let card_id = session.state.objects[&island].card_id;
        session
            .handle_action(
                &guest,
                GameAction::PlayLand {
                    object_id: island,
                    card_id,
                },
            )
            .unwrap();
        assert_eq!(session.state.stack.back().unwrap().source_id, ankh);
        assert!(!view(&session.state, P1).auto_pass_recommended);
        assert!(session.handle_interaction(&guest, queued).is_err());
        // The guest's standing Auto-pass answers the host's Ankh trigger itself, so
        // the window is the host's (Full control), never the guest's.
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert!(session.state.priority_passes.contains(&P1));
        assert!(session.state.priority_passing_interrupted.is_empty());

        session
            .handle_action(&host, GameAction::Concede { player_id: P0 })
            .unwrap();
        for token in [&host, &guest] {
            session
                .handle_action(
                    token,
                    GameAction::SubmitSideboard {
                        main: vec![DeckCardCount {
                            name: "Forest".into(),
                            count: 10,
                        }],
                        sideboard: vec![],
                    },
                )
                .unwrap();
        }
        session
            .handle_action(&host, GameAction::ChoosePlayDraw { play_first: true })
            .unwrap();
        assert_eq!(session.state.game_number, 2);
        assert_eq!(
            session.state.priority_passing_mode(P0),
            PriorityPassingMode::FullControl
        );
        // A live AutoPass ends with its game; the mode held before it carries.
        assert_eq!(
            session.state.priority_passing_mode(P1),
            PriorityPassingMode::SkipLowUseWindows
        );
        assert!(session.state.priority_passing_interrupted.is_empty());
        assert!(
            session.state.auto_pass.is_empty() && session.state.stack_resolution_session.is_none()
        );
        // Chosen again by the seat that does not start, so it lasts into turn 1.
        let pick = GameAction::pick_priority_passing_mode(
            &session.state,
            P1,
            PriorityPassingMode::AutoPass,
        );
        session.handle_action(&guest, pick).unwrap();
        for token in [&host, &guest] {
            session
                .handle_action(
                    token,
                    GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                )
                .unwrap();
        }
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        let before_phase = session.state.phase;
        session
            .handle_action(&host, GameAction::PassPriority)
            .unwrap();
        assert_ne!(
            session.state.phase, before_phase,
            "the guest's standing pass closed the window"
        );
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::Priority { player: P0 }
        );
    }

    /// Manual payment remains accepted and reaches the engine unchanged.
    #[test]
    fn engine_apply_accepts_manual_payment_mode_casts() {
        let (mgr, code, token0, _token1) = setup_two_player_game();

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Gate Probe", false, "Draw a card.")
            .with_mana_cost(ManaCost::generic(1))
            .id();
        let runner = scenario.build();
        let card_id = runner.state().objects[&spell].card_id;

        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();

        drop(session);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &token0,
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Manual,
            },
        );
        assert!(
            result.is_ok(),
            "Manual-mode cast must be validated by the engine: {:?}",
            result.err()
        );
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .pending_cast
                .as_ref()
                .map(|cast| cast.payment_mode),
            Some(CastPaymentMode::Manual),
            "the engine must receive the submitted manual payment mode unchanged"
        );
    }

    // ── Takeback tests (GH #1507) ────────────────────────────────────────

    use crate::takeback::{
        RewindOption, RewindTarget, TakebackOutcome, TakebackResolution, MAX_TAKEBACK_HISTORY,
    };

    fn precast_offer_runner() -> (GameRunner, u64) {
        const CHAIN_OF_SMOG: &str = "Target player discards two cards. That player may copy this spell and may choose a new target for that copy.";
        let db = Arc::new(
            CardDatabase::from_mtgjson(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../data/mtgjson/test_fixture.json"),
            )
            .expect("parser fixture must contain Witherbloom Apprentice"),
        );
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Witherbloom Apprentice", Zone::Battlefield, &db);
        let chain = scenario
            .add_spell_to_hand_from_oracle(P0, "Chain of Smog", false, CHAIN_OF_SMOG)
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
            .expect("cast Chain through the engine reducer");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("target Chain at P0");
        let epoch = match &runner.state().waiting_for {
            WaitingFor::PrecastCopyShortcutOffer { epoch, .. } => *epoch,
            ref other => panic!("expected live pre-cast offer, got {other:?}"),
        };
        (runner, epoch)
    }

    /// Two human players: a request stays `Pending` until the other player
    /// approves, then the rolled-back state matches the pre-action snapshot.
    #[test]
    fn takeback_requires_unanimous_human_approval() {
        let (mgr, code, token0, token1) = setup_two_player_game();

        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (acting_token, other_player) = if priority_player == PlayerId(0) {
            (token0.clone(), PlayerId(1))
        } else {
            (token1.clone(), PlayerId(0))
        };

        let state_before = mgr.try_session(&code).unwrap().state.clone();
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&acting_token, GameAction::PassPriority);
        assert!(
            result.is_ok(),
            "PassPriority should succeed: {:?}",
            result.err()
        );
        assert_ne!(
            mgr.try_session(&code).unwrap().state.waiting_for,
            state_before.waiting_for,
            "sanity: the action should have actually changed turn state"
        );

        let mut session = mgr.try_session(&code).unwrap();
        let replaced_revision = session.state.state_revision;
        assert!(state_before.state_revision < replaced_revision);
        let outcome = session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();
        assert_eq!(outcome, TakebackOutcome::Pending);

        // A second concurrent request is rejected — only one in flight at a time.
        assert!(session
            .request_takeback(other_player, RewindTarget::LastAction)
            .is_err());

        let outcome = session.respond_takeback(other_player, true).unwrap();
        assert_eq!(
            outcome,
            TakebackOutcome::Resolved(TakebackResolution::Approved)
        );
        assert!(session.state.state_revision > replaced_revision);
        assert_eq!(
            session.state.waiting_for, state_before.waiting_for,
            "approved takeback should restore the pre-action waiting_for"
        );
        assert!(!session.takeback.is_pending());
    }

    /// CR 602.2b + CR 601.2h: an activation reversed at its cost election is not
    /// a takeback point. The session's newest takeback entry stays the state
    /// from before the activation — which the reversal restored — so "undo my
    /// last action" can never jump back into the dead prompt.
    #[test]
    fn a_reversed_activation_records_no_takeback_point() {
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ControllerRef, QuantityExpr,
            StaticDefinition, TargetFilter, TypedFilter,
        };
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::statics::{ActivationExemption, CostModifyMode, StaticMode};

        let reducer = |amount: u32, minimum_mana: Option<u32>| {
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode: CostModifyMode::Reduce,
                keyword: "activated".to_string(),
                amount,
                minimum_mana,
                dynamic_count: None,
                exemption: ActivationExemption::None,
                activator: None,
                targets: None,
                frequency: None,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ))
        };
        // −2 (floor two) then −3 on {5} locks {0}; the reverse locks {2}, which
        // one floating mana cannot pay.
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature(P0, "Floored reducer", 1, 1)
            .with_static_definition(reducer(2, Some(2)));
        scenario
            .add_creature(P0, "Unfloored reducer", 1, 1)
            .with_static_definition(reducer(3, None));
        let source = scenario
            .add_creature(P0, "Activator", 2, 2)
            .with_ability_definition(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )
                .cost(AbilityCost::Mana {
                    cost: ManaCost::generic(5),
                }),
            )
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(
                ManaType::Colorless,
                ObjectId(0),
                false,
                vec![],
            )],
        );
        let runner = scenario.build();

        let (mgr, code, token0, _token1) = setup_two_player_game();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();
        let ability_index = session.state.objects[&source]
            .abilities
            .iter()
            .position(|a| matches!(a.kind, AbilityKind::Activated))
            .unwrap();

        session
            .handle_action(
                &token0,
                GameAction::ActivateAbility {
                    source_id: source,
                    ability_index,
                    payment_mode: CastPaymentMode::Auto,
                },
            )
            .expect("the activation reaches its election");
        let costly = match &session.state.waiting_for {
            WaitingFor::OrderCostReductions { outcomes, .. } => {
                assert_eq!(outcomes.len(), 2, "the order must be observable");
                outcomes[1].order.clone()
            }
            other => panic!("expected the cost election, got {other:?}"),
        };
        let depth_at_prompt = session.takeback.history().len();
        let pre_activation = session
            .takeback
            .history()
            .next_back()
            .map(|(_, state)| state.clone())
            .expect("the activation itself is a takeback point");

        session
            .handle_action(
                &token0,
                GameAction::OrderCostReductions {
                    order: costly,
                    hybrid_announcement: Vec::new(),
                },
            )
            .expect("a legal election is not an error");
        assert!(
            matches!(session.state.waiting_for, WaitingFor::Priority { player } if player == P0),
            "the unpayable election reversed the activation, got {:?}",
            session.state.waiting_for
        );
        assert!(session.state.stack.is_empty(), "nothing reached the stack");
        assert_eq!(
            session.takeback.history().len(),
            depth_at_prompt,
            "a reversal must not add a takeback point"
        );
        assert_eq!(
            session
                .takeback
                .history()
                .next_back()
                .map(|(_, state)| state),
            Some(&pre_activation),
            "the newest takeback point is still the pre-activation state"
        );
    }

    /// A contest's identity must survive a takeback of a COMPLETED contest: a click frame
    /// stamped for the discarded branch's contest must not count in the replayed one.
    /// A takeback continues the state revision, so the replay already differs by revision;
    /// the session term the identity also hashes is pinned on its own, at an equal revision,
    /// by `contest_identity_separates_equal_revisions_by_interaction_session` (V13).
    /// The restore rotates the
    /// interaction session, and the identity is bound to it.
    #[test]
    fn a_contest_replayed_after_a_takeback_has_a_new_identity_and_rejects_the_old_frame() {
        use engine::game::contest::{cancel_contest, contest_click, start_contest};
        use engine::types::contest::{
            ClickDisposition, ClickRejection, ContestCancelReason, ContestConfig,
        };

        const EYE_TO_EYE: &str = "You and target creature's controller have a staring contest. If you win, destroy that creature.";
        let (mgr, code, _token0, _token1) = setup_two_player_game();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = scenario.add_vanilla(P1, 2, 2);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Eye to Eye", true, EYE_TO_EYE)
            .id();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = scenario.build().state().clone();
        bind_fresh_interaction_session(&mut session.state, &code);
        session.push_takeback_snapshot(P0);

        let cast_into_contest = |session: &mut GameSession| {
            let mut runner = GameRunner::from_state(session.state.clone());
            runner.cast(spell).target_objects(&[victim]).resolve();
            session.state = runner.state().clone();
            match &session.state.waiting_for {
                WaitingFor::PhysicalContest { contest, .. } => contest.id,
                other => panic!("the cast must park the game on the contest, got {other:?}"),
            }
        };
        let first = cast_into_contest(&mut session);
        // A running contest refuses a takeback, so the contest completes first (the case
        // this guards is undoing one that already has).
        let mut events = Vec::new();
        cancel_contest(
            &mut session.state,
            ContestCancelReason::HostAborted,
            0,
            &mut events,
        );
        assert!(
            !matches!(
                session.state.waiting_for,
                WaitingFor::PhysicalContest { .. }
            ),
            "reach guard: the contest completed"
        );

        assert_eq!(
            session.request_takeback(P0, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(P1, true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert!(
            !matches!(
                session.state.waiting_for,
                WaitingFor::PhysicalContest { .. }
            ),
            "reach guard: the takeback undid the cast that started the contest"
        );
        let second = cast_into_contest(&mut session);

        assert_ne!(
            first, second,
            "a replayed contest must not reuse the old identity"
        );
        start_contest(&mut session.state, ContestConfig::default(), 0, &mut events);
        // Past the countdown the contest is Active, and only the new identity counts.
        let go = ContestConfig::default().countdown_ms;
        let (stale, _) = contest_click(&mut session.state, first, P0, 1, go + 10, &mut events);
        assert_eq!(
            stale,
            ClickDisposition::Rejected(ClickRejection::WrongContest),
            "the frame stamped for the discarded branch's contest must not count"
        );
        let (current, _) = contest_click(&mut session.state, second, P0, 1, go + 20, &mut events);
        assert_eq!(current, ClickDisposition::Counted);
    }

    #[test]
    fn contest_identity_separates_equal_revisions_by_interaction_session() {
        const EYE_TO_EYE: &str = "You and target creature's controller have a staring contest. If you win, destroy that creature.";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = scenario.add_vanilla(P1, 2, 2);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Eye to Eye", true, EYE_TO_EYE)
            .id();
        let base = scenario.build().state().clone();
        let mut first = base.clone();
        let mut second = base;
        bind_fresh_interaction_session(&mut first, "equal-revision");
        bind_fresh_interaction_session(&mut second, "equal-revision");
        assert_ne!(first.interaction_session_id, second.interaction_session_id);
        assert_eq!(first.state_revision, second.state_revision);
        let same_session = first.clone();
        let cast_into_contest = |state| {
            let mut runner = GameRunner::from_state(state);
            runner.cast(spell).target_objects(&[victim]).resolve();
            match &runner.state().waiting_for {
                WaitingFor::PhysicalContest { contest, .. } => contest.id,
                other => panic!("the cast must park the game on the contest, got {other:?}"),
            }
        };
        let first_id = cast_into_contest(first);
        assert_ne!(first_id, cast_into_contest(second));
        assert_eq!(first_id, cast_into_contest(same_session));
    }

    /// A takeback restores a live shortcut offer through the same rekeying
    /// boundary as persisted sessions. The old offer capability must not be
    /// usable after the approved rollback.
    #[test]
    fn approved_takeback_rekeys_precast_shortcut_capabilities() {
        let (mgr, code, _token0, _token1) = setup_two_player_game();
        let (runner, stale_epoch) = precast_offer_runner();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();
        session.push_takeback_snapshot(P0);
        apply(
            &mut session.state,
            P0,
            GameAction::PrecastCopyShortcut {
                epoch: stale_epoch,
                response: PrecastCopyShortcutResponse::Decline,
            },
        )
        .expect("mutate away from the offer before requesting takeback");

        assert_eq!(
            session.request_takeback(P0, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(P1, true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        let fresh_epoch = match &session.state.waiting_for {
            WaitingFor::PrecastCopyShortcutOffer { epoch, .. } => *epoch,
            ref other => panic!("approved takeback must reissue the offer, got {other:?}"),
        };
        assert_ne!(fresh_epoch, stale_epoch);
        assert!(apply(
            &mut session.state,
            P0,
            GameAction::PrecastCopyShortcut {
                epoch: stale_epoch,
                response: PrecastCopyShortcutResponse::Decline,
            },
        )
        .is_err());
    }

    fn toy_boat_at_upkeep_runner() -> GameRunner {
        const TOY_BOAT_ORACLE: &str = "Cumulative upkeep\u{2014}Say \"Toy Boat\" quickly. (At the beginning of your upkeep, put an age counter on this creature, then sacrifice it unless you say \"Toy Boat\" once for each age counter on it\u{2014}without pausing between or fumbling it.)";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let toy_boat = scenario
            .add_creature_from_oracle(P0, "Toy Boat", 3, 3, TOY_BOAT_ORACLE)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        scenario.with_counter(toy_boat, CounterType::Age, 1);
        let filler = ["Filler"; 4];
        scenario.with_library_top(P0, &filler);
        scenario.with_library_top(P1, &filler);
        let mut runner = scenario.build();
        runner.state_mut().un_actions.set_enabled(P0, true);
        runner.advance_to_upkeep();
        runner.resolve_top();
        runner
    }

    #[test]
    fn say_phrase_action_is_stamped_with_server_clock_rather_than_client_instant() {
        let (mgr, code, token0, _token1) = setup_two_player_game();
        let runner = toy_boat_at_upkeep_runner();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();
        drop(session);

        let forged_at_ms = 999_999_999;
        let before = now_ms();
        let outcome = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::SayPhrase {
                    at_ms: forged_at_ms,
                    seq: 1,
                    payment: 1,
                    report: Default::default(),
                },
                None,
            );
        let after = now_ms();
        assert!(
            outcome.is_ok(),
            "say phrase action should be handled: {outcome:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        let payment = session.state.say_payment.as_ref().expect("payment exists");
        let last_said_ms = payment.last_said_ms.expect("last_said_ms is recorded");
        assert_ne!(
            last_said_ms, forged_at_ms,
            "session must overwrite forged client timestamp with server receipt time"
        );
        assert!(
            last_said_ms >= before && last_said_ms <= after,
            "server receipt time {last_said_ms} should be within [{before}, {after}]"
        );
    }

    /// The transport-supplied ingress instant is the observation's time, not
    /// the instant its queued handler finally reaches the engine.
    #[test]
    fn say_phrase_uses_supplied_ingress_instant() {
        let (mgr, code, token0, _token1) = setup_two_player_game();
        let runner = toy_boat_at_upkeep_runner();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();
        drop(session);

        let ingress = now_ms().saturating_sub(60_000);
        let outcome = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome_at(
                &token0,
                GameAction::SayPhrase {
                    at_ms: 999_999_999,
                    seq: 1,
                    payment: 1,
                    report: Default::default(),
                },
                None,
                ingress,
            );
        assert!(
            outcome.is_ok(),
            "say phrase action should be handled: {outcome:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        let payment = session.state.say_payment.as_ref().expect("payment exists");
        assert_eq!(
            payment.last_said_ms,
            Some(ingress),
            "the saying must be judged at the transport's receipt instant"
        );
        assert_eq!(payment.clock_ms, ingress);
    }

    #[test]
    fn approved_takeback_rekeys_say_phrase_payment() {
        let (mgr, code, token0, _token1) = setup_two_player_game();
        let runner = toy_boat_at_upkeep_runner();
        let mut session = mgr.try_session(&code).unwrap();
        session.state = runner.state().clone();
        assert_eq!(session.state.say_payment.as_ref().unwrap().id, 1);
        session.push_takeback_snapshot(P0);
        drop(session);

        let outcome = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::SayPhrase {
                    at_ms: now_ms(),
                    seq: 1,
                    payment: 1,
                    report: Default::default(),
                },
                None,
            );
        assert!(outcome.is_ok(), "say phrase action 1: {outcome:?}");
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .say_payment
                .as_ref()
                .unwrap()
                .said,
            1
        );

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(P0, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(P1, true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );

        let current_payment_id = session.state.say_payment.as_ref().unwrap().id;
        assert_eq!(current_payment_id, 2);
        assert_eq!(session.state.say_payment.as_ref().unwrap().said, 0);
        drop(session);

        // Frame with payment: 1 (stale) is ignored
        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::SayPhrase {
                    at_ms: now_ms(),
                    seq: 2,
                    payment: 1,
                    report: Default::default(),
                },
                None,
            )
            .unwrap();
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .say_payment
                .as_ref()
                .unwrap()
                .said,
            0,
            "stale payment id 1 must not advance said count"
        );

        // Frame with payment: 0 (not accepted as an alias) is ignored
        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::SayPhrase {
                    at_ms: now_ms(),
                    seq: 3,
                    payment: 0,
                    report: Default::default(),
                },
                None,
            )
            .unwrap();
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .say_payment
                .as_ref()
                .unwrap()
                .said,
            0,
            "payment id 0 must not be accepted as an alias"
        );

        // Frame with payment: 2 (current) is accepted
        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::SayPhrase {
                    at_ms: now_ms(),
                    seq: 4,
                    payment: 2,
                    report: Default::default(),
                },
                None,
            )
            .unwrap();
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .say_payment
                .as_ref()
                .unwrap()
                .said,
            1,
            "valid payment id 2 must advance said count"
        );
    }

    /// An approved rollback must rotate the interaction namespace as well as
    /// the precast epoch. Replaying the same action after rollback must mint a
    /// fresh successor id, so a response captured from the abandoned branch is
    /// rejected instead of being accepted on the new timeline.
    #[test]
    fn approved_takeback_rekeys_all_interaction_capabilities() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (first_player, first_token, _, first_submission) =
            live_witness(&mgr, &code, &token0, &token1);
        let original_session = mgr
            .try_session(&code)
            .unwrap()
            .state
            .interaction_session_id
            .clone();

        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(first_token, first_submission)
            .expect("the first live capability must be accepted");
        let (second_player, second_token, _, stale_submission) =
            live_witness(&mgr, &code, &token0, &token1);
        let stale_id = stale_submission.interaction_id.clone();
        let approving_player = if first_player == P0 { P1 } else { P0 };

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(first_player, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(approving_player, true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert_ne!(
            session.state.interaction_session_id, original_session,
            "approved takeback must leave the abandoned interaction namespace"
        );
        drop(session);

        let (fresh_first_player, fresh_first_token, _, fresh_first_submission) =
            live_witness(&mgr, &code, &token0, &token1);
        assert_eq!(
            fresh_first_player, first_player,
            "rollback must restore the same semantic first decision"
        );
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(fresh_first_token, fresh_first_submission)
            .expect("the replayed decision must accept its fresh capability");

        let (fresh_second_player, _, _, fresh_second_submission) =
            live_witness(&mgr, &code, &token0, &token1);
        assert_eq!(
            fresh_second_player, second_player,
            "replaying the decision must reach the same semantic successor"
        );
        assert_ne!(
            fresh_second_submission.interaction_id, stale_id,
            "the replayed successor must not reuse an abandoned capability id"
        );

        let stale_error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(second_token, stale_submission)
            .expect_err("an abandoned-branch capability must be rejected");
        assert_eq!(stale_error, "That interaction has already changed.");
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(
                if fresh_second_player == P0 {
                    &token0
                } else {
                    &token1
                },
                fresh_second_submission,
            )
            .expect("the fresh successor capability must remain usable");
    }

    /// A persisted post-takeback state must keep the abandoned branch's
    /// interaction namespace out of the restart path. Rebinding it to the
    /// ordinary game code would reset generation/serial and recreate the
    /// original capability captured before the rollback.
    #[test]
    fn persisted_takeback_restore_rekeys_abandoned_interaction_capabilities() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (first_player, first_token, _, abandoned_submission) =
            live_witness(&mgr, &code, &token0, &token1);
        let abandoned_id = abandoned_submission.interaction_id.clone();
        let approving_player = if first_player == P0 { P1 } else { P0 };

        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(first_token, abandoned_submission.clone())
            .expect("the pre-takeback capability must be accepted once");

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(first_player, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(approving_player, true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        let takeback_session = session.state.interaction_session_id.clone();
        assert!(
            takeback_session
                .as_ref()
                .is_some_and(is_takeback_interaction_session),
            "approved takeback must carry the server-owned lineage marker"
        );
        let persisted = session.to_persisted();
        drop(session);

        let db = Arc::new(CardDatabase::default());
        let mut restored = GameSession::from_persisted(persisted, &db, &ComboTable::default())
            .expect("a started post-takeback snapshot must restore");
        assert_ne!(
            restored.state.interaction_session_id,
            Some(InteractionSessionId(code.clone())),
            "a takeback restore must not fall back to the ordinary game-code namespace"
        );
        assert_ne!(
            restored.state.interaction_session_id, takeback_session,
            "a restart must rotate the takeback namespace again"
        );

        let stale_error = restored
            .handle_interaction(first_token, abandoned_submission)
            .expect_err("the pre-takeback capability must stay stale after restart");
        assert_eq!(stale_error, "That interaction has already changed.");

        let filtered = filter_state_for_player(&restored.state, first_player);
        let fresh_submission = match derive_viewer_interaction(
            &restored.state,
            &filtered,
            first_player,
        )
        .availability
        {
            InteractionAvailability::ProgressAvailable { witness } => witness,
            other => panic!("restored takeback state must publish a fresh witness, got {other:?}"),
        };
        assert_ne!(fresh_submission.interaction_id, abandoned_id);
        restored
            .handle_interaction(first_token, fresh_submission)
            .expect("the fresh post-restart capability must remain usable");
    }

    mod booster {
        include!("../../engine/tests/fixtures/player_damage/booster.rs");
        pub const LEGACY: &str =
            include_str!("../../engine/tests/fixtures/player_damage/legacy-booster.json");
    }

    #[test]
    fn booster_player_damage_history_after_owner_concedes() {
        let db = booster::database();
        let mut mgr = SessionManager::new();
        let (code, _) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".into(),
                None,
                3,
                MatchConfig::default(),
                None,
            )
            .unwrap();
        for _ in 1..3 {
            join_game(&mut mgr, &code, make_deck(), None).unwrap();
        }
        let mut current = mgr.try_session(&code).unwrap().to_persisted();
        let restore = |bytes: &[u8]| {
            let decoded = serde_json::from_slice(bytes).unwrap();
            GameSession::from_persisted(decoded, &db, &ComboTable::default())
        };
        let mut legacy = serde_json::to_value(&current).unwrap();
        legacy["state"] = serde_json::from_str(booster::LEGACY).unwrap();
        let error = restore(&serde_json::to_vec(&legacy).unwrap())
            .err()
            .expect("missing booster history");
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );

        current.state = PersistedGameState::capture(booster::after_cleanup(&db));
        let restored = restore(&serde_json::to_vec(&current).unwrap()).unwrap();
        booster::assert_payoff(restored.state);
    }

    mod momir {
        include!("../../engine/tests/fixtures/player_damage/momir.rs");
        pub const LEGACY: &str =
            include_str!("../../engine/tests/fixtures/player_damage/legacy-momir.json");
    }

    #[test]
    fn momir_player_damage_history_after_token_departs() {
        let db = momir::database();
        let (mgr, code, _, _) = setup_two_player_game();
        let mut current = mgr.try_session(&code).unwrap().to_persisted();
        let restore = |bytes: &[u8]| {
            let decoded = serde_json::from_slice(bytes).unwrap();
            GameSession::from_persisted(decoded, &db, &ComboTable::default())
        };
        let mut legacy = serde_json::to_value(&current).unwrap();
        legacy["state"] = serde_json::from_str(momir::LEGACY).unwrap();
        let error = restore(&serde_json::to_vec(&legacy).unwrap())
            .err()
            .expect("missing Momir history");
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );

        let state = momir::after_cleanup(db.clone());
        let seed = state.rng_seed;
        let rng = state.rng.clone();
        current.state = PersistedGameState::capture(state);
        let mut restored = restore(&serde_json::to_vec(&current).unwrap()).unwrap();
        // Server restore deliberately reseeds. Continue the scenario's seeded
        // stream so both adapters exercise the same two public rolls.
        restored.state.rng_seed = seed;
        restored.state.rng = rng;
        momir::assert_payoff(restored.state);
    }

    mod damage_restore {
        include!("../../engine/tests/fixtures/player_damage/restore.rs");
    }

    #[test]
    fn restore_player_damage_history_after_printed_refresh() {
        let db = damage_restore::database();
        damage_restore::assert_legacy_refresh(&db);
        let (mgr, code, _, _) = setup_two_player_game();
        let original = mgr.try_session(&code).unwrap().to_persisted();
        let restore = |bytes: &[u8]| {
            let decoded = serde_json::from_slice(bytes).unwrap();
            GameSession::from_persisted(decoded, &db, &ComboTable::default())
        };
        let mut legacy = serde_json::to_value(&original).unwrap();
        legacy["state"] = serde_json::from_str(damage_restore::LEGACY).unwrap();
        let error = restore(&serde_json::to_vec(&legacy).unwrap())
            .err()
            .expect("incomplete history");
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_PLAYER_DAMAGE_HISTORY"),
            "{error}"
        );
        assert_eq!(
            mgr.try_session(&code).unwrap().state_revision,
            original.state_revision
        );

        for hit in [true, false] {
            let mut current = original.clone();
            current.state = PersistedGameState::capture(damage_restore::after_cleanup(&db, hit));
            let restored = restore(&serde_json::to_vec(&current).unwrap()).unwrap();
            damage_restore::assert_payoff(restored.state, hit);
        }

        let mut no_reader = serde_json::to_value(&original).unwrap();
        no_reader["state"]["state"]
            .as_object_mut()
            .unwrap()
            .remove("player_damage_history")
            .unwrap();
        assert!(restore(&serde_json::to_vec(&no_reader).unwrap())
            .unwrap()
            .state
            .player_damage_history
            .is_empty());
    }

    #[test]
    fn player_damage_history_survives_trusted_server_restore() {
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};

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
        let (mgr, code, _, _) = setup_two_player_game();
        let mut persisted = mgr.try_session(&code).unwrap().to_persisted();
        persisted.state = PersistedGameState::capture(state.clone());
        let decoded = serde_json::from_slice(&serde_json::to_vec(&persisted).unwrap()).unwrap();
        let db = Arc::new(CardDatabase::from_json_str("{}").unwrap());
        let restored = GameSession::from_persisted(decoded, &db, &ComboTable::default()).unwrap();
        assert_eq!(
            restored.state.player_damage_history,
            state.player_damage_history
        );
    }

    /// Existing server snapshots wrote a raw `GameState` at `state`. That
    /// untrusted representation has no private shortcut transcript, so it
    /// must deserialize and resume at ordinary priority rather than preserving
    /// a protocol wait it cannot validate.
    #[test]
    fn persisted_session_restores_legacy_raw_state_and_current_trusted_envelope() {
        let (mgr, code, _token0, _token1) = setup_two_player_game();
        let (runner, stale_epoch) = precast_offer_runner();
        let mut persisted = mgr.try_session(&code).unwrap().to_persisted();

        let mut legacy_json = serde_json::to_value(&persisted)
            .expect("current persisted session serializes before compatibility rewrite");
        legacy_json["state"] = serde_json::to_value(runner.state())
            .expect("historical raw GameState representation serializes");
        let legacy: PersistedSession = serde_json::from_value(legacy_json)
            .expect("legacy raw persisted session remains decodable");
        assert!(matches!(&legacy.state, PersistedGameState::Raw(_)));

        let db = Arc::new(
            CardDatabase::from_mtgjson(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../data/mtgjson/test_fixture.json"),
            )
            .expect("parser fixture must contain Witherbloom Apprentice"),
        );
        let legacy_restored = GameSession::from_persisted(legacy, &db, &ComboTable::default())
            .expect("supported persisted format config");
        assert!(matches!(
            legacy_restored.state.waiting_for,
            WaitingFor::Priority { player } if player == P0
        ));

        persisted.state = PersistedGameState::capture(runner.state().clone());
        let trusted: PersistedSession = serde_json::from_value(
            serde_json::to_value(persisted).expect("trusted session serializes"),
        )
        .expect("trusted persisted session remains decodable");
        assert!(matches!(&trusted.state, PersistedGameState::Trusted(_)));
        let trusted_restored = GameSession::from_persisted(trusted, &db, &ComboTable::default())
            .expect("supported persisted format config");
        let fresh_epoch = match trusted_restored.state.waiting_for {
            WaitingFor::PrecastCopyShortcutOffer { epoch, .. } => epoch,
            ref other => panic!("trusted restore must reissue its offer, got {other:?}"),
        };
        assert_ne!(fresh_epoch, stale_epoch);
    }

    /// CR 508.1a + CR 805.10b: a server save from before the scoped attacker
    /// lists existed decodes them as empty, which would hide every attacker
    /// on the restored DeclareAttackers prompt. `from_persisted` rebuilds
    /// the combat declaration after finalization, so the restored prompt
    /// carries the Bear in both the bulk list (Attack with All) and the
    /// per-owner list (card clicks). A restore that skipped the rebuild
    /// would leave both lists empty.
    #[test]
    fn legacy_server_save_restores_selectable_bear() {
        fn strip_scoped_attacker_lists(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Object(object) => {
                    object.remove("declarer_valid_attacker_ids");
                    object.remove("valid_attacker_ids_by_owner");
                    for child in object.values_mut() {
                        strip_scoped_attacker_lists(child);
                    }
                }
                serde_json::Value::Array(values) => {
                    for child in values {
                        strip_scoped_attacker_lists(child);
                    }
                }
                _ => {}
            }
        }

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let mut runner: GameRunner = scenario.build();
        for (_, object) in runner.state_mut().objects.iter_mut() {
            object.summoning_sick = false;
        }
        runner.state_mut().phase = Phase::DeclareAttackers;
        let prompt = engine::game::combat::build_declare_attackers_waiting_for(runner.state(), P0);
        runner.state_mut().waiting_for = prompt;

        let mut saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
            .expect("a declare-attackers game must serialize");
        strip_scoped_attacker_lists(&mut saved);
        let json = saved.to_string();
        assert!(
            !json.contains("declarer_valid_attacker_ids"),
            "the fixture must predate the scoped lists"
        );
        let state: PersistedGameState =
            serde_json::from_str(&json).expect("a legacy save must decode");
        let row = PersistedSession {
            game_code: "legacy-attackers".to_string(),
            state_revision: 0,
            ai_driver_fault: None,
            next_ai_driver_fault_id: 0,
            state,
            player_tokens: Vec::new(),
            deck_choices: Vec::new(),
            display_names: vec!["a".to_string(), "b".to_string()],
            timer_seconds: None,
            player_count: 2,
            ai_seats: Vec::new(),
            ai_difficulties: HashMap::new(),
            game_started: true,
            start_when_full: true,
            ranked: false,
            password_protected: false,
            booster_pack_pool: None,
            lobby_meta: None,
            deck_pools: Vec::new(),
        };
        let db = Arc::new(
            CardDatabase::from_mtgjson(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../data/mtgjson/test_fixture.json"),
            )
            .expect("parser fixture must load"),
        );
        let restored = GameSession::from_persisted(row, &db, &ComboTable::default())
            .expect("a legacy server save must restore");
        match &restored.state.waiting_for {
            WaitingFor::DeclareAttackers {
                declarer_valid_attacker_ids,
                valid_attacker_ids_by_owner,
                ..
            } => {
                assert!(
                    declarer_valid_attacker_ids.contains(&bear),
                    "the rebuilt bulk list must offer the Bear, got {declarer_valid_attacker_ids:?}"
                );
                assert!(
                    valid_attacker_ids_by_owner
                        .get(&P0)
                        .is_some_and(|offered| offered.contains(&bear)),
                    "the rebuilt per-owner list must offer the Bear to its owner, got {valid_attacker_ids_by_owner:?}"
                );
            }
            other => panic!("the restored game must park on DeclareAttackers, got {other:?}"),
        }
    }

    /// Player A acts, then player B acts. A's takeback request must restore
    /// the state to right before A's *own* action — not merely undo B's more
    /// recent action while leaving A's action intact. Regression test for a
    /// bug where `takeback_history` ignored which player produced each
    /// checkpoint and always restored the single most recent global entry.
    #[test]
    fn takeback_restores_requesters_own_action_not_latest_global_action() {
        let (mgr, code, token0, token1) = setup_two_player_game();

        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (player_a, token_a, player_b, token_b) = if priority_player == PlayerId(0) {
            (PlayerId(0), token0.clone(), PlayerId(1), token1.clone())
        } else {
            (PlayerId(1), token1.clone(), PlayerId(0), token0.clone())
        };

        let state_before_a = mgr.try_session(&code).unwrap().state.clone();

        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token_a, GameAction::PassPriority);
        assert!(
            result.is_ok(),
            "A's PassPriority should succeed: {:?}",
            result.err()
        );
        let state_after_a = mgr.try_session(&code).unwrap().state.clone();
        assert_ne!(
            state_after_a.waiting_for, state_before_a.waiting_for,
            "sanity: A's action should have changed turn state"
        );

        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token_b, GameAction::PassPriority);
        assert!(
            result.is_ok(),
            "B's PassPriority should succeed: {:?}",
            result.err()
        );
        let state_after_b = mgr.try_session(&code).unwrap().state.clone();
        assert_ne!(
            state_after_b.waiting_for, state_after_a.waiting_for,
            "sanity: B's action should have changed turn state further"
        );

        // A requests a takeback — must target the checkpoint before A's own
        // action, not the checkpoint before B's (more recent) action.
        let mut session = mgr.try_session(&code).unwrap();
        let outcome = session
            .request_takeback(player_a, RewindTarget::LastAction)
            .unwrap();
        assert_eq!(outcome, TakebackOutcome::Pending);
        let outcome = session.respond_takeback(player_b, true).unwrap();
        assert_eq!(
            outcome,
            TakebackOutcome::Resolved(TakebackResolution::Approved)
        );

        assert_eq!(
            session.state.waiting_for, state_before_a.waiting_for,
            "takeback must restore to before the REQUESTER's own action"
        );
        assert_ne!(
            session.state.waiting_for, state_after_a.waiting_for,
            "must not merely undo only the other player's later action"
        );
    }

    /// A single decline withdraws the request and leaves state untouched.
    #[test]
    fn takeback_decline_leaves_state_untouched() {
        let (mgr, code, token0, token1) = setup_two_player_game();
        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (acting_token, other_player) = if priority_player == PlayerId(0) {
            (token0.clone(), PlayerId(1))
        } else {
            (token1.clone(), PlayerId(0))
        };

        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&acting_token, GameAction::PassPriority);
        let state_after_pass = mgr.try_session(&code).unwrap().state.clone();

        let mut session = mgr.try_session(&code).unwrap();
        session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();
        let outcome = session.respond_takeback(other_player, false).unwrap();
        assert_eq!(
            outcome,
            TakebackOutcome::Resolved(TakebackResolution::Declined)
        );
        assert!(!session.takeback.is_pending());
        assert_eq!(session.state.waiting_for, state_after_pass.waiting_for);
    }

    /// The requester can withdraw their own request before anyone responds;
    /// nobody else may cancel it.
    #[test]
    fn takeback_cancel_is_requester_only() {
        let (mgr, code, token0, token1) = setup_two_player_game();
        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (acting_token, other_player) = if priority_player == PlayerId(0) {
            (token0.clone(), PlayerId(1))
        } else {
            (token1.clone(), PlayerId(0))
        };

        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&acting_token, GameAction::PassPriority);
        let mut session = mgr.try_session(&code).unwrap();
        session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();

        assert!(session.cancel_takeback(other_player).is_err());
        assert!(session.takeback.is_pending());

        assert!(session.cancel_takeback(priority_player).is_ok());
        assert!(!session.takeback.is_pending());
    }

    /// With no prior action, there is nothing to take back.
    #[test]
    fn takeback_with_no_history_is_rejected() {
        let (mgr, code, token0, _token1) = setup_two_player_game();
        let _ = token0;
        let mut session = mgr.try_session(&code).unwrap();
        let player = match &session.state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        assert!(session
            .request_takeback(player, RewindTarget::LastAction)
            .is_err());
    }

    /// While a takeback request is pending, new actions are rejected so the
    /// table can't race the vote.
    #[test]
    fn action_rejected_while_takeback_pending() {
        let (mgr, code, token0, token1) = setup_two_player_game();
        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (acting_token, other_token) = if priority_player == PlayerId(0) {
            (token0.clone(), token1.clone())
        } else {
            (token1.clone(), token0.clone())
        };

        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&acting_token, GameAction::PassPriority);
        let mut session = mgr.try_session(&code).unwrap();
        session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();

        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(&other_token, GameAction::PassPriority, None)
            .expect_err("action should be rejected while a takeback is pending");
        assert!(matches!(
            result,
            SessionActionError::Rejected(rejection)
                if rejection.code
                    == engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed
        ));
    }

    /// A solo human vs. AI seats auto-resolves their own takeback request —
    /// there's nobody else at the table to ask.
    #[test]
    fn takeback_auto_approves_for_sole_human_seat() {
        let mut mgr = SessionManager::new();
        let db = Arc::new(engine::database::CardDatabase::default());
        let (code, _token) = mgr
            .create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");

        let mut session = mgr.try_session(&code).unwrap();
        // Force a known checkpoint to take back to, since the AI may have
        // already acted past mulligans by the time the game starts.
        session.push_takeback_snapshot(PlayerId(0));
        let outcome = session
            .request_takeback(PlayerId(0), RewindTarget::LastAction)
            .unwrap();
        assert_eq!(
            outcome,
            TakebackOutcome::Resolved(TakebackResolution::Approved)
        );
    }

    /// `pending_takeback_message` is what a reconnecting socket replays to
    /// learn about an in-flight vote — `None` when nothing is pending, and
    /// the requester's identity once a request exists.
    #[test]
    fn pending_takeback_message_reflects_request_state() {
        let (mgr, code, token0, token1) = setup_two_player_game();
        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let acting_token = if priority_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        assert!(mgr
            .try_session(&code)
            .unwrap()
            .pending_takeback_message()
            .is_none());

        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(acting_token, GameAction::PassPriority);
        let mut session = mgr.try_session(&code).unwrap();
        session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();

        match session.pending_takeback_message() {
            Some(crate::protocol::ServerMessage::TakebackRequested {
                requester, voters, ..
            }) => {
                assert_eq!(requester, priority_player);
                assert_eq!(voters, vec![PlayerId(1 - priority_player.0)]);
            }
            other => panic!("expected TakebackRequested, got {:?}", other),
        }
    }

    /// GH #1507 regression guard: a pending takeback request must survive a
    /// disconnect/reconnect cycle so the reconnecting socket can still be
    /// told about it (see `pending_takeback_message` and the phase-server
    /// Reconnect handler that replays it).
    #[test]
    fn pending_takeback_survives_disconnect_and_reconnect() {
        let (mut mgr, code, token0, token1) = setup_two_player_game();
        let priority_player = match &mgr.try_session(&code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } => *player,
            other => panic!("expected Priority, got {:?}", other),
        };
        let (acting_token, approver, approver_token) = if priority_player == PlayerId(0) {
            (token0.clone(), PlayerId(1), token1.clone())
        } else {
            (token1.clone(), PlayerId(0), token0.clone())
        };

        let _ = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&acting_token, GameAction::PassPriority);
        let mut session = mgr.try_session(&code).unwrap();
        session
            .request_takeback(priority_player, RewindTarget::LastAction)
            .unwrap();

        drop(session);
        handle_disconnect(&mut mgr, &code, approver);
        let reconnected_state = handle_reconnect(&mut mgr, &code, &approver_token);
        assert!(
            reconnected_state.is_ok(),
            "reconnect should succeed: {:?}",
            reconnected_state.err()
        );

        let session = mgr.try_session(&code).unwrap();
        assert!(
            session.takeback.is_pending(),
            "the pending takeback must still be there for the reconnecting socket to be told about"
        );
        match session.pending_takeback_message() {
            Some(crate::protocol::ServerMessage::TakebackRequested { voters, .. }) => {
                assert_eq!(voters, vec![approver]);
            }
            other => panic!("expected TakebackRequested, got {:?}", other),
        }
    }

    /// GH #1507 follow-up: `run_ai` must not advance the authoritative state
    /// while a takeback vote is pending — AI moves bypass `handle_action`'s
    /// pending-takeback guard entirely (they mutate `self.state` directly),
    /// so without an explicit check here a reconnecting human's follow-up AI
    /// turn (or any other `run_ai` call site) could move the state out from
    /// under the snapshot the table is voting to roll back to.
    #[test]
    fn run_ai_is_noop_while_takeback_is_pending() {
        let mut mgr = SessionManager::new();
        let (code, _token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                None,
            )
            .expect("supported format config");
        let (_token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (_token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        // Retroactively mark seat 2 as AI-controlled (server-side bookkeeping
        // only — the engine state itself has no notion of AI seats), and
        // hand it a known legal action: an undecided mulligan. This is
        // exactly the kind of action `run_ai` would otherwise resolve.
        let ai_pid = PlayerId(2);
        let mut session = mgr.try_session(&code).unwrap();
        session.ai_seats.insert(ai_pid);
        session.ai_configs.insert(
            ai_pid,
            phase_ai::config::create_config_for_players(AiDifficulty::Easy, Platform::Native, 3),
        );
        session.state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![engine::types::game_state::MulliganDecisionEntry {
                free_reveals_taken: 0,
                player: ai_pid,
                mulligan_count: 0,
                phase: engine::types::game_state::MulliganDecisionPhase::Declare,
            }],
            free_first_mulligan: true,
            declared: Vec::new(),
        };

        // Player 0 requests a takeback; with two human seats (0 and 1) it
        // stays Pending until player 1 also approves.
        session.push_takeback_snapshot(PlayerId(0));
        let outcome = session
            .request_takeback(PlayerId(0), RewindTarget::LastAction)
            .unwrap();
        assert_eq!(outcome, TakebackOutcome::Pending);

        let state_before = session.state.clone();
        let ai_results = session.run_ai();
        assert!(
            ai_results.transitions.is_empty(),
            "run_ai must no-op while a takeback vote is pending, even though the AI seat has a legal action"
        );
        assert_eq!(
            session.state.waiting_for, state_before.waiting_for,
            "authoritative state must not move while a takeback vote is pending"
        );
    }

    // ── Concessions during a takeback vote ───────────────────────────────

    /// P0's open takeback vote, with P1 as its voter.
    fn open_vote_by_p0(mgr: &SessionManager, code: &str) {
        let mut session = mgr.try_session(code).unwrap();
        session.push_takeback_snapshot(PlayerId(0));
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
    }

    /// CR 104.3a: "A player who concedes leaves the game immediately." The
    /// concession commits at the engine's action boundary; when its follow-up
    /// auto-pass resolves an unrepresentable energy gain, that follow-up is
    /// discarded and the session still publishes the departure and its events.
    /// The next ordinary action starts without any concession state and is
    /// rejected by the same failing tail. The stack entry is built in code: no
    /// printed card's ability only gives energy from a hand-placed stack entry;
    /// the nearest printed card is Fabrication Module ("{4}, {T}: You get
    /// {E}.").
    #[test]
    fn a_concession_with_a_failing_follow_up_is_published_by_the_session() {
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                None,
            )
            .expect("a three-player game");
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let tokens = [token0, token1, token2];
        keep_opening_hands(&mgr, &code, &tokens);

        let (holder, conceder) = {
            let mut session = mgr.try_session(&code).unwrap();
            let state = &mut session.state;
            let holder = state.active_player;
            let conceder = state
                .players
                .iter()
                .map(|player| player.id)
                .find(|id| *id != holder)
                .expect("another seat");
            state.waiting_for = WaitingFor::Priority { player: holder };
            state.priority_player = holder;
            state.players[usize::from(holder.0)].energy = u32::MAX - 1;
            state.stack = vec![StackEntry {
                id: ObjectId(9_001),
                source_id: ObjectId(9_001),
                controller: holder,
                kind: StackEntryKind::ActivatedAbility {
                    source_id: ObjectId(9_001),
                    ability: Box::new(ResolvedAbility::new(
                        Effect::GainEnergy {
                            amount: QuantityExpr::Fixed { value: 2 },
                        },
                        vec![],
                        ObjectId(9_001),
                        holder,
                    )),
                },
            }]
            .into();
            let living: Vec<_> = state
                .players
                .iter()
                .map(|player| player.id)
                .filter(|id| *id != conceder)
                .collect();
            for player in living {
                state.auto_pass.insert(
                    player,
                    AutoPassMode::UntilStackEmpty {
                        initial_stack_len: 1,
                        policy: Default::default(),
                    },
                );
            }
            (holder, conceder)
        };

        let handled = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &tokens[usize::from(conceder.0)],
                GameAction::Concede {
                    player_id: conceder,
                },
                None,
            )
            .expect("CR 104.3a: the concession is published");
        assert!(
            handled.result.1.iter().any(|event| matches!(
                event,
                GameEvent::PlayerEliminated { player_id } if *player_id == conceder
            )),
            "the departure event is in the published event batch"
        );
        {
            let session = mgr.try_session(&code).unwrap();
            assert!(session.state.players[usize::from(conceder.0)].is_eliminated);
            assert_eq!(
                session.state.stack.len(),
                1,
                "the failed tail is discarded whole"
            );
            assert_eq!(
                session.state.players[usize::from(holder.0)].energy,
                u32::MAX - 1
            );
        }

        mgr.try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &tokens[usize::from(holder.0)],
                GameAction::PassPriority,
                None,
            )
            .expect_err("the next ordinary action owns no concession and is rejected");
        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.stack.len(),
            1,
            "the rejected action is restored"
        );
        assert!(!session.state.players[usize::from(holder.0)].is_eliminated);
    }

    /// S1. A game concession is admitted during a vote and reports the
    /// withdrawal; every other action stays frozen.
    #[test]
    fn a_game_concession_during_a_vote_is_accepted_and_withdraws_it() {
        let (mgr, code, _token0, token1) = setup_two_player_game();
        open_vote_by_p0(&mgr, &code);

        let frozen = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(&token1, GameAction::PassPriority, None)
            .expect_err("the vote freezes every other action");
        assert!(matches!(
            frozen,
            SessionActionError::Rejected(rejection)
                if rejection.code
                    == engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed
        ));

        let handled = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token1,
                GameAction::Concede {
                    player_id: PlayerId(1),
                },
                None,
            )
            .expect("a concession is admitted during a vote");
        assert_eq!(handled.takeback, Some(TakebackResolution::Withdrawn));
        assert!(!mgr.try_session(&code).unwrap().takeback.is_pending());
    }

    fn started_bo3_duel() -> (SessionManager, String, String, String) {
        use engine::types::match_config::MatchType;
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig {
                    match_type: MatchType::Bo3,
                    ..Default::default()
                },
                None,
            )
            .expect("supported format config");
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        keep_opening_hands(&mgr, &code, &[token0.clone(), token1.clone()]);
        (mgr, code, token0, token1)
    }

    /// S2. A match concession is admitted during a vote and reports the
    /// withdrawal.
    #[test]
    fn a_match_concession_during_a_vote_is_accepted_and_withdraws_it() {
        let (mgr, code, _token0, token1) = started_bo3_duel();
        open_vote_by_p0(&mgr, &code);
        let (_, handled) = mgr
            .try_session(&code)
            .unwrap()
            .handle_match_concede_outcome(&token1)
            .expect("a match concession is admitted during a vote");
        assert_eq!(handled.takeback, Some(TakebackResolution::Withdrawn));
        assert!(!mgr.try_session(&code).unwrap().takeback.is_pending());

        let (mgr, code, _token0, token1) = started_bo3_duel();
        let (_, handled) = mgr
            .try_session(&code)
            .unwrap()
            .handle_match_concede_outcome(&token1)
            .expect("a match concession with no vote");
        assert_eq!(handled.takeback, None);
    }

    /// A staged settlement leaves the session's match untouched until it is
    /// applied, and is applied at the revision it was staged for.
    #[test]
    fn a_staged_settlement_changes_nothing_until_applied() {
        use engine::types::game_state::WaitingFor;
        use engine::types::match_config::{MatchForfeitCause, MatchPhase};

        let (mgr, code, _token0, _token1) = started_bo3_duel();
        let mut session = mgr.try_session(&code).unwrap();
        let before_revision = session.state_revision;
        let before_wait = session.state.waiting_for.clone();

        let staged = session
            .stage_settlement(Some(PlayerId(1)))
            .expect("a two-seat match can be settled")
            .expect("a match in progress has an outcome to settle");
        assert_eq!(session.state_revision, before_revision);
        assert_eq!(session.state.waiting_for, before_wait);
        assert_eq!(session.state.match_phase, MatchPhase::InGame);
        assert_eq!(
            staged.state().waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        );
        assert_eq!(staged.revision(), before_revision + 1);

        let (revision, result) = session.apply_settlement(staged);
        assert_eq!(revision, before_revision + 1);
        assert_eq!(session.state_revision, revision);
        assert_eq!(session.state.match_phase, MatchPhase::Completed);
        assert_eq!(
            session
                .state
                .match_forfeit_result
                .map(|result| result.cause),
            Some(MatchForfeitCause::EventSettlement)
        );
        assert_eq!(result.0.waiting_for, session.state.waiting_for);
        assert!(session
            .stage_settlement(Some(PlayerId(1)))
            .expect("settling again is accepted")
            .is_none());
    }

    /// Bolt-AI: three seats at P0's precombat main. P0 (human) holds a Mountain
    /// on the battlefield and one in hand, and has cast Lightning Bolt at P2
    /// (human, 3 life); P1 is an AI seat. The Bolt is on the stack and P0 holds
    /// priority.
    fn bolt_ai_session() -> (SessionManager, String, [String; 3]) {
        const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(FormatConfig::free_for_all()),
            )
            .expect("supported format config");
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut scenario = GameScenario::new_n_player(3, 23);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(PlayerId(2), 3);
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Red);
        scenario.add_land_to_hand(P0, "Mountain");
        let bolt = scenario
            .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 0,
            })
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&bolt].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Lightning Bolt is castable");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(2))),
            })
            .expect("P2 is a legal target");
        assert_eq!(runner.state().stack.len(), 1);

        {
            let mut session = mgr.try_session(&code).unwrap();
            session.state = runner.state().clone();
            session.ai_session = None;
            session.ai_seats.insert(P1);
            session.ai_configs.insert(
                P1,
                phase_ai::config::create_config_for_players(
                    AiDifficulty::Easy,
                    Platform::Native,
                    3,
                ),
            );
        }
        (mgr, code, [token0, token1, token2])
    }

    fn holds_play_land(actions: &[GameAction]) -> bool {
        actions
            .iter()
            .any(|action| matches!(action, GameAction::PlayLand { .. }))
    }

    /// Bolt-AI after the Bolt killed P2, with a takeback requested by P0 pending.
    fn bolt_vote_pending() -> (SessionManager, String, [String; 3]) {
        let (mgr, code, [token0, token1, token2]) = bolt_ai_session();
        bolt_kills_p2(&mgr, &code, &token0, &token2);
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .request_takeback(P0, RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending)
        );
        (mgr, code, [token0, token1, token2])
    }

    fn bolt_kills_p2(mgr: &SessionManager, code: &str, token0: &str, token2: &str) {
        mgr.try_session(code)
            .unwrap()
            .handle_action(token0, GameAction::PassPriority)
            .expect("P0 passes");
        let ai = mgr.try_session(code).unwrap().run_ai();
        assert!(ai.failure.is_none(), "{:?}", ai.failure);
        mgr.try_session(code)
            .unwrap()
            .handle_action(token2, GameAction::PassPriority)
            .expect("P2's pass resolves the Bolt");
        let session = mgr.try_session(code).unwrap();
        assert_eq!(session.state.eliminated_players, vec![PlayerId(2)]);
        assert!(session.state.stack.is_empty());
        assert!(holds_play_land(
            &engine_legal_actions_full(&session.state).0
        ));
    }

    /// S3. A target-branch voter's no-op concession approves the vote through
    /// the action handler, which returns the restored state with the
    /// requester's decision inputs and no batch from the discarded branch.
    #[test]
    fn a_voters_noop_concession_returns_the_restored_state_and_its_decision() {
        let (mgr, code, [_token0, _token1, token2]) = bolt_vote_pending();
        let handled = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token2,
                GameAction::Concede {
                    player_id: PlayerId(2),
                },
                None,
            )
            .expect("a concession is admitted during a vote");
        assert_eq!(handled.takeback, Some(TakebackResolution::Approved));
        let (state, events, legal_actions, log_entries, ..) = handled.result;
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.stack.len(), 1, "the Bolt is back on the stack");
        assert!(state.eliminated_players.is_empty());
        assert_eq!(state.players[2].life, 3);
        assert!(events.is_empty(), "{events:?}");
        assert!(log_entries.is_empty(), "{log_entries:?}");
        let session = mgr.try_session(&code).unwrap();
        assert_eq!(legal_actions, engine_legal_actions_full(&session.state).0);
        assert!(!holds_play_land(&legal_actions));
    }

    /// S3b. An auto-pass armed for P0 runs on P2's no-op concession. Without a
    /// vote its passes reach the result and the game log; when the concession
    /// approves the vote, the handler returns and logs none of them.
    #[test]
    fn an_approving_concession_drops_the_batches_of_the_branch_it_discards() {
        let concede_with_armed_auto_pass = |mgr: &SessionManager, code: &str, token2: &str| {
            let dir = tempfile::tempdir().unwrap();
            {
                let mut session = mgr.try_session(code).unwrap();
                session.game_log = Arc::new(GameFileCache::new(dir.path().to_path_buf()));
                session.state.auto_pass.insert(
                    P0,
                    AutoPassMode::UntilTurnBoundary {
                        until: engine::types::game_state::TurnBoundary::EndOfCurrentTurn,
                    },
                );
            }
            let handled = mgr
                .try_session(code)
                .unwrap()
                .handle_action_with_card_db_outcome(
                    token2,
                    GameAction::Concede {
                        player_id: PlayerId(2),
                    },
                    None,
                )
                .expect("P2's concession is admitted");
            let logged = std::fs::read_to_string(dir.path().join(format!("{code}.events.jsonl")))
                .unwrap_or_default();
            (handled, logged)
        };

        let (mgr, code, [token0, _token1, token2]) = bolt_ai_session();
        bolt_kills_p2(&mgr, &code, &token0, &token2);
        let (handled, logged) = concede_with_armed_auto_pass(&mgr, &code, &token2);
        assert_eq!(handled.takeback, None);
        let (state, events, _, log_entries, ..) = handled.result;
        assert_ne!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(!events.is_empty());
        assert!(!log_entries.is_empty());
        assert!(!logged.is_empty());

        let (mgr, code, [_token0, _token1, token2]) = bolt_vote_pending();
        let (handled, logged) = concede_with_armed_auto_pass(&mgr, &code, &token2);
        assert_eq!(handled.takeback, Some(TakebackResolution::Approved));
        let (state, events, _, log_entries, ..) = handled.result;
        assert_eq!(state.stack.len(), 1, "the Bolt is back on the stack");
        assert!(events.is_empty(), "{events:?}");
        assert!(log_entries.is_empty(), "{log_entries:?}");
        assert!(logged.is_empty(), "{logged}");
    }

    // ── Turn-boundary rewind tests ───────────────────────────────────────

    /// `make_deck` is ten cards, so a fixture that drives several turns decks a
    /// player out and ends the game before it reaches the boundary under test.
    /// Padding the libraries keeps the *rewind* behaviour the thing being
    /// measured rather than CR 104.3c.
    fn padded_game(hosting: HostingMode) -> (SessionManager, String, String, String) {
        let (mgr, code, token0, token1) = setup_two_player_game();
        {
            let mut session = mgr.try_session(&code).unwrap();
            session.set_hosting(hosting);
            for seat in 0..session.player_count {
                for _ in 0..80 {
                    engine::game::zones::create_object(
                        &mut session.state,
                        engine::types::identifiers::CardId(9000),
                        PlayerId(seat),
                        "Library Filler".to_string(),
                        Zone::Library,
                    );
                }
            }
        }
        (mgr, code, token0, token1)
    }

    /// The desktop sidecar. `hosting` is a property of the process, so stamping
    /// it directly is exactly what `SessionManager::restore_session` does.
    fn single_user_game() -> (SessionManager, String, String, String) {
        padded_game(HostingMode::SingleUser)
    }

    /// Issue #9079: only the ended game's own host token reads its state, only
    /// the latest ended game is kept, and a shared instance leaves no record.
    #[test]
    fn an_ended_game_is_kept_for_its_local_host_only() {
        let (mut mgr, code, host, guest) = single_user_game();
        assert!(mgr.ended_game_state(&host).is_none());

        let ended = EndedGame::of(&mgr.try_session(&code).unwrap()).unwrap();
        let turn = mgr.try_session(&code).unwrap().state.turn_number;
        mgr.retain_ended_game(ended);
        assert!(mgr.remove_game(&code));
        assert_eq!(mgr.ended_game_state(&host).unwrap().turn_number, turn);
        assert!(mgr.ended_game_state(&guest).is_none());
        assert!(mgr.ended_game_state("").is_none());

        let (later, later_code, later_host, _) = single_user_game();
        mgr.retain_ended_game(EndedGame::of(&later.try_session(&later_code).unwrap()).unwrap());
        assert!(mgr.ended_game_state(&later_host).is_some());
        assert!(mgr.ended_game_state(&host).is_none());

        let (shared, shared_code, _, _) = padded_game(HostingMode::Shared);
        assert!(EndedGame::of(&shared.try_session(&shared_code).unwrap()).is_none());
    }

    fn priority_token(mgr: &SessionManager, code: &str, token0: &str, token1: &str) -> String {
        match &mgr.try_session(code).unwrap().state.waiting_for {
            WaitingFor::Priority { player } if *player == PlayerId(0) => token0.to_string(),
            WaitingFor::Priority { .. } => token1.to_string(),
            other => panic!("expected Priority, got {other:?}"),
        }
    }

    /// Passes priority (through the real `handle_action` path, so every capture
    /// site runs) until `turn_number` advances. Returns the new turn number.
    fn advance_one_turn(mgr: &mut SessionManager, code: &str, token0: &str, token1: &str) -> u32 {
        let start = mgr.try_session(code).unwrap().state.turn_number;
        for _ in 0..400 {
            if mgr.try_session(code).unwrap().state.turn_number > start {
                return mgr.try_session(code).unwrap().state.turn_number;
            }
            if !matches!(
                mgr.try_session(code).unwrap().state.waiting_for,
                WaitingFor::Priority { .. }
            ) {
                panic!(
                    "fixture stalled outside Priority: {:?}",
                    mgr.try_session(code).unwrap().state.waiting_for
                );
            }
            let token = priority_token(mgr, code, token0, token1);
            mgr.try_session(code)
                .unwrap()
                .handle_action(&token, GameAction::PassPriority)
                .expect("PassPriority through the real transition handler");
        }
        panic!("fixture never reached the next turn");
    }

    /// **R6 — BLOCKER 1.** `turn_number` is *assigned* 1 at each game's start of
    /// a Bo3 match, not carried across the match, and `ChoosePlayDraw` runs
    /// through `handle_action` — a capture site. Without retiring both rings at
    /// the game boundary, `rewind_options()` republishes a *finished game's*
    /// turn numbers and `TurnStart { n }` resolves by first match to that
    /// finished game's board.
    ///
    /// This fixture SPANS the game boundary deliberately: a single-game version
    /// of this test goes green with the defect live.
    #[test]
    fn a_bo3_game_boundary_retires_both_rewind_rings() {
        let (mut mgr, code, token0, token1) = single_user_game();
        advance_one_turn(&mut mgr, &code, &token0, &token1);
        advance_one_turn(&mut mgr, &code, &token0, &token1);

        let game_one_options = mgr.try_session(&code).unwrap().rewind_options();
        assert!(
            game_one_options.iter().any(|o| o.turn_number == 2),
            "reach guard: game 1 must actually have published turn 2 — got {game_one_options:?}"
        );
        assert!(
            mgr.try_session(&code)
                .unwrap()
                .takeback
                .history()
                .next()
                .is_some(),
            "reach guard: the action ring must be non-empty before the boundary"
        );

        // Hand the session the between-games pause the engine itself produces
        // after game 1 ends, then take the real `ChoosePlayDraw` action through
        // `handle_action`.
        let chooser = PlayerId(1);
        {
            let mut session = mgr.try_session(&code).unwrap();
            // The between-games rebuild sources game 2's decks from
            // `state.deck_pools`, which the production `GameSession::start_game`
            // path fills via `load_and_hydrate_decks`. This fixture reaches a
            // started game without a `CardDatabase`, so seed them here.
            session.state.deck_pools = (0..2)
                .map(|seat| engine::types::game_state::PlayerDeckPool {
                    player: PlayerId(seat),
                    registered_main: std::sync::Arc::new(make_deck().main_deck),
                    current_main: std::sync::Arc::new(make_deck().main_deck),
                    ..Default::default()
                })
                .collect();
            session.state.match_phase = engine::types::match_config::MatchPhase::BetweenGames;
            session.state.match_score = engine::types::match_config::MatchScore {
                p0_wins: 1,
                p1_wins: 0,
                draws: 0,
            };
            session.state.game_number = 2;
            session.state.next_game_chooser = Some(chooser);
            session.state.sideboard_submitted.clear();
            session.state.waiting_for = WaitingFor::BetweenGamesChoosePlayDraw {
                player: chooser,
                game_number: 2,
                score: session.state.match_score,
            };
        }
        mgr.try_session(&code)
            .unwrap()
            .handle_action(&token1, GameAction::ChoosePlayDraw { play_first: true })
            .expect("the between-games choice is a normal authoritative transition");

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(session.state.game_number, 2, "sanity: game 2 is live");
        assert!(
            session.takeback.history().next().is_none(),
            "the action ring belongs to the finished game and must be retired"
        );

        let options = session.rewind_options();
        assert_eq!(
            options,
            vec![RewindOption {
                turn_number: 1,
                active_player: session.state.active_player,
            }],
            "game 2 must publish only its own opening boundary — got {options:?}"
        );

        let mut seen: Vec<u32> = options.iter().map(|o| o.turn_number).collect();
        let before_dedup = seen.len();
        seen.dedup();
        assert_eq!(before_dedup, seen.len(), "no two options may share a turn");
        drop(session);

        // The severest consequence, asserted directly: a turn number that
        // belonged to the FINISHED game must no longer be resolvable at all.
        let mut session = mgr.try_session(&code).unwrap();
        let refusal = session
            .request_takeback(PlayerId(0), RewindTarget::TurnStart { turn_number: 2 })
            .expect_err("game 1's turn 2 must not be reachable from game 2");
        assert!(
            refusal.contains("no longer available"),
            "unexpected refusal: {refusal}"
        );
        assert_eq!(
            session.state.game_number, 2,
            "the refused request must not have installed a previous game's board"
        );
    }

    /// R7. On the sidecar a sole human seat auto-approves, and the restored
    /// turn stays selectable — `retain(<=)`, not `retain(<)` — which is what
    /// makes turn rewind repeatable rather than self-consuming.
    #[test]
    fn single_user_turn_rewind_auto_approves_and_stays_reselectable() {
        let (mut mgr, code, token0, token1) = single_user_game();
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));
        let turn_two = advance_one_turn(&mut mgr, &code, &token0, &token1);
        let turn_three = advance_one_turn(&mut mgr, &code, &token0, &token1);

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved)),
            "a sole human seat has nobody to ask"
        );
        assert_eq!(session.state.turn_number, turn_two);
        assert!(!session.takeback.is_pending(), "interlock released");

        let options = session.rewind_options();
        assert!(
            options.iter().any(|o| o.turn_number == turn_two),
            "`retain(<=)`: the restored turn must remain selectable — got {options:?}"
        );
        assert!(
            !options.iter().any(|o| o.turn_number == turn_three),
            "boundaries after the restored one belong to the discarded branch"
        );

        // Repeatable: the same target again, with no intervening action.
        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert_eq!(session.state.turn_number, turn_two);
    }

    /// R12. An approved rewind prunes only the discarded branch. Fails under
    /// both `clear()` and `retain(<)`.
    #[test]
    fn approved_rewind_prunes_only_the_discarded_branch() {
        let (mut mgr, code, token0, token1) = single_user_game();
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));
        let turn_two = advance_one_turn(&mut mgr, &code, &token0, &token1);
        let turn_three = advance_one_turn(&mut mgr, &code, &token0, &token1);
        let turn_four = advance_one_turn(&mut mgr, &code, &token0, &token1);

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_three
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        let turns: Vec<u32> = session
            .rewind_options()
            .iter()
            .map(|o| o.turn_number)
            .collect();
        assert!(
            turns.contains(&turn_two),
            "an earlier ancestor must survive — this is not a disguised clear(): {turns:?}"
        );
        assert!(
            turns.contains(&turn_three),
            "`retain(<=)` keeps the restored turn: {turns:?}"
        );
        assert!(
            !turns.contains(&turn_four),
            "the discarded branch must be gone: {turns:?}"
        );
    }

    /// **R9 — M5.** A shared server publishes nothing and refuses a turn rewind
    /// with the EXPLICIT gate message, not a vacuous empty-ring miss. The
    /// over-scoping guard is the third assertion: `LastAction` on the same
    /// session must still succeed, proving the gate scoped only `TurnStart` and
    /// did not regress shipped GH #1507 takeback.
    #[test]
    fn an_online_session_publishes_no_rewind_targets_and_refuses_a_turn_start() {
        let (mut mgr, code, token0, token1) = padded_game(HostingMode::Shared);
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));
        let turn_two = advance_one_turn(&mut mgr, &code, &token0, &token1);

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(session.hosting, HostingMode::Shared, "sanity");
        assert!(session.rewind_options().is_empty());
        assert!(
            session.takeback.turn_history_len() == 0,
            "capture is gated too"
        );

        let turn_before = session.state.turn_number;
        let refusal = session
            .request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two,
                },
            )
            .expect_err("a shared host must refuse turn rewind");
        assert!(
            refusal.contains("not available in this game"),
            "must be the explicit policy refusal, not the empty-ring miss: {refusal}"
        );
        assert_eq!(session.state.turn_number, turn_before, "state unchanged");

        // Over-scoping guard.
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved)),
            "the shipped action-granular takeback must be untouched"
        );

        // Paired positive: the identical fixture on a sidecar DOES publish.
        let (mut mgr, code, token0, token1) = single_user_game();
        advance_one_turn(&mut mgr, &code, &token0, &token1);
        assert!(!mgr.try_session(&code).unwrap().rewind_options().is_empty());
    }

    /// **R10 — G3/M6.** Undo is repeatable with nothing in between. At BASE_SHA
    /// `try_resolve_pending_takeback` did `clear()`, so the second request
    /// returned `Err`.
    #[test]
    fn undo_is_repeatable_without_an_intervening_action() {
        let (mgr, code, token0, token1) = padded_game(HostingMode::Shared);
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));

        for _ in 0..3 {
            let token = priority_token(&mgr, &code, &token0, &token1);
            if token != token0 {
                // Only the human seat's own actions are takeback-able.
                mgr.try_session(&code)
                    .unwrap()
                    .handle_action(&token, GameAction::PassPriority)
                    .expect("advance to the human seat's priority");
                continue;
            }
            mgr.try_session(&code)
                .unwrap()
                .handle_action(&token0, GameAction::PassPriority)
                .expect("human action");
        }

        let mut session = mgr.try_session(&code).unwrap();
        let depth_before = session.takeback.history().len();
        assert!(
            depth_before >= 2,
            "reach guard: need at least two ancestors"
        );

        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved)),
            "the second consecutive undo is what fails at BASE_SHA"
        );

        // Hostile: once the ring is exhausted, further requests must refuse —
        // `truncate` bounds correctly rather than growing.
        for _ in 0..depth_before + 2 {
            if session
                .request_takeback(PlayerId(0), RewindTarget::LastAction)
                .is_err()
            {
                return;
            }
        }
        panic!("an exhausted takeback ring must eventually refuse");
    }

    /// **R11 — M6.** `truncate` must not convert a voted rollback into a
    /// unilateral one: at a multi-human table every step of a repeated
    /// walk-back is still its own unanimity vote.
    #[test]
    fn repeated_walk_back_still_requires_unanimity_at_each_step() {
        let (mgr, code, token0, token1) = padded_game(HostingMode::Shared);
        for _ in 0..4 {
            let token = priority_token(&mgr, &code, &token0, &token1);
            mgr.try_session(&code)
                .unwrap()
                .handle_action(&token, GameAction::PassPriority)
                .expect("drive a few actions from both seats");
        }

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending),
            "two humans: the first step is a vote"
        );
        assert_eq!(
            session.respond_takeback(PlayerId(1), true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );

        // Immediately again — `truncate` left ancestors reachable, but that must
        // NOT make the second step unilateral.
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Pending),
            "the second step is still a vote, not an auto-approval"
        );
        let state_before = session.state.clone();
        assert_eq!(
            session.respond_takeback(PlayerId(1), false),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Declined))
        );
        assert_eq!(
            session.state.waiting_for, state_before.waiting_for,
            "a decline must leave the authoritative state untouched"
        );
    }

    /// **R8.** Turn rewind is a mechanism, not a privilege: on a sidecar with
    /// two human seats it still requires unanimity, and a decline changes
    /// nothing — including the ring.
    #[test]
    fn turn_rewind_requires_unanimity_at_a_multi_human_table() {
        let (mut mgr, code, token0, token1) = single_user_game();
        let turn_two = advance_one_turn(&mut mgr, &code, &token0, &token1);
        advance_one_turn(&mut mgr, &code, &token0, &token1);

        let mut session = mgr.try_session(&code).unwrap();
        let turn_before = session.state.turn_number;
        let objects_before = session.state.objects.len();
        let options_before = session.rewind_options();

        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.state.turn_number, turn_before,
            "state must not move"
        );
        assert_eq!(session.state.objects.len(), objects_before);

        // Multi-authority hostile: a decline must not prune.
        assert_eq!(
            session.respond_takeback(PlayerId(1), false),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Declined))
        );
        assert_eq!(session.state.turn_number, turn_before);
        assert_eq!(
            session.rewind_options(),
            options_before,
            "a declined request must leave the ring intact"
        );

        // Paired positive: approval does roll back.
        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(PlayerId(1), true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert_eq!(session.state.turn_number, turn_two);
    }

    /// **R4 — G2.** The turn ring reaches a boundary the action ring
    /// structurally cannot: every wire `PassPriority` burns one of
    /// `MAX_TAKEBACK_HISTORY`'s twelve slots, so a full turn never fits.
    #[test]
    fn turn_rewind_reaches_a_boundary_the_action_ring_cannot() {
        let (mut mgr, code, token0, token1) = single_user_game();
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));
        let target_turn = advance_one_turn(&mut mgr, &code, &token0, &token1);
        // Keep playing until the twelve-slot action ring has scrolled entirely
        // past the target boundary. That is the whole point of the second ring:
        // every wire `PassPriority` burns a slot, so the action ring cannot
        // reach back across a turn (CR 500.1).
        let mut turns_played = 0;
        while turns_played < 8 {
            let saturated = {
                let s = &mgr.try_session(&code).unwrap();
                s.takeback.history().len() == MAX_TAKEBACK_HISTORY
                    && s.takeback
                        .history()
                        .all(|(_, st)| st.turn_number > target_turn)
            };
            if saturated {
                break;
            }
            advance_one_turn(&mut mgr, &code, &token0, &token1);
            turns_played += 1;
        }

        let mut session = mgr.try_session(&code).unwrap();
        // Reach guard: the action ring is full AND can no longer see the target.
        assert_eq!(session.takeback.history().len(), MAX_TAKEBACK_HISTORY);
        assert!(
            session
                .takeback
                .history()
                .all(|(_, s)| s.turn_number > target_turn),
            "reach guard: no action-ring entry may still sit in turn {target_turn}"
        );
        let turn_two = target_turn;

        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert_eq!(session.state.turn_number, turn_two);

        // Hostile: a turn that never existed must refuse and change nothing.
        let objects_before = session.state.objects.len();
        assert!(session
            .request_takeback(PlayerId(0), RewindTarget::TurnStart { turn_number: 9999 })
            .is_err());
        assert_eq!(session.state.turn_number, turn_two);
        assert_eq!(session.state.objects.len(), objects_before);
    }

    /// **R13 — M7/G6.** The takeback path was the only state-install path that
    /// did not rebuild `ai_session`. `rekey_after_trusted_restore` rewrites
    /// object identity, so every id-keyed cache from the discarded branch is
    /// stale by construction — a rebuild, not a selective invalidation.
    #[test]
    fn an_approved_rollback_rebuilds_the_ai_session() {
        let (mut mgr, code, token0, token1) = single_user_game();
        mgr.try_session(&code).unwrap().ai_seats.insert(PlayerId(1));
        advance_one_turn(&mut mgr, &code, &token0, &token1);
        let turn_two = mgr.try_session(&code).unwrap().state.turn_number;

        let mut session = mgr.try_session(&code).unwrap();
        session.ai_session = Some(AiSession::arc_from_game(&session.state));
        let before = session
            .ai_session
            .clone()
            .expect("reach guard: the fixture installed a session");

        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        let after = session
            .ai_session
            .clone()
            .expect("an AI session must still be present after the rollback");
        assert!(
            !Arc::ptr_eq(&before, &after),
            "the rolled-back session must be a fresh build, not the pre-rollback Arc"
        );

        // Paired negative: a session with no AI must not gain one.
        let (mut mgr, code, token0, token1) = single_user_game();
        advance_one_turn(&mut mgr, &code, &token0, &token1);
        let turn_two = mgr.try_session(&code).unwrap().state.turn_number;
        let mut session = mgr.try_session(&code).unwrap();
        session.ai_session = None;
        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: turn_two
                }
            ),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            session.respond_takeback(PlayerId(1), true),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert!(session.ai_session.is_none(), "`None` must stay `None`");
    }

    /// A **driven-AI** sidecar fixture: seat 1 is not merely listed in
    /// `ai_seats`, it carries a real `AiConfig`, which is what makes `run_ai`
    /// actually choose and apply actions rather than bail on
    /// `MissingAiConfig`. The AI bookkeeping mirrors
    /// `run_ai_is_noop_while_takeback_is_pending` above;
    /// `single_user_game` supplies the `HostingMode::SingleUser` stamp and the
    /// padded libraries.
    fn single_user_game_vs_ai() -> (SessionManager, String, String, PlayerId) {
        let (mgr, code, token0, _token1) = single_user_game();
        let ai_seat = PlayerId(1);
        {
            let mut session = mgr.try_session(&code).unwrap();
            session.ai_seats.insert(ai_seat);
            session.ai_configs.insert(
                ai_seat,
                phase_ai::config::create_config_for_players(
                    AiDifficulty::Easy,
                    Platform::Native,
                    2,
                ),
            );
        }
        (mgr, code, token0, ai_seat)
    }

    #[test]
    fn run_ai_only_final_transition_offers_a_current_decision() {
        let (mgr, code, token0, _ai_seat) = single_user_game_vs_ai();
        for _ in 0..80 {
            let mut session = mgr.try_session(&code).unwrap();
            let before_revision = session.state_revision;
            let outcome = session.run_ai();
            assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
            if let Some((last, intermediate)) = outcome.transitions.split_last() {
                for (index, transition) in outcome.transitions.iter().enumerate() {
                    assert_eq!(
                        transition.state_revision,
                        before_revision + index as u64 + 1
                    );
                }
                assert!(intermediate
                    .iter()
                    .all(|transition| transition.decision.is_none()));
                let decision = last
                    .decision
                    .as_ref()
                    .expect("final state offers its decision");
                let (legal, costs, by_object) = engine_legal_actions_full(&session.state);
                assert_eq!(decision.legal_actions, legal);
                assert_eq!(
                    decision.auto_pass_recommended,
                    auto_pass_recommended(&session.state, &legal)
                );
                assert_eq!(decision.spell_costs, costs);
                assert_eq!(decision.legal_actions_by_object, by_object);
                assert_eq!(last.state.waiting_for, session.state.waiting_for);
                if !intermediate.is_empty() {
                    return;
                }
            }
            session
                .handle_action(&token0, GameAction::PassPriority)
                .expect("human passes to advance the driven game");
        }
        panic!("fixture never produced an intermediate AI transition");
    }

    #[test]
    fn ai_driver_failure_gate_requires_an_authorized_ai_submitter() {
        let (mgr, code, _token0, ai_seat) = single_user_game_vs_ai();
        let mut session = mgr.try_session(&code).unwrap();

        session.state.waiting_for = WaitingFor::Priority { player: ai_seat };
        assert!(
            session.ai_seat_can_act(),
            "an AI priority holder must keep a capped driver diagnosable"
        );

        session.state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(
            !session.ai_seat_can_act(),
            "a human priority holder is a normal hand-off, not an AI driver failure"
        );

        session.state.waiting_for = WaitingFor::GameOver {
            winner: Some(ai_seat),
        };
        assert!(
            !session.ai_seat_can_act(),
            "a terminal state cannot be reported as an AI driver stall"
        );
    }

    /// CR 733.2a: an AI seat's due loop-recording key is AI work on its own, so a run whose
    /// only work is the key reports its own-turn hold while a human holds priority.
    #[test]
    fn an_ai_run_whose_only_work_is_a_key_reports_it() {
        use engine::types::game_state::LoopDetectionMode;

        for mode in [
            LoopDetectionMode::Tournament,
            LoopDetectionMode::Interactive,
        ] {
            let (mgr, code, _token0, ai_seat) = single_user_game_vs_ai();
            let mut session = mgr.try_session(&code).unwrap();
            session.state.loop_detection = mode;
            session.state.loop_keys_held = [(ai_seat, PhaseStopScope::AllTurns)].into();
            session.state.active_player = PlayerId(0);
            session.state.priority_player = PlayerId(0);
            session.state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };

            let first = session.run_ai();
            if mode == LoopDetectionMode::Interactive {
                assert!(first.transitions.is_empty(), "{mode:?}");
                continue;
            }
            assert_eq!(first.transitions.len(), 1, "{mode:?}");
            assert_eq!(
                first.transitions[0].state.loop_keys_held,
                [(ai_seat, PhaseStopScope::OwnTurn)].into()
            );
            assert!(session.run_ai().transitions.is_empty());
        }
    }

    /// CR 733.2a: a disconnect releases the seat's key, whether it was held before or by a
    /// message that landed just before the socket closed; a reconnect does not press it again,
    /// and another seat's hold stands.
    #[test]
    fn a_disconnect_releases_the_seats_loop_recording_key() {
        use engine::types::game_state::LoopDetectionMode;

        let held = LoopRecordingKey::Held {
            scope: PhaseStopScope::AllTurns,
        };
        for (mode, through_message) in [
            (LoopDetectionMode::Tournament, false),
            (LoopDetectionMode::Tournament, true),
            (LoopDetectionMode::Interactive, true),
        ] {
            let (mgr, code, token0, ai_seat) = single_user_game_vs_ai();
            let mut session = mgr.try_session(&code).unwrap();
            session.state.loop_detection = mode;
            session.mark_connected(PlayerId(0));
            session.state.set_loop_recording_key(
                ai_seat,
                LoopRecordingKey::Held {
                    scope: PhaseStopScope::OwnTurn,
                },
            );
            if through_message {
                session
                    .handle_action(&token0, GameAction::SetLoopRecordingKey { key: held })
                    .expect("the key is accepted");
            } else {
                session.state.set_loop_recording_key(PlayerId(0), held);
            }
            assert_eq!(
                session.state.loop_keys_held.contains_key(&PlayerId(0)),
                mode == LoopDetectionMode::Tournament,
                "{mode:?}: reach: the key is held"
            );

            session.mark_disconnected(PlayerId(0));
            assert!(!session.state.loop_keys_held.contains_key(&PlayerId(0)));
            assert!(
                mode != LoopDetectionMode::Tournament
                    || !session.state.records_loops_for(PlayerId(0)),
                "{mode:?}"
            );
            assert_eq!(
                session.state.loop_keys_held.contains_key(&ai_seat),
                mode == LoopDetectionMode::Tournament,
                "{mode:?}: the AI seat's hold stands"
            );
            session.mark_connected(PlayerId(0));
            assert!(!session.state.loop_keys_held.contains_key(&PlayerId(0)));
        }
    }

    /// CR 733.2a: the engine's checked restore releases every key, so none comes back held.
    #[test]
    fn a_restored_session_holds_no_loop_recording_key() {
        use engine::types::game_state::LoopDetectionMode;

        let (mgr, code, _token0, _ai_seat) = single_user_game_vs_ai();
        let mut session = mgr.try_session(&code).unwrap();
        session.state.loop_detection = LoopDetectionMode::Tournament;
        session.state.set_loop_recording_key(
            PlayerId(0),
            LoopRecordingKey::Held {
                scope: PhaseStopScope::AllTurns,
            },
        );
        assert!(
            session.state.loop_keys_held.contains_key(&PlayerId(0)),
            "reach: the persisted state holds P0's key"
        );
        let persisted = session.to_persisted();
        drop(session);

        let db = Arc::new(CardDatabase::default());
        let restored = GameSession::from_persisted(persisted, &db, &ComboTable::default())
            .expect("the snapshot restores");
        assert_eq!(restored.state.loop_detection, LoopDetectionMode::Tournament);
        assert!(!restored.state.loop_keys_held.contains_key(&PlayerId(0)));
        assert!(!restored.state.records_loops_for(PlayerId(0)));
    }

    /// CR 733.2a: a key is live input, so it is admitted during a takeback vote; a declined vote
    /// leaves the release standing. Every other action stays frozen.
    #[test]
    fn a_release_during_a_takeback_vote_is_applied() {
        use engine::types::game_state::LoopDetectionMode;

        for mode in [
            LoopDetectionMode::Tournament,
            LoopDetectionMode::Interactive,
        ] {
            let (mgr, code, token0, token1) = setup_two_player_game();
            mgr.try_session(&code).unwrap().state.loop_detection = mode;
            mgr.try_session(&code)
                .unwrap()
                .handle_action(
                    &token0,
                    GameAction::SetLoopRecordingKey {
                        key: LoopRecordingKey::Held {
                            scope: PhaseStopScope::AllTurns,
                        },
                    },
                )
                .expect("the key is accepted");
            assert!(
                mgr.try_session(&code)
                    .unwrap()
                    .state
                    .records_loops_for(PlayerId(0)),
                "{mode:?}: reach: P0's window is open"
            );
            open_vote_by_p0(&mgr, &code);

            let frozen = mgr
                .try_session(&code)
                .unwrap()
                .handle_action_with_card_db_outcome(&token1, GameAction::PassPriority, None)
                .expect_err("the vote freezes every other action");
            assert!(matches!(
                frozen,
                SessionActionError::Rejected(rejection)
                    if rejection.code
                        == engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed
            ));
            mgr.try_session(&code)
                .unwrap()
                .handle_action(
                    &token0,
                    GameAction::SetLoopRecordingKey {
                        key: LoopRecordingKey::Released,
                    },
                )
                .expect("the release is admitted during the vote");
            let mut session = mgr.try_session(&code).unwrap();
            assert!(session.takeback.is_pending());
            assert_eq!(
                session.respond_takeback(PlayerId(1), false),
                Ok(TakebackOutcome::Resolved(TakebackResolution::Declined))
            );
            assert!(session.state.loop_keys_held.is_empty(), "{mode:?}");
            assert_eq!(
                session.state.records_loops_for(PlayerId(0)),
                mode == LoopDetectionMode::Interactive,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn ai_driver_fault_fences_persistence_without_synthetic_state_transition() {
        let (mgr, code, _token0, ai_seat) = single_user_game_vs_ai();
        let mut session = mgr.try_session(&code).unwrap();
        session.ai_configs.remove(&ai_seat);
        session.state.waiting_for = WaitingFor::Priority { player: ai_seat };
        let before = session.state_revision;

        let outcome = session.run_ai();

        assert!(outcome.transitions.is_empty());
        assert!(matches!(
            outcome.failure,
            Some(AiDriverFailure::MissingAiConfig { player }) if player == ai_seat
        ));
        let fault = outcome
            .fault
            .expect("missing configuration records a fault");
        assert_eq!(fault.after_state_revision, before);
        assert_eq!(session.state_revision, before + 1);
        assert_eq!(
            session.to_persisted().state_revision,
            before + 1,
            "the durable snapshot must be fenced beyond the last delivered state"
        );
    }

    #[test]
    fn ai_driver_fault_blocks_takebacks_and_match_concede() {
        let (mgr, code, token0, _ai_seat) = single_user_game_vs_ai();
        let mut session = mgr.try_session(&code).unwrap();
        session.record_ai_driver_fault(AiDriverFailure::ActionSafetyCapReached { limit: 1 });

        for result in [
            session
                .request_takeback(PlayerId(0), RewindTarget::LastAction)
                .map(|_| ()),
            session.respond_takeback(PlayerId(0), true).map(|_| ()),
            session.cancel_takeback(PlayerId(0)),
        ] {
            assert!(result
                .expect_err("a terminal AI driver fault blocks takeback mutation")
                .contains("Native AI driver fault"));
        }

        drop(session);
        let err = mgr
            .try_session(&code)
            .unwrap()
            .handle_match_concede(&token0)
            .expect_err("a terminal AI driver fault blocks match concede");
        assert!(err.contains("Native AI driver fault"));
    }

    #[test]
    fn match_concede_distinguishes_lifecycle_refusal_from_operational_failure() {
        let (mgr, code, token0, _token1) = setup_two_player_game();

        let lifecycle = mgr
            .try_session(&code)
            .unwrap()
            .handle_match_concede_outcome(&token0)
            .expect_err("a non-Bo3 match cannot be conceded as a match");
        assert!(matches!(
            lifecycle,
            SessionActionError::RequestRejected(reason)
                if reason == "Match forfeits require a best-of-three match"
        ));

        // The absent-game half is the caller's now: the registry lookup
        // refuses with `game_not_found`, which converts into the same
        // operational error the relocated method used to produce itself.
        let operational = mgr
            .try_session("missing")
            .ok_or_else(|| SessionActionError::from(game_not_found("missing")))
            .and_then(|mut session| session.handle_match_concede_outcome(&token0))
            .expect_err("an absent session is operational");
        assert!(matches!(operational, SessionActionError::Operational(_)));
    }

    /// Drives the fixture until **`run_ai` itself** publishes a turn boundary
    /// whose active player is the AI seat, and returns that turn number.
    ///
    /// The split is the whole point: the human seat goes through the real
    /// `handle_action` path and the AI seat goes through `session.run_ai()` —
    /// never by hand. On a wire session that is exactly the production shape,
    /// and it is what puts the crossing into the AI's turn inside `run_ai`: in
    /// a two-player game the last player to pass in the active player's end
    /// step is the *non*-active one, so the human's own turn is ended by the
    /// AI's pass, which only `run_ai` submits.
    ///
    /// The before/after diff around the `run_ai` call is the attribution: an
    /// option that was absent before it and present after it can only have come
    /// from `run_ai`'s own results.
    fn drive_until_run_ai_opens_an_ai_turn(
        mgr: &mut SessionManager,
        code: &str,
        token0: &str,
        ai_seat: PlayerId,
    ) -> u32 {
        for _ in 0..40 {
            let mut session = mgr.try_session(code).unwrap();
            let before: Vec<u32> = session
                .rewind_options()
                .iter()
                .map(|option| option.turn_number)
                .collect();
            let ai_results = session.run_ai();
            let gained = session.rewind_options().into_iter().find(|option| {
                option.active_player == ai_seat && !before.contains(&option.turn_number)
            });
            if let Some(option) = gained {
                assert!(
                    !ai_results.transitions.is_empty(),
                    "a boundary appeared across a `run_ai` call that returned nothing — \
                     the fixture is not measuring what it claims to"
                );
                return option.turn_number;
            }
            let waiting = session.state.waiting_for.clone();
            match waiting {
                WaitingFor::Priority { player } if player == ai_seat => panic!(
                    "the AI seat holds priority but `run_ai` produced nothing — \
                     the fixture cannot drive the AI at all"
                ),
                WaitingFor::Priority { .. } => {}
                other => panic!("fixture stalled outside Priority: {other:?}"),
            }
            drop(session);
            mgr.try_session(code)
                .unwrap()
                .handle_action(token0, GameAction::PassPriority)
                .expect("the human seat passes through the real transition handler");
        }
        panic!("`run_ai` never opened an AI-active turn boundary");
    }

    /// **R5 + R14 — the `run_ai` capture site and the G5 freeze fix.**
    ///
    /// Every other capture test in this module drives *both* seats by hand
    /// through `handle_action` and never calls `run_ai()`. On a wire session the
    /// AI's priority passes come from `run_ai`, so in production the transition
    /// that crosses into the AI's turn happens inside it — and the headline
    /// affordance ("rewind to the start of the AI's turn") rests entirely on the
    /// `observe_transition` call in `run_ai`'s per-result map. This test is the
    /// only coverage of that line.
    ///
    /// It then carries the G5 half: if a rewind onto an AI-active boundary did
    /// not resume the AI, a user who rewound there would get a stalled game.
    ///
    /// **Revert probe (run, not asserted from memory):** deleting
    /// `self.observe_transition(&r.events, &r.state);` from `run_ai` makes
    /// `drive_until_run_ai_opens_an_ai_turn` exhaust its budget and panic with
    /// "`run_ai` never opened an AI-active turn boundary" — the boundary is
    /// never published at all.
    #[test]
    fn a_turn_opened_inside_run_ai_is_rewindable_and_resumes_instead_of_freezing() {
        let (mut mgr, code, token0, ai_seat) = single_user_game_vs_ai();
        let ai_turn = drive_until_run_ai_opens_an_ai_turn(&mut mgr, &code, &token0, ai_seat);

        let mut session = mgr.try_session(&code).unwrap();
        // **The discriminating guard.** `run_ai` pushes no `takeback_history`
        // entries — only `handle_action` does. So if this turn's boundary had
        // come from the hand-driven path rather than from `run_ai`'s own
        // results, the action ring would already carry an entry sitting in it.
        // Read here, before the human acts again: once the human passes inside
        // the AI's turn, `handle_action` pushes one legitimately.
        assert!(
            session
                .takeback
                .history()
                .all(|(_, snapshot)| snapshot.turn_number != ai_turn),
            "no action-ring entry may sit in turn {ai_turn} — the boundary must have come \
             from `run_ai`'s own results, not from the `handle_action` capture site"
        );
        assert!(
            session.takeback.history().next().is_some(),
            "reach guard: the action ring is populated, so the assertion above is a \
             statement about this turn and not about an empty collection"
        );
        // Q3's headline: the boundary is offered, and labelled with the AI seat.
        assert!(
            session.rewind_options().contains(&RewindOption {
                turn_number: ai_turn,
                active_player: ai_seat,
            }),
            "the AI-active boundary must be published: {:?}",
            session.rewind_options()
        );

        assert_eq!(
            session.request_takeback(
                PlayerId(0),
                RewindTarget::TurnStart {
                    turn_number: ai_turn
                }
            ),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved)),
            "seat 0 is the sole human — nobody to ask"
        );
        assert_eq!(session.state.turn_number, ai_turn);
        assert_eq!(
            session.state.active_player, ai_seat,
            "the rewind must land on the AI's turn — otherwise the G5 half below is vacuous"
        );

        // **G5.** Nothing else on the approved path drives the AI, so if this
        // returns empty the desktop table is frozen: the AI holds priority and
        // no client action will ever arrive to move it.
        let waiting_before = session.state.waiting_for.clone();
        let resumed = session.run_ai();
        assert!(
            !resumed.transitions.is_empty(),
            "a rewind onto an AI-active boundary must resume the AI, not freeze the game"
        );
        assert_ne!(
            session.state.waiting_for, waiting_before,
            "the AI must have actually advanced the state past its own priority"
        );

        // **Paired negative.** A rewind landing on *human* priority must leave
        // `run_ai` a no-op — the resume above is a consequence of where the
        // rewind landed, not something the approved path does unconditionally.
        let (mut mgr, code, token0, ai_seat) = single_user_game_vs_ai();
        drive_until_run_ai_opens_an_ai_turn(&mut mgr, &code, &token0, ai_seat);
        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.request_takeback(PlayerId(0), RewindTarget::LastAction),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert!(
            matches!(session.state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(0)),
            "reach guard: this rewind must land on the human's priority, or the \
             negative below proves nothing — got {:?}",
            session.state.waiting_for
        );
        let waiting_before = session.state.waiting_for.clone();
        let turn_before = session.state.turn_number;
        assert!(
            session.run_ai().transitions.is_empty(),
            "with the human on priority the AI has nothing to do"
        );
        assert_eq!(session.state.waiting_for, waiting_before, "state unchanged");
        assert_eq!(session.state.turn_number, turn_before);
    }

    // ── Sandbox capability tests ─────────────────────────────────────────

    fn create_sandbox_game(mgr: &mut SessionManager) -> (String, String) {
        let sandbox_config = FormatConfig::commander().with_sandbox();
        mgr.create_game_n_players(
            make_deck(),
            None,
            "Host".to_string(),
            None,
            2,
            MatchConfig::default(),
            Some(sandbox_config),
        )
        .expect("supported sandbox config")
    }

    #[test]
    fn server_card_database_resolves_debug_card_batches() {
        let mut mgr = SessionManager::new();
        let (code, token) = create_sandbox_game(&mut mgr);
        let db = Arc::new(
            CardDatabase::from_json_str(
                r#"{
                "server debug creature": {
                    "name": "Server Debug Creature",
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
            .expect("debug-card fixture database parses"),
        );

        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db(
                &token,
                GameAction::Debug(engine::types::actions::DebugAction::CreateCard {
                    card_name: "Server Debug Creature".into(),
                    owner: PlayerId(1),
                    zone: Zone::Battlefield,
                    count: 2,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Token,
                }),
                Some(&*db),
            )
            .expect("server transport resolves a debug CreateCard batch through its card database");

        assert_eq!(
            result
                .1
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::DebugActionUsed {
                            player_id: PlayerId(0),
                            ..
                        }
                    )
                })
                .count(),
            1,
            "source-bound server debug actions retain exactly the engine audit event"
        );
        assert!(
            !result.3.is_empty(),
            "the audit event resolves to a player-visible game-log entry"
        );

        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .objects
                .values()
                .filter(|object| {
                    object.name == "Server Debug Creature"
                        && object.owner == PlayerId(1)
                        && object.zone == Zone::Battlefield
                        && object.is_token
                })
                .count(),
            2
        );
    }

    #[test]
    fn server_debug_create_zeroes_skip_lifecycle_and_takeback_side_effects() {
        let mut mgr = SessionManager::new();
        let (code, token) = create_sandbox_game(&mut mgr);
        let (
            history_depth,
            turn_history_depth,
            rewind_game_number,
            session_revision,
            revision,
            object_count,
            log_player_names,
        ) = {
            let session = mgr.try_session(&code).unwrap();
            let history_depth = session.takeback.history().len();
            (
                history_depth,
                session.takeback.turn_history_len(),
                session.takeback.game_number(),
                session.state_revision,
                session.state.state_revision,
                session.state.objects.len(),
                session.state.log_player_names.clone(),
            )
        };

        let actions = [
            (
                "card",
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "database deliberately absent".into(),
                    owner: PlayerId(0),
                    zone: Zone::Battlefield,
                    count: 0,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
            ),
            (
                "token",
                GameAction::Debug(DebugAction::CreateToken {
                    request: engine::types::actions::DebugTokenRequest::Preset {
                        preset_id: "not resolved for zero".into(),
                        owner: PlayerId(0),
                        power_override: None,
                        toughness_override: None,
                        enter_with_counters: Vec::new(),
                    },
                    count: 0,
                    run_etb: true,
                }),
            ),
            (
                "token copy",
                GameAction::Debug(DebugAction::CreateTokenCopy {
                    source_id: ObjectId(u64::MAX),
                    owner: PlayerId(0),
                    count: 0,
                    nonlegendary: false,
                }),
            ),
        ];

        for (label, action) in actions {
            let result = mgr
                .try_session(&code)
                .unwrap()
                .handle_action(&token, action)
                .unwrap_or_else(|error| panic!("authorized zero {label} must be a no-op: {error}"));

            assert!(result.1.is_empty(), "zero {label} emitted events");
            assert!(result.3.is_empty(), "zero {label} emitted log entries");
        }
        let session = &mgr.try_session(&code).unwrap();
        assert_eq!(session.takeback.history().len(), history_depth);
        assert_eq!(session.takeback.turn_history_len(), turn_history_depth);
        assert_eq!(session.takeback.game_number(), rewind_game_number);
        assert_eq!(session.state_revision, session_revision);
        assert_eq!(session.state.state_revision, revision);
        assert_eq!(session.state.objects.len(), object_count);
        assert_eq!(session.state.log_player_names, log_player_names);
    }

    #[test]
    fn server_debug_create_preflight_runs_before_database_lookup() {
        let mut mgr = SessionManager::new();
        let (code, token) = create_sandbox_game(&mut mgr);

        let owner_error = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token,
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "database deliberately absent".into(),
                    owner: PlayerId(9),
                    zone: Zone::Hand,
                    count: 1,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
            )
            .expect_err("an invalid owner must fail before database lookup");
        assert_eq!(
            owner_error,
            "That action is not valid in the current game state."
        );
        assert!(!owner_error.contains("card database"));

        let (history_depth, revision, public_state_dirty, log_player_names) = {
            let session = mgr.try_session(&code).unwrap();
            let history_depth = session.takeback.history().len();
            (
                history_depth,
                session.state.state_revision,
                session.state.public_state_dirty.clone(),
                session.state.log_player_names.clone(),
            )
        };
        let lookup_error = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token,
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "database deliberately absent".into(),
                    owner: PlayerId(0),
                    zone: Zone::Hand,
                    count: 1,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
            )
            .expect_err("a valid nonzero request requires a database");
        assert!(lookup_error.contains("requires a card database"));
        {
            let session = mgr.try_session(&code).unwrap();
            assert_eq!(session.takeback.history().len(), history_depth);
            assert_eq!(session.state.state_revision, revision);
            assert_eq!(session.state.public_state_dirty, public_state_dirty);
            assert_eq!(session.state.log_player_names, log_player_names);
        }

        mgr.try_session(&code)
            .expect("sandbox session exists")
            .state
            .waiting_for = WaitingFor::GameOver { winner: None };
        let priority_error = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(
                &token,
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "database deliberately absent".into(),
                    owner: PlayerId(0),
                    zone: Zone::Battlefield,
                    count: 1,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
            )
            .expect_err("a real entry off Priority must fail before database lookup");
        assert_eq!(
            priority_error,
            "That action is not valid in the current game state."
        );
        assert!(!priority_error.contains("card database"));
    }

    #[test]
    fn with_sandbox_sets_flag_and_is_idempotent() {
        let base = FormatConfig::standard();
        assert!(!base.allow_debug_actions);
        let sb = base.clone().with_sandbox();
        assert!(sb.allow_debug_actions);
        // Idempotent — applying twice yields the same config.
        let sb2 = sb.clone().with_sandbox();
        assert_eq!(sb, sb2);
        // Only the capability flag differs.
        let restored = FormatConfig {
            allow_debug_actions: false,
            ..sb
        };
        assert_eq!(restored, base);
    }

    #[test]
    fn sandbox_game_seeds_all_seats_in_debug_permitted() {
        // Sandbox is a shared playground: every seat is permitted by default
        // so any participant can drive debug tools without an admin gate.
        let mut mgr = SessionManager::new();
        let (code, _token) = create_sandbox_game(&mut mgr);
        let session = mgr.try_session(&code).unwrap();
        assert!(session.state.format_config.allow_debug_actions);
        assert!(session.state.debug_mode);
        assert!(session.state.debug_permitted.contains(&PlayerId(0)));
        assert!(session.state.debug_permitted.contains(&PlayerId(1)));
        assert_eq!(session.state.debug_permitted.len(), 2);
    }

    #[test]
    fn non_sandbox_game_has_empty_debug_permitted() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let session = mgr.try_session(&code).unwrap();
        assert!(!session.state.format_config.allow_debug_actions);
        assert!(!session.state.debug_mode);
        assert!(session.state.debug_permitted.is_empty());
    }

    #[test]
    fn non_sandbox_rejects_debug_action() {
        let mut mgr = SessionManager::new();
        let (code, token) = mgr.create_game(make_deck(), None);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &token,
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(0),
            }),
        );
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err, "That action is not valid in the current game state.");
    }

    /// Fixture shape for the `HostingMode` tests below, matching the existing
    /// `takeback_auto_approves_for_sole_human_seat` precedent: a default
    /// `CardDatabase` and `format_config: None` are enough to run
    /// `create_game_with_ai` all the way through `start_game`. (The
    /// "can't fully start the game without a database" comment elsewhere in
    /// this module does not apply to this path.) `format_config: None`
    /// yields `FormatConfig::standard`, so `allow_debug_actions` is false —
    /// which is what makes the capability assertions load-bearing rather
    /// than a restatement of the sandbox flag.
    fn single_ai_opponent_game(mgr: &mut SessionManager) -> String {
        let db = Arc::new(engine::database::CardDatabase::default());
        let (code, _token) = mgr
            .create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");
        code
    }

    #[test]
    fn single_user_instance_seeds_human_seats_through_start_game() {
        // The surviving-seam probe. `create_game_with_ai` calls `start_game`,
        // which calls `rebuild_pregame_state`, which replaces `self.state`
        // wholesale. Seeding placed anywhere earlier — `create_game_n_players`,
        // or the tail of `create_game_with_ai` — is wiped, and this test fails.
        // A test built on `create_game_n_players` alone (the shape both
        // pre-existing debug tests use) would pass against the wrong seam.
        let mut mgr = SessionManager::single_user(Duration::from_secs(60));
        let code = single_ai_opponent_game(&mut mgr);
        let session = mgr.try_session(&code).unwrap();

        // The capability came from the hosting mode, NOT from a sandbox
        // format flag: this assertion fails if someone reaches for
        // `FormatConfig::with_sandbox()` instead.
        assert!(
            !session.state.format_config.allow_debug_actions,
            "sandbox format flag must stay off — it changes hidden-info exposure"
        );
        assert!(session.state.debug_mode);
        assert_eq!(
            session.state.debug_permitted,
            BTreeSet::from([PlayerId(0)]),
            "human seats only: the AI seat has no client and never submits Debug"
        );
    }

    #[test]
    fn shared_instance_does_not_seed_debug_capability() {
        // Discriminates "seeded from the hosting mode" from "seeded always".
        // Without this, the test above passes for an implementation that
        // seeds unconditionally — which would open the debug panel on the
        // online server.
        let mut mgr = SessionManager::new();
        let code = single_ai_opponent_game(&mut mgr);
        let session = mgr.try_session(&code).unwrap();

        assert!(!session.state.debug_mode);
        assert!(session.state.debug_permitted.is_empty());
    }

    #[test]
    fn single_user_human_seat_may_submit_debug_action_but_ai_seat_may_not() {
        // Two authorities in one fixture, positive then negative, against the
        // SAME `session.state`.
        let mut mgr = SessionManager::single_user(Duration::from_secs(60));
        let db = Arc::new(engine::database::CardDatabase::default());
        let (code, host_token) = mgr
            .create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");

        // POSITIVE, through the real wire gate. `ShuffleLibrary` (not
        // `CreateCard`) is the reach-guard: `CreateCard` is resolved at the
        // WASM layer and the engine returns `InvalidAction` if it reaches
        // `apply()`, so a positive built on it passes identically against a
        // totally broken gate. `ShuffleLibrary` is state-only and actually
        // applied, so `Ok` is reachable only past the strict wire gate in
        // `handle_action` AND both engine gates.
        let ok = mgr.try_session(&code).unwrap().handle_action(
            &host_token,
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(0),
            }),
        );
        assert!(ok.is_ok(), "seat 0 must be permitted: {:?}", ok.err());

        // NEGATIVE — and it deliberately does NOT go through `handle_action`.
        // That function authenticates by TOKEN, never by `PlayerId`:
        // `player_for_token` scans `player_tokens`, `create_game_n_players`
        // builds `vec![String::new(); pc]` and assigns only index 0, and
        // `create_game_with_ai` never assigns a token to an AI seat. So any
        // AI-seat attempt returns `Err("Invalid player token")`, satisfying a
        // bare `assert!(result.is_err())` IDENTICALLY against a totally broken
        // debug gate. Drive the per-seat gate where an AI seat is addressable:
        // the engine.
        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.debug_permitted,
            BTreeSet::from([PlayerId(0)]),
            "fixture premise: only the human seat is permitted. An empty set \
             would make the engine's lenient gate ALLOW, flipping this test red"
        );
        let err = engine::game::apply(
            &mut session.state,
            PlayerId(1),
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(1),
            }),
        )
        .unwrap_err();
        assert!(
            format!("{err:?}").contains("Debug actions require debug permission"),
            "must fail the per-seat gate specifically, not the debug_mode gate \
             ('Debug actions require debug_mode to be enabled') and not a token \
             check: {err:?}"
        );
    }

    #[test]
    fn seat_delta_rebuild_rederives_debug_capability() {
        // The SECOND caller of `rebuild_pregame_state`. `start_game` is the
        // first (covered above); `apply_seat_delta` reaches the same seam,
        // gated on `old_player_count != new_player_count`. A seeding
        // implementation wired only into `start_game` passes every test above
        // and fails this one.
        struct UnusedResolver;
        impl seat_reducer::types::DeckResolver for UnusedResolver {
            fn resolve(
                &self,
                _choice: &DeckChoice,
            ) -> Result<engine::game::deck_loading::PlayerDeckList, String> {
                panic!("human seat removal must not resolve a deck")
            }
        }

        let db = Arc::new(engine::database::CardDatabase::default());
        let mut mgr = SessionManager::single_user(Duration::from_secs(60));
        let (code, _host) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                None,
            )
            .expect("supported format config");
        // Seat 1 joins; seat 2 is left waiting, because the reducer rejects
        // removing a claimed seat (`SeatClaimed`).
        join_game(&mut mgr, &code, make_deck(), None).unwrap();

        // Premise: nothing is seeded before the rebuild, so the assertion
        // below cannot be satisfied by leftovers from game creation.
        assert!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .debug_permitted
                .is_empty(),
            "fixture premise: pregame state carries no capability yet"
        );

        let resolver = UnusedResolver;
        let ctx = seat_reducer::types::ReducerCtx {
            platform: Platform::Native,
            deck_resolver: &resolver,
        };
        let mut seat_state = mgr.try_session(&code).unwrap().seat_state();
        let delta = seat_reducer::apply(
            &mut seat_state,
            SeatMutation::Remove { seat_index: 2 },
            &ctx,
        )
        .unwrap();
        let mut session = mgr.try_session(&code).unwrap();
        session.apply_seat_delta(seat_state, &delta, &db, &ComboTable::default());

        // Re-derived at the NEW seat count, not carried stale from 3 seats.
        assert_eq!(session.player_count, 2);
        assert!(session.state.debug_mode);
        assert_eq!(
            session.state.debug_permitted,
            BTreeSet::from([PlayerId(0), PlayerId(1)]),
            "both remaining seats are human, and seat 2 must not survive"
        );
    }

    #[test]
    fn restore_session_stamps_this_instances_hosting() {
        // Direction matters, and only this one discriminates. `hosting` is
        // deliberately absent from `PersistedSession`, so `from_persisted`
        // ALWAYS yields the least-privilege `Shared` placeholder. Restoring
        // into a `Shared` manager therefore has the placeholder and the
        // manager agreeing, and would pass with the stamp deleted — verified,
        // not assumed. Restoring into a `SingleUser` manager makes the two
        // sources disagree, so only the manager's value winning can produce
        // `SingleUser` here.
        //
        // It is also the production direction: the desktop sidecar restores
        // its own suspended game and must regain the capability.
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut origin = SessionManager::new();
        let code = single_ai_opponent_game(&mut origin);
        let persisted = origin.try_session(&code).unwrap().to_persisted();
        let restored = GameSession::from_persisted(persisted, &db, &ComboTable::default())
            .expect("supported persisted format config");
        assert_eq!(
            restored.hosting,
            HostingMode::Shared,
            "premise: the un-stamped placeholder is Shared, so a SingleUser \
             result below can only have come from the manager"
        );

        let mut sidecar = SessionManager::single_user(Duration::from_secs(60));
        sidecar
            .restore_session(restored)
            .expect("restore sidecar session");
        let mut session = sidecar.try_session(&code).unwrap();
        assert_eq!(session.hosting, HostingMode::SingleUser);

        // And the stamp is load-bearing, not decorative: a rebuild on the
        // sidecar manager re-derives the capability the placeholder would
        // have denied. Cleared first so the assertion cannot be satisfied by
        // values riding along inside `PersistedGameState` (both fields are
        // `#[serde(default)]`, not `skip`).
        let pc = session.player_count;
        session.state.debug_mode = false;
        session.state.debug_permitted.clear();
        session.rebuild_pregame_state(pc);
        assert!(session.state.debug_mode);
        assert_eq!(session.state.debug_permitted, BTreeSet::from([PlayerId(0)]));
    }

    /// Serialize through JSON exactly as `persist.rs` writes to disk, so the
    /// "the capability rides in the blob" premise is measured rather than
    /// asserted from the `#[serde(default)]` attributes.
    /// Seed the two seats' deck pools the way `start_game`'s
    /// `load_and_hydrate_decks` does, so a fixture that never reaches a
    /// `CardDatabase` still has pools to persist.
    fn seed_deck_pools(session: &mut GameSession) {
        session.state.deck_pools = (0..2)
            .map(|seat| PlayerDeckPool {
                player: PlayerId(seat),
                registered_main: Arc::new(make_deck().main_deck),
                current_main: Arc::new(make_deck().main_deck),
                ..Default::default()
            })
            .collect();
    }

    /// Row 12: the pools are serialized once, not once per mutation — and an
    /// in-place `Arc::make_mut` edit is still seen, because the cache holds a
    /// clone and so forces the copy-on-write.
    #[test]
    fn deck_pools_are_encoded_once_until_their_content_changes() {
        let mut mgr = SessionManager::new();
        let (code, _) = mgr.create_game(make_deck(), None);
        let mut session = mgr.try_session(&code).unwrap();
        session.full_runtime = Some(FullRuntime {
            key: FullSessionKey {
                game_code: code.clone(),
                generation: 1,
            },
            activation_epoch: None,
        });
        seed_deck_pools(&mut session);
        assert!(
            !session.state.deck_pools.is_empty(),
            "reach guard: the fixture must have pools to encode"
        );

        let first = session
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot")
            .deck_pools_json;
        let second = session
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot")
            .deck_pools_json;
        assert!(
            Arc::ptr_eq(&first, &second),
            "an unchanged pool must not be re-serialized per mutation"
        );

        // The hostile write shape: an in-place edit through `Arc::make_mut`.
        // The cache holds a clone, so the refcount is >= 2 and this must
        // reallocate rather than mutate behind the cache.
        Arc::make_mut(&mut session.state.deck_pools[0].current_main).clear();
        let third = session
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot")
            .deck_pools_json;
        assert!(
            !Arc::ptr_eq(&second, &third),
            "an in-place pool edit must invalidate the cache"
        );
        assert_ne!(
            second.as_ref(),
            third.as_ref(),
            "the refreshed encoding must differ in content, not only in identity"
        );
    }

    /// The restore's own `deck_pools_json` seeds the rebuilt session's cache,
    /// so the first persist after a restart re-serializes nothing — and the
    /// string it reuses really does describe the pools the restore produced.
    /// That second half is a property of the restore path, which is why it is
    /// asserted here rather than argued at `seed_deck_pools_encoding`.
    #[test]
    fn a_restore_seeds_the_pool_encoding_it_was_rebuilt_from() {
        let db = Arc::new(CardDatabase::default());
        let mut mgr = SessionManager::new();
        let (code, _) = mgr.create_game(make_deck(), None);
        let mut session = mgr.try_session(&code).unwrap();
        seed_deck_pools(&mut session);
        assert!(
            !session.state.deck_pools.is_empty(),
            "reach guard: the fixture must have pools to encode"
        );

        // What `load_active_full_sessions` reads out of the column and carries
        // beside the payload.
        let carried: Arc<str> = serde_json::to_string(&session.to_persisted().deck_pools)
            .unwrap()
            .into();
        let mut restored = round_trip_through_disk(&session, &db);
        restored.full_runtime = Some(FullRuntime {
            key: FullSessionKey {
                game_code: code.clone(),
                generation: 1,
            },
            activation_epoch: None,
        });
        assert_eq!(
            serde_json::to_string(&restored.state.deck_pools).unwrap(),
            carried.as_ref(),
            "the restore must rebuild exactly the pools the carried encoding describes"
        );

        restored.seed_deck_pools_encoding(Arc::clone(&carried));
        let first = restored
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot")
            .deck_pools_json;
        assert!(
            Arc::ptr_eq(&first, &carried),
            "the first persist after a restart must reuse the column's own string"
        );

        // Hostile sibling: the seed is a cache, not a pin. An edit after the
        // restore must still re-encode.
        Arc::make_mut(&mut restored.state.deck_pools[0].current_main).clear();
        let second = restored
            .full_persist_snapshot()
            .expect("a runtime-bound session has a snapshot")
            .deck_pools_json;
        assert!(
            !Arc::ptr_eq(&first, &second),
            "an edit after the restore must invalidate the seeded encoding"
        );
    }

    /// The test-side twin of the production read path: the pools travel in
    /// their own encoded string beside the payload, exactly as
    /// `load_active_full_sessions` carries `deck_pools_json` beside
    /// `session_state_json`. Carrying them inside the JSON would exercise a
    /// shape no writer produces, since the field is `skip_serializing`. Both
    /// strings are decoded by the production row decoder, `decode_row`.
    fn round_trip_through_disk(session: &GameSession, db: &Arc<CardDatabase>) -> GameSession {
        let snapshot = session.to_persisted();
        let pools_json = serde_json::to_string(&snapshot.deck_pools).unwrap();
        let json = serde_json::to_string(&snapshot).unwrap();
        let persisted = crate::persist::PersistedSession::decode_row(&json, &pools_json).unwrap();
        GameSession::from_persisted(persisted, db, &ComboTable::default())
            .expect("supported persisted format config")
    }

    /// CR 709.5: a restart keeps the triggers of both halves of a Room, each with its
    /// door. Ritual Chamber is cast and Unholy Annex is unlocked.
    #[test]
    fn a_room_keeps_both_halves_over_a_restart() {
        use engine::game::game_object::RoomDoor;
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::triggers::TriggerMode;

        let db = Arc::new(CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap());
        let (mgr, code, _, _) = setup_two_player_game();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let room = scenario.add_real_card(P0, "Unholy Annex", Zone::Hand, &db);
        for player in [P0, P1] {
            for _ in 0..4 {
                scenario.add_real_card(player, "Forest", Zone::Library, &db);
            }
        }
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), Arc::clone(&db));
        for color in [ManaType::Black, ManaType::Colorless] {
            for _ in 0..5 {
                let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
                runner.state_mut().add_mana_to_pool(P0, unit).unwrap();
            }
        }
        runner.cast(room).modal_back_face(true).resolve();
        runner.advance_until_stack_empty();
        runner
            .act(GameAction::UnlockRoomDoor {
                object_id: room,
                door: RoomDoor::Left,
            })
            .expect("the door unlocks");
        runner.advance_until_stack_empty();

        let mut session = mgr.try_session(&code).unwrap();
        session.game_started = true;
        session.state = runner.state().clone();
        bind_fresh_interaction_session(&mut session.state, &code);
        let assert_both_halves = |session: &GameSession| {
            let object = &session.state.objects[&room];
            let doors: Vec<_> = object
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
            assert_eq!(object.name, "Unholy Annex // Ritual Chamber");
        };
        assert_both_halves(&session);
        let once = round_trip_through_disk(&session, &db);
        assert_both_halves(&once);
        let twice = round_trip_through_disk(&once, &db);
        assert_both_halves(&twice);

        // One card, 2 life gained and 2 lost: the trigger works once.
        let mut restored = GameRunner::from_state(twice.state.clone());
        restored.advance_to_end_step();
        restored.advance_until_stack_empty();
        assert_eq!(restored.state().players[0].hand.len(), 1);
        assert_eq!((restored.life(P0), restored.life(P1)), (22, 18));
    }

    /// Dina gives `card` +1/+1 and trample in hand. It is cast, `mode` answers its enter
    /// trigger, and the session is saved and restored. Returns the restored permanent.
    fn boosted_by_dina_and_restored(
        card: &str,
        mode: Option<usize>,
    ) -> engine::game::game_object::GameObject {
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};

        let db = Arc::new(CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap());
        let (mgr, code, _, _) = setup_two_player_game();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dina = scenario.add_real_card(P0, "Dina, Flesh Sower", Zone::Battlefield, &db);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, &db);
        let creature = scenario.add_real_card(P0, card, Zone::Hand, &db);
        for color in [ManaType::Black, ManaType::Blue, ManaType::Green] {
            let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
            scenario.with_mana_pool(P0, vec![unit; 4]);
        }
        let mut runner = scenario.build();
        engine::game::install_card_db(runner.state_mut(), Arc::clone(&db));
        runner.cast(murder).target_object(dina).resolve();
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. } if *cards == [creature]
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![creature],
            })
            .expect("choose the card");
        runner.cast(creature).resolve();
        if let Some(mode) = mode {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::AbilityModeChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::SelectModes {
                    indices: vec![mode],
                })
                .expect("choose the mode");
            runner.advance_until_stack_empty();
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        let object = &runner.state().objects[&creature];
        assert_eq!(object.zone, Zone::Battlefield);
        assert!(
            object.printed_ref.is_some(),
            "the restore looks the card up in the database"
        );

        let mut session = mgr.try_session(&code).unwrap();
        session.game_started = true;
        session.state = runner.state().clone();
        bind_fresh_interaction_session(&mut session.state, &code);
        let restored = round_trip_through_disk(&session, &db);
        let twice = round_trip_through_disk(&restored, &db);
        assert_eq!(
            base_and_live(&twice.state.objects[&creature]),
            base_and_live(&restored.state.objects[&creature]),
            "a second restore changes nothing"
        );
        restored.state.objects[&creature].clone()
    }

    fn base_and_live(object: &engine::game::game_object::GameObject) -> [Option<i32>; 4] {
        [
            object.effective_base_power(Reader::Outside),
            object.effective_base_toughness(Reader::Outside),
            object.power(Reader::Outside),
            object.toughness(Reader::Outside),
        ]
    }

    /// CR 613.4b + CR 613.4c + CR 208.4b: a restart keeps what a perpetual effect set and
    /// the bonus on top of it.
    #[test]
    fn a_boosted_prankster_keeps_its_perpetual_edits_over_a_restart() {
        use engine::types::keywords::Keyword;

        let prankster = boosted_by_dina_and_restored("High Fae Prankster", Some(1));
        assert_eq!(
            base_and_live(&prankster),
            [Some(4), Some(1), Some(5), Some(2)]
        );
        assert!(prankster.has_keyword(&Keyword::Trample));
    }

    /// CR 613.4c + CR 208.4b: the same for a creature with only the bonus.
    #[test]
    fn boosted_bears_keep_the_bonus_over_a_restart() {
        use engine::types::keywords::Keyword;

        let bears = boosted_by_dina_and_restored("Grizzly Bears", None);
        assert_eq!(base_and_live(&bears), [Some(2), Some(2), Some(3), Some(3)]);
        assert!(bears.has_keyword(&Keyword::Trample));
    }

    #[test]
    fn native_cube_pool_survives_start_and_disk_recovery_without_deduplication() {
        let db = Arc::new(CardDatabase::default());
        let mut mgr = SessionManager::new();
        let (code, _) = mgr.create_game(make_deck(), None);
        let pool = vec![
            "Cube Card".to_string(),
            "Cube Card".to_string(),
            "Undealt sentinel".to_string(),
        ];
        mgr.try_session(&code).unwrap().booster_pack_pool = Some(pool.clone());
        join_game(&mut mgr, &code, make_deck(), None).expect("second seat joins");

        let restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);
        assert_eq!(restored.booster_pack_pool, Some(pool.clone()));

        let (ordinary_code, _) = mgr.create_game(make_deck(), None);
        join_game(&mut mgr, &ordinary_code, make_deck(), None).expect("ordinary game joins");
        let ordinary = round_trip_through_disk(&mgr.try_session(&ordinary_code).unwrap(), &db);
        assert!(ordinary.booster_pack_pool.is_none());
    }

    #[test]
    fn restore_drops_a_sidecar_blobs_debug_capability_on_a_shared_server() {
        // The `hosting` re-stamp blocks re-DERIVATION only. `debug_mode` and
        // `debug_permitted` are `#[serde(default)]` (not `skip`) and
        // `to_persisted` captures the whole `GameState`, so they arrive
        // already set and `rebuild_pregame_state` never runs on the restore
        // path to re-examine them.
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut sidecar = SessionManager::single_user(Duration::from_secs(60));
        let code = single_ai_opponent_game(&mut sidecar);

        let origin = sidecar.try_session(&code).unwrap();
        // Premise 1: the sidecar really granted it, so a cleared result below
        // cannot come from the blob never having had the capability.
        assert!(origin.state.debug_mode);
        assert_eq!(origin.state.debug_permitted, BTreeSet::from([PlayerId(0)]));
        // Premise 2: the grant came from the hosting mode, not the sandbox
        // format flag — the flag is what legitimately travels with the blob,
        // and if it were set here the session would stay entitled.
        assert!(!origin.state.format_config.allow_debug_actions);

        let restored = round_trip_through_disk(&origin, &db);
        // Premise 3: both fields genuinely survive a disk round trip. If this
        // ever goes false the assertions below become vacuous.
        assert!(restored.state.debug_mode);
        assert_eq!(
            restored.state.debug_permitted,
            BTreeSet::from([PlayerId(0)])
        );

        let mut shared = SessionManager::new();
        shared
            .restore_session(restored)
            .expect("restore shared session");
        let session = shared.try_session(&code).unwrap();
        assert_eq!(session.hosting, HostingMode::Shared);
        assert!(
            !session.state.debug_mode,
            "a --single-user sidecar's capability must not survive into a shared server"
        );
        assert!(
            session.state.debug_permitted.is_empty(),
            "seat 0 would otherwise stay past the handle_action debug gate"
        );
    }

    #[test]
    fn restore_keeps_a_sandbox_games_capability_including_its_revocations() {
        // The paired positive, and the guard against clearing unconditionally:
        // `allow_debug_actions` is a property of the GAME and travels with the
        // blob, so a sandbox game is still a sandbox game after a restart.
        // Values are kept VERBATIM rather than re-seeded — an explicit
        // `RevokeDebugPermission` is game state, and re-deriving would
        // silently reinstate the revoked seat.
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut origin_mgr = SessionManager::new();
        let (code, _token) = create_sandbox_game(&mut origin_mgr);
        let mut origin = origin_mgr.try_session(&code).unwrap();
        assert_eq!(
            origin.state.debug_permitted,
            BTreeSet::from([PlayerId(0), PlayerId(1)]),
            "premise: sandbox seeds every seat"
        );
        origin.state.debug_permitted.remove(&PlayerId(1));

        let restored = round_trip_through_disk(&origin, &db);
        let mut shared = SessionManager::new();
        shared
            .restore_session(restored)
            .expect("restore shared session");
        let session = shared.try_session(&code).unwrap();
        assert!(session.state.debug_mode);
        assert_eq!(
            session.state.debug_permitted,
            BTreeSet::from([PlayerId(0)]),
            "seat 0 keeps its grant and seat 1 stays revoked"
        );
    }

    #[test]
    fn restore_keeps_the_sidecars_capability_when_it_resumes_its_own_game() {
        // The production restore direction: the desktop sidecar resuming a
        // suspended game. `HostingMode::SingleUser` is the second entitlement,
        // so nothing is dropped here. Fails against a restore that clears
        // whenever `allow_debug_actions` is false.
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut origin_mgr = SessionManager::single_user(Duration::from_secs(60));
        let code = single_ai_opponent_game(&mut origin_mgr);
        let restored = round_trip_through_disk(&origin_mgr.try_session(&code).unwrap(), &db);

        let mut sidecar = SessionManager::single_user(Duration::from_secs(60));
        sidecar
            .restore_session(restored)
            .expect("restore sidecar session");
        let session = sidecar.try_session(&code).unwrap();
        assert!(session.state.debug_mode);
        assert_eq!(session.state.debug_permitted, BTreeSet::from([PlayerId(0)]));
    }

    /// The high-water this row plants before persisting. Deliberately NOT block-aligned
    /// (ChaCha20 block 18, word 3), so a fast-forward that only lands on block boundaries
    /// cannot pass by accident. `set_word_pos`/`get_word_pos` round-trip any position exactly.
    const SAVED_WORD_POS: u128 = 291;

    /// `from_persisted` re-seeds `rng` from fresh entropy — deliberately, so restored games do
    /// not all share one deterministic sequence — and the reseed drops the saved high-water.
    ///
    /// Non-vacuity: the premise assertions measure that the blob really carried a NON-ZERO
    /// position AND that the engine chokepoint really resumed it, so the `== 0` below can only be
    /// this function discarding it — not serde dropping a field that was never there.
    #[test]
    fn restore_reseeds_the_rng_and_drops_the_saved_stream_position() {
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut mgr = SessionManager::new();
        let code = single_ai_opponent_game(&mut mgr);

        let mut session = mgr.try_session(&code).unwrap();
        // Guard, not an assumption: if setup ever consumes past the planted position the
        // capture below would panic in the fixture rather than in the code under test.
        assert!(
            session.state.rng.high_water() < SAVED_WORD_POS,
            "fixture premise: setup must leave the high-water below the planted position",
        );
        // Plant it the way a shuffle does — advance the live cursor, then promote it through
        // the engine's own monotonic primitive. Never by writing the field.
        session.state.rng.set_word_pos(SAVED_WORD_POS);
        session.state.capture_rng_word_pos();
        let saved_seed = session.state.rng_seed;
        assert_eq!(
            session.state.rng.high_water(),
            SAVED_WORD_POS,
            "fixture premise: a NON-ZERO saved high-water, or this row measures nothing",
        );

        drop(session);
        let json = serde_json::to_string(&mgr.try_session(&code).unwrap().to_persisted()).unwrap();
        let blob: crate::persist::PersistedSession = serde_json::from_str(&json).unwrap();

        // Premise 2, measured: the position survives disk AND the chokepoint resumes it.
        let chokepoint_only = blob
            .state
            .clone()
            .into_game_state()
            .expect("test snapshot satisfies the checked restore contract");
        assert_eq!(
            chokepoint_only.rng.high_water(),
            SAVED_WORD_POS,
            "premise: the persisted blob carries the position across disk",
        );
        assert_eq!(
            chokepoint_only.rng.get_word_pos(),
            chokepoint_only.rng.high_water(),
            "premise: `into_game_state` resumes it, so a zero below is this session's own \
             policy and not a lost field",
        );

        let mut restored = GameSession::from_persisted(blob, &db, &ComboTable::default())
            .expect("supported persisted format config");

        assert_ne!(
            restored.state.rng_seed, saved_seed,
            "the fresh-seed policy must survive this fix",
        );
        assert_eq!(
            restored.state.rng.high_water(),
            0,
            "a freshly seeded stream must not inherit the old stream's high-water",
        );
        assert_eq!(
            restored.state.rng.get_word_pos(),
            restored.state.rng.high_water(),
            "live cursor and persisted high-water must agree after restore",
        );

        assert!(
            !restored.state.players[0].library.is_empty(),
            "reach-guard: the shuffle below must have a library to act on",
        );
        engine::game::library::resolve_and_apply_library_shuffle(
            &mut restored.state,
            PlayerId(0),
            &mut Vec::new(),
        )
        .expect("a restored session must be able to shuffle");
    }

    // CR 107.1c: "remove any number of counters" — a human's intermediate submit
    // ("remove 2 of 3") is not one of the coarse AI candidates (remove-none /
    // remove-all), but the engine validates the full legal space directly.
    #[test]
    fn remove_counters_intermediate_submit_is_validated_by_engine() {
        use engine::types::ability::{
            Effect, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
        };
        use engine::types::counter::CounterType;
        use engine::types::game_state::{CounterCostChoice, GameState, WaitingFor};
        use engine::types::identifiers::CardId;
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token) = mgr.create_game(make_deck(), None);

        let mut state = GameState::new_two_player(7);
        let bearer = engine::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bearer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bearer)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 3);
        let pending = ResolvedAbility::new(
            Effect::RemoveCounter {
                counter_type: None,
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: -1 }),
                target: TargetFilter::SelfRef,
                scope: engine::types::ability::CounterRemovalScope::Single,
            },
            vec![TargetRef::Object(bearer)],
            bearer,
            PlayerId(0),
        );
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: vec![engine::types::game_state::CounterRemovalBudget {
                object_id: bearer,
                counters: vec![(CounterType::Plus1Plus1, 3)],
            }],
            max_total: None,
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(pending),
        };
        mgr.try_session(&code).unwrap().state = state;

        // Discriminating: this "remove 2 of 3" submit is absent from the coarse
        // candidate set ({[], remove-all}) but is legal under the engine's
        // structural validation.
        let intermediate_removal = GameAction::ChooseCountersToRemove {
            response: CounterRemovalResponse::Remove(vec![CounterCostChoice {
                object_id: bearer,
                counter_type: CounterType::Plus1Plus1,
                count: 2,
            }]),
        };
        let session = mgr.try_session(&code).unwrap();
        let (candidates, _, _) = engine_legal_actions_full(&session.state);
        assert!(
            !candidates.contains(&intermediate_removal),
            "the intermediate removal must be absent from coarse candidates"
        );
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, intermediate_removal);

        assert!(
            result.is_ok(),
            "intermediate removal must be accepted, not rejected as illegal: {result:?}"
        );
        let removed_to = mgr.try_session(&code).unwrap().state.objects[&bearer]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0);
        assert_eq!(removed_to, 1, "exactly 2 of 3 +1/+1 counters removed");
    }

    #[test]
    fn sandbox_accepts_debug_action_from_host() {
        let mut mgr = SessionManager::new();
        let (code, token) = create_sandbox_game(&mut mgr);
        // We can't fully start the game without a database, but ShuffleLibrary
        // only validates the player exists, so it works against a pregame
        // state too as long as the player is present. Confirm the gate at
        // least accepts the action — engine validation may still reject if
        // pregame state lacks the player, but the *server gate* must not be
        // the rejecter.
        let result = mgr.try_session(&code).unwrap().handle_action(
            &token,
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(0),
            }),
        );
        // The gate must accept; if engine rejects for other reasons that's
        // beside the point of this test. We assert the gate-specific error
        // text is absent.
        if let Err(e) = &result {
            assert!(
                !e.contains("not permitted") && !e.contains("Sandbox"),
                "Gate rejected the host in a sandbox game: {e}"
            );
        }
        // When the action does succeed, an audit event must be emitted.
        if let Ok(action_result) = result {
            let used = action_result.1.iter().any(|e| {
                matches!(
                    e,
                    engine::types::events::GameEvent::DebugActionUsed { description, .. }
                        if !description.is_empty()
                )
            });
            assert!(used, "Sandbox debug action must emit DebugActionUsed event");
        }
    }

    #[test]
    fn sandbox_rejects_debug_from_revoked_seat() {
        // Default is "all seats permitted" — a guest is only rejected after
        // an explicit revoke. This exercises the revoke escape hatch.
        let mut mgr = SessionManager::new();
        let (code, host_token) = create_sandbox_game(&mut mgr);
        let (guest_token, _state) =
            join_game_with_name(&mut mgr, &code, make_deck(), None, "Guest".to_string())
                .expect("guest joins");

        // Host revokes the guest's default permission.
        let revoke = mgr.try_session(&code).unwrap().handle_action(
            &host_token,
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(1),
            },
        );
        assert!(revoke.is_ok(), "revoke must succeed: {:?}", revoke.err());

        let result = mgr.try_session(&code).unwrap().handle_action(
            &guest_token,
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(1),
            }),
        );
        assert!(result.is_err());
    }

    #[test]
    fn revoked_seat_cannot_create_debug_cards_through_server_card_database() {
        let mut mgr = SessionManager::new();
        let (code, host_token) = create_sandbox_game(&mut mgr);
        let (guest_token, _state) =
            join_game_with_name(&mut mgr, &code, make_deck(), None, "Guest".to_string())
                .expect("guest joins");

        mgr.try_session(&code)
            .unwrap()
            .handle_action(
                &host_token,
                GameAction::RevokeDebugPermission {
                    player_id: PlayerId(1),
                },
            )
            .expect("host revokes the guest's debug permission");

        // The server's source-bound CreateCard path must not skip the shared
        // Debug(_) admission gate before attempting card-database resolution.
        let err = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db(
                &guest_token,
                GameAction::Debug(DebugAction::CreateCard {
                    card_name: "Any Card".to_string(),
                    owner: PlayerId(1),
                    zone: Zone::Battlefield,
                    count: 1,
                    attach_to: None,
                    run_etb: true,
                    nonlegendary: false,
                    creation_kind: DebugCardCreationKind::Card,
                }),
                None,
            )
            .expect_err("revoked guests cannot reach the server CreateCard path");
        assert_eq!(err, "You are not authorized to use debug actions.");
    }

    #[test]
    fn host_can_grant_debug_to_guest() {
        let mut mgr = SessionManager::new();
        let (code, host_token) = create_sandbox_game(&mut mgr);
        let (guest_token, _state) =
            join_game_with_name(&mut mgr, &code, make_deck(), None, "Guest".to_string())
                .expect("guest joins");

        // Host grants debug permission to seat 1.
        let result = mgr.try_session(&code).unwrap().handle_action(
            &host_token,
            GameAction::GrantDebugPermission {
                player_id: PlayerId(1),
            },
        );
        assert!(result.is_ok(), "grant must succeed: {:?}", result.err());
        let session = mgr.try_session(&code).unwrap();
        assert!(session.state.debug_permitted.contains(&PlayerId(1)));

        // Guest can now submit a debug action.
        drop(session);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &guest_token,
            GameAction::Debug(engine::types::actions::DebugAction::ShuffleLibrary {
                player_id: PlayerId(1),
            }),
        );
        if let Err(e) = &result {
            assert!(
                !e.contains("not permitted") && !e.contains("Sandbox"),
                "Gate rejected the granted guest: {e}"
            );
        }

        // Host revokes — guest is no longer permitted.
        let _ = mgr.try_session(&code).unwrap().handle_action(
            &host_token,
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(1),
            },
        );
        let session = mgr.try_session(&code).unwrap();
        assert!(!session.state.debug_permitted.contains(&PlayerId(1)));
        assert!(session.state.debug_permitted.contains(&PlayerId(0)));
    }

    #[test]
    fn non_host_cannot_grant_debug() {
        let mut mgr = SessionManager::new();
        let (code, _host_token) = create_sandbox_game(&mut mgr);
        let (guest_token, _state) =
            join_game_with_name(&mut mgr, &code, make_deck(), None, "Guest".to_string())
                .expect("guest joins");

        let result = mgr.try_session(&code).unwrap().handle_action(
            &guest_token,
            GameAction::GrantDebugPermission {
                player_id: PlayerId(1),
            },
        );
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err, "That action is not allowed right now.");
    }

    #[test]
    fn host_cannot_self_revoke() {
        let mut mgr = SessionManager::new();
        let (code, host_token) = create_sandbox_game(&mut mgr);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &host_token,
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(0),
            },
        );
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err, "That action is not allowed right now.");
    }

    #[test]
    fn grant_outside_sandbox_is_rejected() {
        let mut mgr = SessionManager::new();
        let (code, token) = mgr.create_game(make_deck(), None);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &token,
            GameAction::GrantDebugPermission {
                player_id: PlayerId(1),
            },
        );
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err, "That action is not allowed right now.");
    }

    #[test]
    fn start_game_rejects_non_cedh_deck_when_any_ai_seat_is_cedh() {
        use engine::database::legality::CedhBracketError;
        use engine::game::bracket_estimate::CommanderBracketTier;

        // Build an empty CardDatabase (no real card data needed — the cEDH
        // bracket gate fires before any deck loading).
        let db = Arc::new(engine::database::CardDatabase::default());

        // Construct a two-seat session manually: host (seat 0) + AI (seat 1).
        let pc = 2usize;
        let state = engine::types::game_state::GameState::new(
            engine::types::format::FormatConfig::commander(),
            pc as u8,
            0,
        );
        let ai_pid = PlayerId(1);
        let cedh_config = phase_ai::config::create_config_for_players(
            AiDifficulty::CEDH,
            Platform::Native,
            pc as u8,
        );

        let mut session = GameSession {
            revived_absent_seats: BTreeSet::new(),
            announced_awaited: Vec::new(),
            game_code: "TEST01".to_string(),
            game_log: Arc::default(),
            full_runtime: None,
            state_revision: 0,
            ai_driver_fault: None,
            next_ai_driver_fault_id: 1,
            state,
            player_tokens: vec!["host_token".to_string(), String::new()],
            connected: vec![true, true],
            // Both decks present but with non-cEDH bracket tier (Core is the default).
            decks: vec![
                Some(PlayerDeckPayload {
                    bracket_tier: Some(CommanderBracketTier::Core),
                    ..Default::default()
                }),
                Some(PlayerDeckPayload {
                    bracket_tier: Some(CommanderBracketTier::Core),
                    ..Default::default()
                }),
            ],
            deck_choices: vec![None, None],
            display_names: vec!["Host".to_string(), "AI (CEDH)".to_string()],
            reservations: HashMap::new(),
            timer_seconds: None,
            // This test asserts cEDH bracket validation, not capability.
            hosting: HostingMode::Shared,
            player_count: pc as u8,
            ai_seats: [ai_pid].into_iter().collect(),
            ai_configs: [(ai_pid, cedh_config)].into_iter().collect(),
            ai_session: None,
            lobby_meta: None,
            password_protected: false,
            game_started: false,
            start_when_full: true,
            ranked: false,
            booster_pack_pool: None,
            start_events: Vec::new(),
            takeback: TakebackLedger::new(1),
            deck_pools_cache: None,
            contest: Default::default(),
            active_say_expiry_claim: None,
            next_say_expiry_claim_id: 0,
        };

        let game_started_before = session.game_started;
        let result = session.start_game(&db);

        // The gate must reject with DeckNotCedh.
        assert!(
            matches!(
                result,
                Err(StartGameError::Bracket(
                    CedhBracketError::DeckNotCedh { .. }
                ))
            ),
            "expected DeckNotCedh, got: {:?}",
            result
        );
        // No session state should have been mutated — game_started stays false.
        assert_eq!(session.game_started, game_started_before);
        assert!(!session.game_started);
    }

    /// R2-#4: Two Towers at [human, AI, human] has no contiguous AI run for
    /// the 2-seat Horde roster, so `start_game` rejects the layout instead
    /// of designating seat 2 — a human — as a Horde seat carrying the
    /// challenge library.
    #[test]
    fn horde_two_towers_split_layout_is_rejected_at_start() {
        let db = Arc::new(CardDatabase::default());
        let mut mgr = SessionManager::new();
        let two_towers = FormatConfig::horde(ChallengeDeck::LotrTwoTowersHorde.default_ruleset());
        let (code, _token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(two_towers),
            )
            .expect("3-player Horde room creates");
        let (_token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (_token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        // Seat 1 is the lone AI seat between two humans.
        let mut session = mgr.try_session(&code).unwrap();
        session.ai_seats.insert(PlayerId(1));

        let result = session.start_game(&db);
        assert!(
            matches!(
                result,
                Err(StartGameError::HordeSeatsNotAi {
                    horde_seat_count: 2,
                    player_count: 3,
                })
            ),
            "split layout must be rejected, got: {result:?}",
        );
        assert!(!session.game_started);
    }

    /// The reported 2-human Horde co-op failure: a single-Horde table whose
    /// seats are ALL human has no AI run for the 1-seat roster, so
    /// `start_game` rejects it instead of loading the challenge library
    /// onto a human seat. The multiplayer host flow must therefore reserve
    /// an AI seat for the Horde — the server never reassigns one.
    #[test]
    fn horde_all_human_table_is_rejected_at_start() {
        let db = Arc::new(CardDatabase::default());
        let mut mgr = SessionManager::new();
        let horde = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
        let (code, _token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                Some(horde),
            )
            .expect("2-player Horde room creates");
        let (_token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        assert!(session.ai_seats.is_empty());
        let result = session.start_game(&db);
        assert!(
            matches!(
                result,
                Err(StartGameError::HordeSeatsNotAi {
                    horde_seat_count: 1,
                    player_count: 2,
                })
            ),
            "all-human layout must be rejected, got: {result:?}",
        );
        assert!(!session.game_started);
    }

    /// The repaired layout for the report above: two human survivors plus
    /// one AI seat starts, anchors the Horde on the AI seat, and loads the
    /// challenge library there (replacing the placeholder the AI seat
    /// submitted) while the humans stay the survivor team.
    #[test]
    fn horde_two_humans_plus_ai_horde_starts() {
        use engine::game::decks::cyberman_horde::{
            CYBERMAN_HORDE_NONTOKEN_CARDS, CYBERMAN_HORDE_TOKENS,
        };

        let mut names = vec!["Forest".to_string(), "Mountain".to_string()];
        names.extend(
            CYBERMAN_HORDE_NONTOKEN_CARDS
                .iter()
                .map(|(_, name)| name.to_string()),
        );
        let db = db_with_names(&names);
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        let horde = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
        let (code, _token0) = mgr
            .create_game_n_players(
                crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(horde),
            )
            .expect("3-player Horde room creates");
        join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(data.clone()))),
            "Guest".to_string(),
        )
        .unwrap();
        // Seat 2 becomes the AI Horde through the seat reducer, the way the
        // pregame lobby assigns it.
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(2, list_choice("Forest", 40)),
        );

        let mut session = mgr.try_session(&code).unwrap();
        session
            .start_game(&db)
            .expect("two survivors plus an AI Horde starts");
        assert!(session.game_started);
        assert_eq!(
            session.state.format_config.archenemy_player,
            Some(PlayerId(2))
        );
        let expected_library: usize = CYBERMAN_HORDE_NONTOKEN_CARDS
            .iter()
            .map(|(count, _)| *count as usize)
            .sum::<usize>()
            + CYBERMAN_HORDE_TOKENS
                .iter()
                .map(|(count, _)| *count as usize)
                .sum::<usize>();
        let horde_library = session
            .state
            .players
            .iter()
            .find(|p| p.id == PlayerId(2))
            .expect("Horde seat exists")
            .library
            .len();
        assert_eq!(
            horde_library, expected_library,
            "the Horde seat plays the injected challenge library, not the submitted placeholder"
        );
    }

    /// The one archenemy (CR 904.2a) is still the host's pick after open seats are
    /// removed: the lobby moves the pick with the seats, so "Start now" designates
    /// a seated player.
    #[test]
    fn archenemy_pick_follows_removed_seats_into_the_game() {
        // CR 904.3: the archenemy's default scheme deck takes twenty schemes.
        let schemes: Vec<String> = (0..20).map(|n| format!("Scheme {n}")).collect();
        let db = db_with_core_type(&schemes, CoreType::Scheme);
        for (picked, removed, expected) in [(3, 3, 2), (2, 3, 2), (0, 3, 0)] {
            let mut mgr = SessionManager::new();
            let mut format = FormatConfig::archenemy();
            format.archenemy_player = Some(PlayerId(picked));
            let (code, _token) = mgr
                .create_game_n_players(
                    make_deck(),
                    None,
                    "Host".to_string(),
                    None,
                    4,
                    MatchConfig::default(),
                    Some(format),
                )
                .expect("4-player Archenemy room creates");
            join_game(&mut mgr, &code, make_deck(), None).unwrap();
            join_game(&mut mgr, &code, make_deck(), None).unwrap();
            run_seat_mutation(
                &mut mgr,
                &code,
                &db,
                SeatMutation::Remove {
                    seat_index: removed,
                },
            );

            let mut session = mgr.try_session(&code).unwrap();
            session
                .start_game(&db)
                .expect("the three seated players start");
            assert_eq!(
                session.state.format_config.archenemy_player,
                Some(PlayerId(expected))
            );
        }
    }

    /// The pick's old number still names a seated guest after the removal, so only the
    /// moved pick designates the right player (CR 904.2a).
    #[test]
    fn archenemy_pick_stays_with_its_guest_when_another_takes_the_old_seat() {
        let schemes: Vec<String> = (0..20).map(|n| format!("Scheme {n}")).collect();
        let db = db_with_core_type(&schemes, CoreType::Scheme);
        let mut mgr = SessionManager::new();
        let mut format = FormatConfig::archenemy();
        format.archenemy_player = Some(PlayerId(2));
        let (code, _token) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                Some(format),
            )
            .expect("4-player Archenemy room creates");
        // An AI holds seat 1 while the guests take seats 2 and 3, then the seat opens again.
        run_seat_mutation(&mut mgr, &code, &db, seat_ai_at(1, DeckChoice::Random));
        let (picked, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (other, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            SeatMutation::SetKind {
                seat_index: 1,
                expected_kind: None,
                kind: SeatKind::WaitingHuman,
            },
        );
        run_seat_mutation(&mut mgr, &code, &db, SeatMutation::Remove { seat_index: 1 });

        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(session.player_tokens[1..], [picked, other]);
        session
            .start_game(&db)
            .expect("the three seated players start");
        assert_eq!(
            session.state.format_config.archenemy_player,
            Some(PlayerId(1))
        );
    }

    /// The Horde ceiling is 6 seats: five survivors plus the Horde starts,
    /// anchoring the roster on the lone AI seat.
    #[test]
    fn horde_six_seat_table_starts() {
        use engine::game::decks::cyberman_horde::CYBERMAN_HORDE_NONTOKEN_CARDS;

        let mut names = vec!["Forest".to_string(), "Mountain".to_string()];
        names.extend(
            CYBERMAN_HORDE_NONTOKEN_CARDS
                .iter()
                .map(|(_, name)| name.to_string()),
        );
        let db = db_with_names(&names);
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        let horde = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
        let (code, _token0) = mgr
            .create_game_n_players(
                crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
                None,
                "Host".to_string(),
                None,
                6,
                MatchConfig::default(),
                Some(horde),
            )
            .expect("6-player Horde room creates");
        for guest in 1..5 {
            join_game_with_name(
                &mut mgr,
                &code,
                crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
                Some(DeckChoice::DeckList(Box::new(data.clone()))),
                format!("Guest{guest}"),
            )
            .unwrap();
        }
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(5, list_choice("Forest", 40)),
        );

        let mut session = mgr.try_session(&code).unwrap();
        session
            .start_game(&db)
            .expect("five survivors plus an AI Horde starts");
        assert!(session.game_started);
        assert_eq!(
            session.state.format_config.archenemy_player,
            Some(PlayerId(5))
        );
    }

    /// R2-#4: the Horde anchor is the lowest seat starting a full-AI run
    /// covering the roster; without one the rebuild clears the default
    /// anchor so the pregame state designates nothing (and `start_game`
    /// rejects — see the test above).
    #[test]
    fn horde_anchor_requires_a_full_ai_run() {
        let mut mgr = SessionManager::new();
        let two_towers = FormatConfig::horde(ChallengeDeck::LotrTwoTowersHorde.default_ruleset());
        let (code, _token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(two_towers),
            )
            .expect("3-player Horde room creates");
        let (_token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let (_token2, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        // Contiguous AI run on seats 1+2: anchor 1, both Horde libraries
        // land on AI seats.
        session.ai_seats.insert(PlayerId(1));
        session.ai_seats.insert(PlayerId(2));
        session.rebuild_pregame_state(3);
        assert_eq!(
            session.state.format_config.archenemy_player,
            Some(PlayerId(1))
        );

        // Lone AI seat between two humans: no anchor, and the default
        // seat-0 anchor is cleared rather than left pointing at the host.
        session.ai_seats.remove(&PlayerId(2));
        session.rebuild_pregame_state(3);
        assert_eq!(session.state.format_config.archenemy_player, None);
    }

    /// CR 701.22a / CR 701.25a: a reordered (and partial-2+) scry keep-on-top
    /// selection is a legal freeform selection that `select_cards_variants` does
    /// not enumerate. Before the freeform-skip change it was rejected as
    /// "Illegal action"; now the server must bypass the candidate gate for these
    /// states and let `apply()` validate the selection structurally.
    #[test]
    fn reordered_scry_selection_is_accepted_not_rejected_as_illegal() {
        use engine::game::zones::create_object;
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        // Make the scry the responsibility of the NON-active player so that
        // `authorized_submitter_for_player` is the identity (no turn-decision
        // re-routing) and authorization is unambiguous.
        let scry_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if scry_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        // Give the scrying player a known library and put them in a ScryChoice
        // over its top three cards.
        let mut top_three = Vec::new();
        for i in 0..3 {
            let id = create_object(
                &mut session.state,
                CardId(1000 + i),
                scry_player,
                format!("Scry Card {i}"),
                Zone::Library,
            );
            top_three.push(id);
        }
        let (a, b, c): (ObjectId, ObjectId, ObjectId) = (top_three[0], top_three[1], top_three[2]);
        session.state.waiting_for = WaitingFor::ScryChoice {
            player: scry_player,
            cards: top_three.clone(),
        };
        // ScryChoice carries no PendingContinuation here; the resolution handler
        // tolerates a None continuation (finishes back to priority), so the
        // action's acceptance through the gate is what this test asserts.

        // Reordered, partial-2 keep: [c, a] (drop b to the bottom). This is NOT
        // an enumerated candidate, so it would be rejected by the legality gate.
        let token = token.to_string();
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, GameAction::SelectCards { cards: vec![c, a] });
        assert!(
            result.is_ok(),
            "reordered scry selection should be accepted, got: {result:?}"
        );

        // The selection was applied: c then a rest on top.
        let session = mgr.try_session(&code).unwrap();
        let player_idx = scry_player.0 as usize;
        let library: Vec<ObjectId> = session.state.players[player_idx]
            .library
            .iter()
            .copied()
            .collect();
        assert_eq!(&library[..2], &[c, a]);
        assert!(!library[2..].contains(&b) || library.last() == Some(&b));
    }

    /// A Dig reorder-mode selection (keep all, library-destined, reordered) is a
    /// non-canonical permutation that the candidate enumerator does not list, so
    /// pre-fix the server rejected it as "Illegal action". The server must now
    /// bypass the gate for DigChoice and let `apply()` validate it structurally.
    #[test]
    fn reordered_dig_selection_is_accepted_not_rejected_as_illegal() {
        use engine::game::zones::create_object;
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        let dig_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if dig_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        let mut top_three = Vec::new();
        for i in 0..3 {
            let id = create_object(
                &mut session.state,
                CardId(2000 + i),
                dig_player,
                format!("Dig Card {i}"),
                Zone::Library,
            );
            top_three.push(id);
        }
        let (a, b, c): (ObjectId, ObjectId, ObjectId) = (top_three[0], top_three[1], top_three[2]);
        // Reorder mode: keep all three, library-destined — order matters.
        session.state.waiting_for = WaitingFor::DigChoice {
            mode: engine::types::game_state::DigChoiceMode::Select,
            player: dig_player,
            library_owner: dig_player,
            cards: top_three.clone(),
            keep_count: 3,
            public_keep_count: Some(3),
            up_to: false,
            selectable_cards: top_three.clone(),
            kept_destination: Some(Zone::Library),
            rest_destination: Some(Zone::Library),
            rest_remainder: engine::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: engine::types::ability::DigRestOrder::Preserve,
            source_id: None,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };

        // Non-canonical permutation [c, a, b] — not an enumerated candidate.
        let token = token.to_string();
        drop(session);
        let result = mgr.try_session(&code).unwrap().handle_action(
            &token,
            GameAction::SelectCards {
                cards: vec![c, a, b],
            },
        );
        assert!(
            result.is_ok(),
            "reordered dig selection should be accepted, got: {result:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        let library: Vec<ObjectId> = session.state.players[dig_player.0 as usize]
            .library
            .iter()
            .copied()
            .collect();
        assert_eq!(&library[..3], &[c, a, b]);
    }

    /// CR 103.5: mulligan bottoming allows the selected hand cards in any
    /// order. The server forwards that order to the engine-owned action
    /// admission and `handle_mulligan_bottom` preserves it at library bottom.
    #[test]
    fn reordered_mulligan_bottom_selection_is_accepted_not_rejected_as_illegal() {
        use engine::game::zones::create_object;
        use engine::types::game_state::{
            MulliganDecisionEntry, MulliganDecisionPhase, PendingMulliganAction,
        };
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        let bottom_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if bottom_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        let mut hand = Vec::new();
        for i in 0..2 {
            let id = create_object(
                &mut session.state,
                CardId(3000 + i),
                bottom_player,
                format!("Bottom Card {i}"),
                Zone::Hand,
            );
            hand.push(id);
        }
        let (a, b): (ObjectId, ObjectId) = (hand[0], hand[1]);
        session.state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![MulliganDecisionEntry {
                free_reveals_taken: 0,
                player: bottom_player,
                mulligan_count: 1,
                phase: MulliganDecisionPhase::BottomCards {
                    count: 2,
                    then: PendingMulliganAction::Keep,
                },
            }],
            free_first_mulligan: false,
            declared: Vec::new(),
        };

        let token = token.to_string();
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, GameAction::SelectCards { cards: vec![b, a] });
        assert!(
            result.is_ok(),
            "reordered mulligan bottom selection should be accepted, got: {result:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        let player_idx = bottom_player.0 as usize;
        let hand_after: Vec<ObjectId> = session.state.players[player_idx]
            .hand
            .iter()
            .copied()
            .collect();
        assert!(!hand_after.contains(&a));
        assert!(!hand_after.contains(&b));
        let library_after: Vec<ObjectId> = session.state.players[player_idx]
            .library
            .iter()
            .copied()
            .collect();
        assert_eq!(&library_after[library_after.len() - 2..], &[b, a]);
    }

    /// A duplicate card id must not be able to satisfy a multi-card bottoming
    /// obligation — `[b, b]` for a 2-card obligation has the right length but
    /// only ever moves one physical card, leaving the other owed card
    /// stranded in hand. `validate_bottom_selection` (mulligan.rs) must reject
    /// it before anything is moved; hand, library, and the pending obligation
    /// must all be left exactly as they were.
    #[test]
    fn duplicate_mulligan_bottom_selection_is_rejected() {
        use engine::game::zones::create_object;
        use engine::types::game_state::{
            MulliganDecisionEntry, MulliganDecisionPhase, PendingMulliganAction,
        };
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        let bottom_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if bottom_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        let mut hand = Vec::new();
        for i in 0..2 {
            let id = create_object(
                &mut session.state,
                CardId(3100 + i),
                bottom_player,
                format!("Dup Bottom Card {i}"),
                Zone::Hand,
            );
            hand.push(id);
        }
        let (a, b): (ObjectId, ObjectId) = (hand[0], hand[1]);
        let pending_before = vec![MulliganDecisionEntry {
            free_reveals_taken: 0,
            player: bottom_player,
            mulligan_count: 1,
            phase: MulliganDecisionPhase::BottomCards {
                count: 2,
                then: PendingMulliganAction::Keep,
            },
        }];
        session.state.waiting_for = WaitingFor::MulliganDecision {
            pending: pending_before.clone(),
            free_first_mulligan: false,
            declared: Vec::new(),
        };

        let token = token.to_string();
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, GameAction::SelectCards { cards: vec![b, b] });
        assert!(
            result.is_err(),
            "duplicate mulligan bottom selection must be rejected, got: {result:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::MulliganDecision {
                pending: pending_before,
                free_first_mulligan: false,
                declared: Vec::new(),
            },
            "pending obligation must be unchanged after a rejected selection"
        );
        let player_idx = bottom_player.0 as usize;
        let hand_after: Vec<ObjectId> = session.state.players[player_idx]
            .hand
            .iter()
            .copied()
            .collect();
        assert!(hand_after.contains(&a));
        assert!(hand_after.contains(&b));
        let library_after: Vec<ObjectId> = session.state.players[player_idx]
            .library
            .iter()
            .copied()
            .collect();
        assert!(!library_after.contains(&a));
        assert!(!library_after.contains(&b));
    }

    /// The Tiny Leaders format extension's forced opening-hand bottoming (for
    /// example, extra commanders) is likewise an order-preserving selection;
    /// `handle_opening_hand_bottom` validates and places the submitted order.
    #[test]
    fn reordered_opening_hand_bottom_selection_is_accepted_not_rejected_as_illegal() {
        use engine::game::zones::create_object;
        use engine::types::game_state::{MulliganBottomEntry, OpeningHandBottomReason};
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        let bottom_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if bottom_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        let mut hand = Vec::new();
        for i in 0..2 {
            let id = create_object(
                &mut session.state,
                CardId(4000 + i),
                bottom_player,
                format!("Opening Bottom Card {i}"),
                Zone::Hand,
            );
            hand.push(id);
        }
        let (a, b): (ObjectId, ObjectId) = (hand[0], hand[1]);
        session.state.waiting_for = WaitingFor::OpeningHandBottomCards {
            pending: vec![MulliganBottomEntry {
                player: bottom_player,
                count: 2,
            }],
            reason: OpeningHandBottomReason::TinyLeadersMultiCommander,
        };

        let token = token.to_string();
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, GameAction::SelectCards { cards: vec![b, a] });
        assert!(
            result.is_ok(),
            "reordered opening-hand bottom selection should be accepted, got: {result:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        let player_idx = bottom_player.0 as usize;
        let hand_after: Vec<ObjectId> = session.state.players[player_idx]
            .hand
            .iter()
            .copied()
            .collect();
        assert!(!hand_after.contains(&a));
        assert!(!hand_after.contains(&b));
        let library_after: Vec<ObjectId> = session.state.players[player_idx]
            .library
            .iter()
            .copied()
            .collect();
        assert_eq!(&library_after[library_after.len() - 2..], &[b, a]);
    }

    /// Same duplicate-rejection guarantee as
    /// `duplicate_mulligan_bottom_selection_is_rejected`, for the
    /// `OpeningHandBottomCards` sibling state (e.g. Tiny Leaders forced
    /// pregame bottoming) — `[b, b]` must not satisfy a 2-card obligation.
    #[test]
    fn duplicate_opening_hand_bottom_selection_is_rejected() {
        use engine::game::zones::create_object;
        use engine::types::game_state::{MulliganBottomEntry, OpeningHandBottomReason};
        use engine::types::identifiers::{CardId, ObjectId};
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        let bottom_player = PlayerId(if session.state.active_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if bottom_player == PlayerId(0) {
            &token0
        } else {
            &token1
        };

        let mut hand = Vec::new();
        for i in 0..2 {
            let id = create_object(
                &mut session.state,
                CardId(4100 + i),
                bottom_player,
                format!("Dup Opening Bottom Card {i}"),
                Zone::Hand,
            );
            hand.push(id);
        }
        let (a, b): (ObjectId, ObjectId) = (hand[0], hand[1]);
        let pending_before = vec![MulliganBottomEntry {
            player: bottom_player,
            count: 2,
        }];
        session.state.waiting_for = WaitingFor::OpeningHandBottomCards {
            pending: pending_before.clone(),
            reason: OpeningHandBottomReason::TinyLeadersMultiCommander,
        };

        let token = token.to_string();
        drop(session);
        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, GameAction::SelectCards { cards: vec![b, b] });
        assert!(
            result.is_err(),
            "duplicate opening-hand bottom selection must be rejected, got: {result:?}"
        );

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.state.waiting_for,
            WaitingFor::OpeningHandBottomCards {
                pending: pending_before,
                reason: OpeningHandBottomReason::TinyLeadersMultiCommander,
            },
            "pending obligation must be unchanged after a rejected selection"
        );
        let player_idx = bottom_player.0 as usize;
        let hand_after: Vec<ObjectId> = session.state.players[player_idx]
            .hand
            .iter()
            .copied()
            .collect();
        assert!(hand_after.contains(&a));
        assert!(hand_after.contains(&b));
        let library_after: Vec<ObjectId> = session.state.players[player_idx]
            .library
            .iter()
            .copied()
            .collect();
        assert!(!library_after.contains(&a));
        assert!(!library_after.contains(&b));
    }

    /// CR 702.19b: a single-blocker trample attacker's controller may keep all
    /// damage on the blocker (trample_damage:0) instead of trampling the excess
    /// through. `candidates.rs` enumerates only the greedy trample-through split,
    /// so before the freeform-skip change the multiplayer gate rejected the
    /// keep-on-blocker division as "Illegal action". The server must now bypass
    /// the candidate gate for `AssignCombatDamage` and let `apply()` validate the
    /// submitted division (CR 510.1c/d), accepting every legal one. An illegal
    /// division (wrong total) must still be rejected — by `apply()`, not the gate.
    #[test]
    fn keep_on_blocker_combat_damage_is_accepted_and_wrong_total_rejected() {
        use engine::game::combat::{AttackerInfo, CombatState};
        use engine::game::zones::create_object;
        use engine::types::game_state::{CombatDamageAssignmentMode, DamageSlot};
        use engine::types::identifiers::CardId;
        use engine::types::zones::Zone;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let mut session = mgr.try_session(&code).unwrap();
        // The attacker's controller assigns combat damage. Make that the
        // active player; route the action through whichever token owns them.
        let assigning_player = session.state.active_player;
        let defending_player = PlayerId(if assigning_player == PlayerId(0) {
            1
        } else {
            0
        });
        let token = if assigning_player == PlayerId(0) {
            token0.clone()
        } else {
            token1.clone()
        };

        // A 5/5 trample attacker blocked by a single 2/2.
        let attacker = create_object(
            &mut session.state,
            CardId(3000),
            assigning_player,
            "Fatty".to_string(),
            Zone::Battlefield,
        );
        let blocker = create_object(
            &mut session.state,
            CardId(3001),
            defending_player,
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let mut combat = CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, defending_player)],
            ..Default::default()
        };
        combat.attackers[0].blocked = true;
        combat
            .blocker_to_attacker
            .entry(blocker)
            .or_default()
            .push(attacker);
        combat.blocker_assignments.insert(attacker, vec![blocker]);
        session.state.combat = Some(combat);

        // CR 702.19b: single-blocker trample-with-excess interactive prompt.
        session.state.waiting_for = WaitingFor::AssignCombatDamage {
            player: assigning_player,
            attacker_id: attacker,
            total_damage: 5,
            blockers: vec![DamageSlot {
                blocker_id: blocker,
                lethal_minimum: 2,
            }],
            assignment_modes: vec![CombatDamageAssignmentMode::Normal],
            trample: Some(engine::game::combat::TrampleKind::Standard),
            defending_player,
            attack_target: engine::game::combat::AttackTarget::Player(defending_player),
            pw_loyalty: None,
            pw_controller: None,
        };

        let legal_non_candidate = GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: vec![(blocker, 5)],
            trample_damage: 0,
            controller_damage: 0,
        };
        let (candidates, _, _) = engine_legal_actions_full(&session.state);
        assert!(
            !candidates.contains(&legal_non_candidate),
            "the legal keep-on-blocker split must be absent from the greedy candidates"
        );
        let history_before_illegal = session.takeback.history().len();

        // Illegal division first: wrong total (4 != 5). It reaches apply() and
        // is rejected by the engine, proving candidate removal does not weaken
        // structural validation.
        drop(session);
        let illegal = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token,
                GameAction::AssignCombatDamage {
                    mode: CombatDamageAssignmentMode::Normal,
                    assignments: vec![(blocker, 4)],
                    trample_damage: 0,
                    controller_damage: 0,
                },
                None,
            );
        match illegal {
            Err(SessionActionError::Rejected(rejection)) => assert_eq!(
                rejection.code,
                engine::types::action_rejection::ActionRejectionCode::InvalidAction,
                "wrong-total division must be rejected by apply(), not the gate"
            ),
            Err(error) => panic!(
                "wrong-total division must be rejected by apply(), not the gate, got: {error:?}"
            ),
            Ok(_) => panic!("wrong-total combat damage division must be rejected"),
        }
        assert_eq!(
            mgr.try_session(&code).unwrap().takeback.history().len(),
            history_before_illegal,
            "rejected engine action must not add a takeback snapshot"
        );

        // Legal-but-non-enumerated division: keep all 5 on the blocker, trample
        // nothing through (CR 702.19b). Pre-fix this was rejected as illegal.
        let legal = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token, legal_non_candidate);
        assert!(
            legal.is_ok(),
            "keep-on-blocker combat damage division (CR 702.19b) should be accepted, got: {legal:?}"
        );

        // The defending player took no trample damage — proof the controller's
        // declined-excess division resolved as submitted (life unchanged at 20).
        let session = mgr.try_session(&code).unwrap();
        assert_eq!(session.state.players[defending_player.0 as usize].life, 20);
    }

    /// CR 508.1a–e: each attacker independently chooses a defender. The
    /// candidate enumerator only samples that combinatorial space (it lists
    /// single-target alpha strikes), so a split declaration is legal but absent
    /// from it — the session must admit it and let `apply()` validate. Guards
    /// against reintroducing a candidate-membership legality gate at the
    /// session boundary, while CR 508.1a duplicate rejection stays enforced by
    /// `validate_attackers`.
    #[test]
    fn split_attack_declaration_is_admitted_and_validated_by_the_engine() {
        use engine::game::combat::AttackTarget;
        use engine::game::zones::create_object;
        use engine::types::card_type::CoreType;
        use engine::types::identifiers::CardId;

        let mut mgr = SessionManager::new();
        let (code, token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                None,
            )
            .expect("supported format config");
        let _ = join_game(&mut mgr, &code, make_deck(), None).unwrap();
        let _ = join_game(&mut mgr, &code, make_deck(), None).unwrap();

        let attacks = {
            let mut session = mgr.try_session(&code).unwrap();
            let first = create_object(
                &mut session.state,
                CardId(4000),
                PlayerId(0),
                "First attacker".to_string(),
                Zone::Battlefield,
            );
            let second = create_object(
                &mut session.state,
                CardId(4001),
                PlayerId(0),
                "Second attacker".to_string(),
                Zone::Battlefield,
            );
            for id in [first, second] {
                session
                    .state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Creature);
            }

            session.state.active_player = PlayerId(0);
            session.state.priority_player = PlayerId(0);
            session.state.phase = Phase::DeclareAttackers;
            session.state.waiting_for = WaitingFor::DeclareAttackers {
                player: PlayerId(0),
                valid_attacker_ids: vec![first, second],
                declarer_valid_attacker_ids: vec![],
                valid_attacker_ids_by_owner: Default::default(),
                reopened_reason: None,
                valid_attack_targets: vec![
                    AttackTarget::Player(PlayerId(1)),
                    AttackTarget::Player(PlayerId(2)),
                ],
                valid_attack_targets_by_attacker: None,
                attacker_constraints: Default::default(),
            };

            vec![
                (first, AttackTarget::Player(PlayerId(1))),
                (second, AttackTarget::Player(PlayerId(2))),
            ]
        };
        let action = GameAction::DeclareAttackers {
            attacks: attacks.clone(),
            bands: vec![],
        };

        let enumerated = engine::ai_support::legal_actions(&mgr.try_session(&code).unwrap().state);
        assert!(
            !enumerated.contains(&action),
            "the finite candidate set intentionally omits this split attack: {enumerated:?}"
        );

        // The bypass must not weaken validation: a malformed freeform declaration
        // reaches the engine and is rejected there rather than by candidate lookup.
        let duplicate = mgr
            .try_session(&code)
            .unwrap()
            .handle_action_with_card_db_outcome(
                &token0,
                GameAction::DeclareAttackers {
                    attacks: vec![
                        attacks[0],
                        (attacks[0].0, AttackTarget::Player(PlayerId(2))),
                    ],
                    bands: vec![],
                },
                None,
            );
        assert!(
            matches!(
                duplicate,
                Err(SessionActionError::Rejected(ref rejection))
                    if rejection.code
                        == engine::types::action_rejection::ActionRejectionCode::InvalidAction
            ),
            "a duplicate attacker must be rejected by the engine, got: {duplicate:?}"
        );

        let result = mgr
            .try_session(&code)
            .unwrap()
            .handle_action(&token0, action);
        assert!(
            result.is_ok(),
            "a legal split attack must be validated by apply(), got: {result:?}"
        );
        let session = mgr.try_session(&code).unwrap();
        let attackers = &session.state.combat.as_ref().unwrap().attackers;
        assert_eq!(attackers.len(), 2);
        assert!(attackers.iter().any(|attacker| {
            attacker.object_id == attacks[0].0
                && attacker.attack_target == AttackTarget::Player(PlayerId(1))
        }));
        assert!(attackers.iter().any(|attacker| {
            attacker.object_id == attacks[1].0
                && attacker.attack_target == AttackTarget::Player(PlayerId(2))
        }));
    }

    /// A live, engine-published submission for whichever seat currently holds a
    /// complete progress witness, paired with that seat's authenticated token.
    ///
    /// Deriving the witness from `derive_viewer_interaction` rather than
    /// hand-building one is the point: these tests must exercise a capability
    /// the engine actually minted, or a `StaleInteraction` would be
    /// indistinguishable from a fabricated id.
    fn live_witness<'a>(
        mgr: &SessionManager,
        code: &str,
        token0: &'a str,
        token1: &'a str,
    ) -> (PlayerId, &'a str, &'a str, InteractionSubmission) {
        let state = &mgr.try_session(code).expect("session").state;
        for (player, token, other) in [(PlayerId(0), token0, token1), (PlayerId(1), token1, token0)]
        {
            let filtered = filter_state_for_player(state, player);
            let view = derive_viewer_interaction(state, &filtered, player);
            if let InteractionAvailability::ProgressAvailable { witness } = view.availability {
                return (player, token, other, witness);
            }
        }
        panic!("a started session must publish a progress witness for some seat");
    }

    fn started_two_seat_game() -> (SessionManager, String, String, String) {
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr.create_game(make_deck(), None);
        let (token1, _) = join_game(&mut mgr, &code, make_deck(), None).expect("second seat joins");
        (mgr, code, token0, token1)
    }

    /// Four authenticated seats in Two-Headed Giant (teams {0, 1} and {2, 3}),
    /// opening hands kept, at the first priority window. Returns the tokens by
    /// seat, the seat holding the window and its teammate.
    fn started_two_headed_giant_game() -> (SessionManager, String, Vec<String>, PlayerId, PlayerId)
    {
        let mut mgr = SessionManager::new();
        let (code, token0) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                Some(FormatConfig::two_headed_giant()),
            )
            .expect("supported format config");
        let mut tokens = vec![token0];
        for _ in 0..3 {
            let (token, _) =
                join_game(&mut mgr, &code, make_deck(), None).expect("a teammate seat joins");
            tokens.push(token);
        }
        keep_opening_hands(&mgr, &code, &tokens);
        let WaitingFor::Priority { player: holder } =
            mgr.try_session(&code).unwrap().state.waiting_for.clone()
        else {
            panic!("reach guard: the kept game opens a priority window");
        };
        let teammate = PlayerId(holder.0 ^ 1);
        (mgr, code, tokens, holder, teammate)
    }

    /// The engine-issued Pass turn submission `viewer` may send right now.
    fn pass_turn_offer(state: &GameState, viewer: PlayerId) -> Option<InteractionSubmission> {
        let filtered = filter_state_for_player(state, viewer);
        engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
            .pass_turn_submission
    }

    fn end_of_turn() -> AutoPassMode {
        AutoPassMode::UntilTurnBoundary {
            until: engine::types::game_state::TurnBoundary::EndOfCurrentTurn,
        }
    }

    /// CR 805.5b + CR 117.3d: a Pass turn captured on one decision is never spent
    /// on a newer one. In Two-Headed Giant the holder's teammate passes for
    /// itself through the authenticated session, leaving the same holder, phase
    /// and stack; the holder's captured submission is then refused and changes
    /// nothing, while the offer published for the new decision installs.
    #[test]
    fn a_stale_pass_turn_capture_is_refused_after_a_teammates_public_pass() {
        use engine::types::game_state::{AutoPassRequest, FirstPass, TurnBoundary};

        let (mgr, code, tokens, holder, teammate) = started_two_headed_giant_game();
        let holder_token = tokens[usize::from(holder.0)].clone();
        let teammate_token = tokens[usize::from(teammate.0)].clone();
        let (captured, phase, stack) = {
            let session = mgr.try_session(&code).unwrap();
            (
                pass_turn_offer(&session.state, holder).expect("the holder is offered Pass turn"),
                session.state.phase,
                session.state.stack.clone(),
            )
        };

        mgr.try_session(&code)
            .unwrap()
            .handle_action(
                &teammate_token,
                GameAction::SetAutoPass {
                    mode: AutoPassRequest::UntilTurnBoundary {
                        until: TurnBoundary::EndOfCurrentTurn,
                        first_pass: FirstPass::Unconditional,
                    },
                },
            )
            .expect("the teammate passes for itself");
        let before = mgr.try_session(&code).unwrap().state.clone();
        assert_eq!(
            before.waiting_for,
            WaitingFor::Priority { player: holder },
            "reach guard: the same holder"
        );
        assert_eq!(
            (before.phase, &before.stack),
            (phase, &stack),
            "reach guard: same phase and stack"
        );
        assert!(
            before.priority_passes.contains(&teammate) && !before.priority_passes.contains(&holder),
            "reach guard: only the teammate has passed"
        );

        let stale = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction_with_rejection(&holder_token, captured.clone());
        match stale {
            Err(SessionActionError::Rejected(rejection)) => assert_eq!(
                rejection.code,
                engine::types::action_rejection::ActionRejectionCode::StaleInteraction,
                "the capture answered an older decision"
            ),
            Err(error) => panic!("the capture must be refused as stale, got: {error:?}"),
            Ok(_) => panic!("the capture answered an older decision and must be refused"),
        }
        {
            let session = mgr.try_session(&code).unwrap();
            let after = &session.state;
            assert_eq!(after.waiting_for, before.waiting_for);
            assert_eq!(after.priority_passes, before.priority_passes);
            assert_eq!(after.stack, before.stack);
            assert_eq!(after.auto_pass.get(&holder), None, "no request installed");
            assert!(!after.pass_turn_shortcuts.contains_key(&holder));
        }

        let fresh = pass_turn_offer(&mgr.try_session(&code).unwrap().state, holder)
            .expect("the new decision is offered Pass turn");
        assert_ne!(fresh, captured, "the new decision has its own submission");
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(&holder_token, fresh)
            .expect("the current submission is admitted");
        let session = mgr.try_session(&code).unwrap();
        let after = &session.state;
        assert_eq!(after.auto_pass.get(&holder), Some(&end_of_turn()));
        assert_eq!(
            after
                .pass_turn_shortcuts
                .get(&holder)
                .map(|record| record.installer),
            Some(holder)
        );
    }

    /// The control: with no intervening action the captured Pass turn is
    /// admitted once and installs the holder's reaction-aware request.
    #[test]
    fn an_unchanged_pass_turn_capture_installs_the_request() {
        let (mgr, code, tokens, holder, teammate) = started_two_headed_giant_game();
        let holder_token = tokens[usize::from(holder.0)].clone();
        let captured = pass_turn_offer(&mgr.try_session(&code).unwrap().state, holder)
            .expect("the holder is offered Pass turn");

        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(&holder_token, captured.clone())
            .expect("the unchanged decision admits its Pass turn");

        {
            let session = mgr.try_session(&code).unwrap();
            let after = &session.state;
            assert_eq!(after.auto_pass.get(&holder), Some(&end_of_turn()));
            assert_eq!(
                after
                    .pass_turn_shortcuts
                    .get(&holder)
                    .map(|record| record.installer),
                Some(holder)
            );
            assert_eq!(
                after.auto_pass.get(&teammate),
                None,
                "the holder's press installs nothing for the teammate"
            );
        }
        // The install is a fresh decision boundary, so the spent submission's
        // interaction no longer exists: it is refused as stale, not for any
        // unrelated reason.
        match mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction_with_rejection(&holder_token, captured)
        {
            Err(SessionActionError::Rejected(rejection)) => assert_eq!(
                rejection.code,
                engine::types::action_rejection::ActionRejectionCode::StaleInteraction,
                "the same submission is spent once"
            ),
            Err(error) => panic!("the spent submission must be refused as stale, got: {error:?}"),
            Ok(_) => panic!("the same submission is spent once"),
        };
    }

    #[test]
    fn library_top_arrangement_session_authorizes_only_the_current_decision_controller() {
        use engine::types::game_state::LibraryTopSet;
        use engine::types::interaction::{
            InteractionLibraryTopArrangement, InteractionOpportunityResponse, InteractionResponse,
            InteractionResponseSpec, InteractionSubmission,
        };

        let db = lands_db();
        let (mgr, code) = seated_room(&db, &name_deck("Forest", 40));
        let mut session = mgr.try_session(&code).unwrap();
        session.start_game(&db).expect("the decked room starts");
        let chooser = PlayerId(0);
        let holder = PlayerId(1);
        let holder_token = session.player_tokens[usize::from(holder.0)].clone();
        let cards: Vec<_> = session
            .state
            .library_of(holder)
            .iter()
            .take(2)
            .copied()
            .collect();
        assert_eq!(cards.len(), 2, "the started holder has two cards to offer");
        session.state.active_player = chooser;
        session.state.turn_decision_controller = None;
        session.state.waiting_for = WaitingFor::LibraryTopArrangement {
            chooser,
            sets: vec![LibraryTopSet {
                holder,
                cards: cards.clone(),
            }],
        };
        let authority = session.state.interaction_session_id.clone().unwrap();
        bind_interaction_authority(&mut session.state, authority).unwrap();
        let chooser_view = derive_viewer_interaction(
            &session.state,
            &filter_state_for_player(&session.state, chooser),
            chooser,
        );
        assert!(chooser_view.can_submit);
        let [opportunity] = chooser_view.opportunities.as_slice() else {
            panic!("the chooser must receive exactly one arrangement opportunity");
        };
        assert!(matches!(
            &opportunity.response,
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::LibraryTopArrangement { sets, .. },
                ..
            } if sets.len() == 1
                && sets[0].holder == holder.0
                && sets[0].cards.iter().copied().eq(cards.iter().map(|id| id.0))
        ));
        let answer = InteractionSubmission {
            interaction_id: opportunity.interaction_id.clone(),
            response: InteractionResponse::LibraryTopArrangement {
                arrangements: vec![InteractionLibraryTopArrangement {
                    holder: holder.0,
                    top: vec![cards[1].0],
                    bottom: vec![cards[0].0],
                }],
            },
        };

        let error = session
            .handle_interaction(&holder_token, answer.clone())
            .expect_err("the holder cannot answer for the chooser");
        assert_eq!(error, "You are not authorized to answer that interaction.");
        assert_eq!(session.state.library_of(holder).front(), Some(&cards[0]));
        session.state.turn_decision_controller = Some(holder);
        session
            .handle_interaction(&holder_token, answer.clone())
            .unwrap();
        assert_eq!(session.state.library_of(holder).front(), Some(&cards[1]));
        assert_eq!(session.state.library_of(holder).back(), Some(&cards[0]));
        assert!(session.handle_interaction(&holder_token, answer).is_err());
    }

    /// The multi-authority hostile fixture: two seats, both legitimately
    /// authenticated, one capability. Seat B holding a *valid* token for the
    /// same game must not be able to spend seat A's `interaction_id`.
    #[test]
    fn handle_interaction_binds_the_actor_to_the_authenticated_token() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, acting_token, other_token, witness) =
            live_witness(&mgr, &code, &token0, &token1);

        let before = mgr
            .try_session(&code)
            .unwrap()
            .state
            .active_interaction_slots
            .clone();

        let forged = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(other_token, witness.clone());
        let error = forged.expect_err("a valid token for another seat must not spend this slot");
        assert_eq!(error, "You are not authorized to answer that interaction.");
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before,
            "a refused submission must not consume the capability"
        );

        // The success half is the reach guard: without it the `Err` above could
        // have come from staleness rather than from authorization.
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness)
            .expect("the authenticated owner of the slot may spend it");
        assert_ne!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before,
            "an accepted submission re-mints the interaction slots"
        );
    }

    #[test]
    fn handle_interaction_rejects_an_unknown_token() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, _acting_token, _other, witness) = live_witness(&mgr, &code, &token0, &token1);

        let before_waiting = mgr.try_session(&code).unwrap().state.waiting_for.clone();
        let before_slots = mgr
            .try_session(&code)
            .unwrap()
            .state
            .active_interaction_slots
            .clone();

        let error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction("not-a-real-token", witness)
            .expect_err("an unknown token is not a seat");
        assert_eq!(error, "Invalid player token");

        assert_eq!(
            mgr.try_session(&code).unwrap().state.waiting_for,
            before_waiting
        );
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before_slots
        );
    }

    /// Capability consumption. This is the routine condition the benign
    /// rejection channel exists for: a double-click produces exactly this.
    #[test]
    fn handle_interaction_rejects_a_stale_submission_benignly() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, acting_token, _other, witness) = live_witness(&mgr, &code, &token0, &token1);

        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness.clone())
            .expect("the first submission spends a live capability");

        let error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness)
            .expect_err("an interaction id is single-use");
        assert_eq!(error, "That interaction has already changed.");
    }

    #[test]
    fn handle_interaction_rejects_an_oversized_response_before_the_reducer() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, acting_token, _other, witness) = live_witness(&mgr, &code, &token0, &token1);

        let choice = InteractionChoiceId("a".to_string());
        let oversized = InteractionSubmission {
            interaction_id: witness.interaction_id.clone(),
            response: InteractionResponse::Select {
                choice_ids: vec![choice.clone(); MAX_INTERACTION_LIST_LEN + 1],
            },
        };

        let error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, oversized)
            .expect_err("an oversized response is refused");
        assert_eq!(error, "That interaction response is too large.");

        // Negative sibling: the boundary sits at the constant, not at "any
        // large list". The same shape at exactly the limit is still refused,
        // but for a different reason and further downstream.
        let at_limit = InteractionSubmission {
            interaction_id: witness.interaction_id.clone(),
            response: InteractionResponse::Select {
                choice_ids: vec![choice; MAX_INTERACTION_LIST_LEN],
            },
        };
        let error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, at_limit)
            .expect_err("unknown choices are still refused");
        assert!(
            error != "That interaction response is too large.",
            "the bound must be the constant, not list size in general: {error}"
        );
    }

    #[test]
    fn handle_interaction_defers_to_a_pending_takeback() {
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (acting, acting_token, _other, witness) = live_witness(&mgr, &code, &token0, &token1);

        {
            let mut session = mgr.try_session(&code).unwrap();
            session.push_takeback_snapshot(acting);
            assert_eq!(
                session.request_takeback(acting, RewindTarget::LastAction),
                Ok(TakebackOutcome::Pending)
            );
        }

        let before_slots = mgr
            .try_session(&code)
            .unwrap()
            .state
            .active_interaction_slots
            .clone();
        let error = mgr
            .try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness.clone())
            .expect_err("the table is voting; the state must not move");
        assert_eq!(error, "That action is not allowed right now.");
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before_slots
        );

        // Reach guard: the very same submission succeeds once the interlock is
        // cleared, so the refusal above is attributable to the takeback.
        mgr.try_session(&code)
            .unwrap()
            .cancel_takeback(acting)
            .expect("the requester closes its own vote");
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness)
            .expect("with no pending takeback the same submission applies");
    }

    fn preview_request(
        id: &str,
        witness: &InteractionSubmission,
    ) -> engine::types::interaction::InteractionPreviewRequest {
        engine::types::interaction::InteractionPreviewRequest {
            request_id: engine::types::interaction::PreviewRequestId(id.to_string()),
            interaction_id: witness.interaction_id.clone(),
            response: witness.response.clone(),
        }
    }

    /// Three pins whose `amounts` are each under `MAX_INTERACTION_LIST_LEN` and
    /// whose sum is not — the cumulative branch a naive per-field guard misses.
    fn oversized_preview_request(
        id: &str,
        witness: &InteractionSubmission,
    ) -> engine::types::interaction::InteractionPreviewRequest {
        use engine::types::interaction::{
            AmountAssignment, InteractionShortcutDecision, InteractionShortcutPin,
        };
        let per_pin = MAX_INTERACTION_LIST_LEN / 2;
        let pins: Vec<InteractionShortcutPin> = (0..3)
            .map(|group| InteractionShortcutPin {
                group,
                choice_ids: vec![InteractionChoiceId("a".to_string())],
                amounts: vec![
                    AmountAssignment {
                        choice_id: InteractionChoiceId("a".to_string()),
                        amount: 1,
                    };
                    per_pin
                ],
            })
            .collect();
        for pin in &pins {
            assert!(pin.amounts.len() <= MAX_INTERACTION_LIST_LEN);
        }
        engine::types::interaction::InteractionPreviewRequest {
            request_id: engine::types::interaction::PreviewRequestId(id.to_string()),
            interaction_id: witness.interaction_id.clone(),
            response: engine::types::interaction::InteractionResponse::Shortcut {
                decision: InteractionShortcutDecision::AcceptSuggested,
                pins,
            },
        }
    }

    /// Row 2. `&self` already forbids a write; this asserts the whole
    /// authoritative session is byte-identical across a run of previews that
    /// includes an accepted one, a refused one and an over-budget one — a
    /// mutation on any of those paths moves the serialization.
    #[test]
    fn preview_interaction_commits_nothing() {
        use engine::types::interaction::InteractionPreviewStatus;
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, acting_token, other_token, witness) =
            live_witness(&mgr, &code, &token0, &token1);

        let before_json =
            serde_json::to_string(&mgr.try_session(&code).unwrap().state).expect("serializes");
        let before_slots = mgr
            .try_session(&code)
            .unwrap()
            .state
            .active_interaction_slots
            .clone();
        let before_waiting = mgr.try_session(&code).unwrap().state.waiting_for.clone();
        let before_life: Vec<i32> = mgr
            .try_session(&code)
            .unwrap()
            .state
            .players
            .iter()
            .map(|player| player.life)
            .collect();
        let before_battlefield = mgr.try_session(&code).unwrap().state.battlefield.clone();
        let before_takeback_depth = mgr.try_session(&code).unwrap().takeback.history().len();
        // The field `handle_interaction_with_rejection` writes before applying,
        // for log resolution — the preview route must not reach it.
        let before_log_names = mgr
            .try_session(&code)
            .unwrap()
            .state
            .log_player_names
            .clone();

        let accepted = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &preview_request("a", &witness))
            .expect("the owning seat's preview is answered");
        assert!(
            matches!(accepted.status, InteractionPreviewStatus::Confirmable),
            "the accepted leg must actually reach the reducer simulation: {:?}",
            accepted.status
        );

        let foreign = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(other_token, &preview_request("b", &witness))
            .expect("a valid foreign token is answered, not errored");
        assert!(matches!(
            foreign.status,
            InteractionPreviewStatus::Rejected {
                reason: InteractionReasonCode::NotAuthorized
            }
        ));

        let over_budget = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(
                acting_token,
                &oversized_preview_request("c", &witness),
            )
            .expect("an over-budget preview is a status, not an error");
        assert!(matches!(
            over_budget.status,
            InteractionPreviewStatus::Rejected {
                reason: InteractionReasonCode::PayloadTooLarge
            }
        ));

        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before_slots
        );
        assert_eq!(
            mgr.try_session(&code).unwrap().state.waiting_for,
            before_waiting
        );
        assert_eq!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .players
                .iter()
                .map(|player| player.life)
                .collect::<Vec<_>>(),
            before_life
        );
        assert_eq!(
            mgr.try_session(&code).unwrap().state.battlefield,
            before_battlefield
        );
        assert_eq!(
            mgr.try_session(&code).unwrap().takeback.history().len(),
            before_takeback_depth
        );
        assert_eq!(
            mgr.try_session(&code).unwrap().state.log_player_names,
            before_log_names
        );
        assert_eq!(
            serde_json::to_string(&mgr.try_session(&code).unwrap().state).expect("serializes"),
            before_json,
            "no field of the authoritative state may move on the preview route"
        );

        // Reach guard: the identity above is over a state a submission of the
        // SAME witness demonstrably moves, so it is not the identity of a
        // session nothing can change.
        mgr.try_session(&code)
            .unwrap()
            .handle_interaction(acting_token, witness)
            .expect("the same witness submitted does apply");
        assert_ne!(
            mgr.try_session(&code)
                .unwrap()
                .state
                .active_interaction_slots,
            before_slots,
            "the submission route moves what the preview route left alone"
        );
        assert_ne!(
            serde_json::to_string(&mgr.try_session(&code).unwrap().state).expect("serializes"),
            before_json
        );
    }

    /// Row 3. The multi-authority hostile fixture, on the preview route: two
    /// legitimately authenticated seats, one live capability. Sibling of
    /// `handle_interaction_binds_the_actor_to_the_authenticated_token`.
    #[test]
    fn preview_interaction_binds_the_actor_to_the_authenticated_token() {
        use engine::types::interaction::InteractionPreviewStatus;
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (_acting, acting_token, other_token, witness) =
            live_witness(&mgr, &code, &token0, &token1);
        let request = preview_request("req-1", &witness);

        let forged = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(other_token, &request)
            .expect("a validly authenticated foreign seat gets a status, not an Err");
        assert!(
            matches!(
                forged.status,
                InteractionPreviewStatus::Rejected {
                    reason: InteractionReasonCode::NotAuthorized
                }
            ),
            "the reason code, not merely 'not Confirmable' — a stale or malformed \
             id answers with a different one: {:?}",
            forged.status
        );
        assert_eq!(
            forged.request_id, request.request_id,
            "the answer is correlated"
        );

        // Reach guard: the identical request from the owning token IS answered,
        // so the refusal above is attributable to authorization and not to a
        // stale witness or a broken session.
        let owned = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &request)
            .expect("the owning seat's preview is answered");
        assert!(matches!(
            owned.status,
            InteractionPreviewStatus::Confirmable
        ));
        assert_eq!(owned.request_id, request.request_id);
        assert_eq!(owned.interaction_id, witness.interaction_id);

        // A token that is no seat at all is a different channel entirely.
        let unknown = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection("not-a-real-token", &request)
            .expect_err("an unknown token is not a seat");
        assert!(matches!(
            unknown,
            PreviewRefusal::Operational(ref reason) if reason == "Invalid player token"
        ));
    }

    /// Row 11. Both interlocks, each with the paired positive that the
    /// identical request is answered once the interlock is cleared, and each
    /// asserting the CHANNEL and the code — a pending takeback must not be
    /// reported as an operational failure, nor a driver fault as a rejection.
    #[test]
    fn preview_interaction_refuses_while_either_interlock_holds() {
        use engine::types::interaction::InteractionPreviewStatus;
        let (mgr, code, token0, token1) = started_two_seat_game();
        let (acting, acting_token, _other, witness) = live_witness(&mgr, &code, &token0, &token1);
        let request = preview_request("req-1", &witness);

        {
            let mut session = mgr.try_session(&code).unwrap();
            session.push_takeback_snapshot(acting);
            assert_eq!(
                session.request_takeback(acting, RewindTarget::LastAction),
                Ok(TakebackOutcome::Pending)
            );
        }
        let refused = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &request)
            .expect_err("the table is voting; the preview waits");
        match refused {
            PreviewRefusal::Rejected(rejection) => assert_eq!(
                rejection.code,
                engine::types::action_rejection::ActionRejectionCode::ActionNotAllowed
            ),
            other => panic!("a pending takeback is a game rejection, not {other:?}"),
        }

        mgr.try_session(&code)
            .unwrap()
            .cancel_takeback(acting)
            .expect("the requester closes its own vote");
        let cleared = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &request)
            .expect("with no pending takeback the identical request is answered");
        assert!(matches!(
            cleared.status,
            InteractionPreviewStatus::Confirmable
        ));

        mgr.try_session(&code)
            .unwrap()
            .record_ai_driver_fault(AiDriverFailure::ActionSafetyCapReached { limit: 1 });
        let faulted = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &request)
            .expect_err("a faulted driver fences the whole session");
        match faulted {
            PreviewRefusal::Operational(reason) => assert!(
                reason.contains("Native AI driver fault"),
                "the fault's own message must ride the operational channel: {reason}"
            ),
            other => panic!("a driver fault is operational, not {other:?}"),
        }

        mgr.try_session(&code).unwrap().ai_driver_fault = None;
        let recovered = mgr
            .try_session(&code)
            .unwrap()
            .preview_interaction_with_rejection(acting_token, &request)
            .expect("with the fault cleared the identical request is answered");
        assert!(matches!(
            recovered.status,
            InteractionPreviewStatus::Confirmable
        ));
    }

    /// Parks a one-entry stack in front of a human seat that has already been
    /// passed to, with the AI seat's pass for this cycle already recorded, so
    /// the human's Resolve All has exactly one representative left to ask.
    fn ai_table_awaiting_one_consent() -> (SessionManager, String, PlayerId) {
        let mut mgr = SessionManager::new();
        let (game_code, _token) = mgr.create_game(make_deck(), None);
        let ai_player = PlayerId(1);
        {
            let mut session = mgr
                .try_session(&game_code)
                .expect("a new game retains its session");
            session.ai_seats.insert(ai_player);
            session.ai_configs.insert(
                ai_player,
                phase_ai::config::create_config_for_players(
                    AiDifficulty::Easy,
                    Platform::Native,
                    2,
                ),
            );
            let stack_object = ObjectId(1);
            session.state.active_player = ai_player;
            session.state.priority_player = PlayerId(0);
            session.state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            session.state.priority_passes.insert(ai_player);
            session.state.stack.push_back(StackEntry {
                id: stack_object,
                source_id: stack_object,
                controller: PlayerId(0),
                kind: StackEntryKind::ActivatedAbility {
                    source_id: stack_object,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::NoOp,
                        Vec::new(),
                        stack_object,
                        PlayerId(0),
                    )),
                },
            });
        }
        (mgr, game_code, ai_player)
    }

    /// CR 117.3d: a human Resolve All at a table with AI seats enters the same
    /// fenced session used by direct `UntilStackEmpty` without asking the AI for
    /// anything. The AI seat owing a response is exactly what used to park the
    /// human on a consent prompt they could not clear.
    #[test]
    fn resolve_all_at_an_ai_table_needs_no_ai_consent() {
        let (mgr, game_code, _ai_player) = ai_table_awaiting_one_consent();
        let mut session = mgr
            .try_session(&game_code)
            .expect("the game retains its session");

        apply(
            &mut session.state,
            PlayerId(0),
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Own,
            },
        )
        .expect("the priority holder may start Resolve All");
        assert!(
            !matches!(
                session.state.waiting_for,
                WaitingFor::ResolveAllConsent { .. } | WaitingFor::ResolveAllReady { .. }
            ),
            "the human must never be parked on an AI's consent, got {:?}",
            session.state.waiting_for
        );
        assert!(
            session.state.resolve_all_consent_run.is_none(),
            "the requester's single-participant run materializes immediately"
        );

        session.run_ai();

        assert!(session.state.stack.is_empty());
        assert!(session.state.resolve_all_consent_run.is_none());
        assert!(session.state.stack_resolution_session.is_none());
        assert!(!matches!(
            session.state.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
    }

    /// The public server driver observes the final state after the engine-owned
    /// runner, with no extra Resolve All transport action.
    #[test]
    fn run_ai_publishes_the_completed_shared_session() {
        let (mgr, game_code, _ai_player) = ai_table_awaiting_one_consent();
        let mut session = mgr
            .try_session(&game_code)
            .expect("the game retains its session");

        apply(
            &mut session.state,
            PlayerId(0),
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Own,
            },
        )
        .expect("the priority holder may start Resolve All");

        let transitions = session.run_ai();

        assert!(
            session.state.stack.is_empty(),
            "the consented entry must have resolved, stack: {:?}",
            session.state.stack
        );
        assert!(
            session.state.resolve_all_consent_run.is_none(),
            "one run authorizes one batch and must not outlive it"
        );
        // CR 117.3d: an `Own` run asks nobody, so the AI-grant round-trip that
        // used to supply a second transition here no longer happens -- that
        // round-trip is the defect this test's fixture reproduces. What must
        // still hold is that the engine-owned runner published, and that no
        // frame it published ever parked a player on a consent decision.
        assert!(
            !transitions.transitions.is_empty(),
            "the engine-owned runner must publish the post-collapse state"
        );
        assert!(
            transitions.transitions.iter().all(|transition| !matches!(
                transition.state.waiting_for,
                WaitingFor::ResolveAllConsent { .. } | WaitingFor::ResolveAllReady { .. }
            )),
            "a published frame parked a player on a Resolve All consent decision"
        );
        assert!(
            transitions
                .transitions
                .iter()
                .any(|transition| transition.state.stack.is_empty()),
            "no broadcast frame carried the post-collapse state"
        );
    }

    /// The same rule read from the other side: an AI seat's Resolve All is that
    /// seat's own pre-commitment too, so it never interrupts the human for a
    /// consent decision and never leaves a Ready latch behind.
    #[test]
    fn an_ai_resolve_all_does_not_prompt_the_human() {
        let (mgr, game_code, ai_player) = ai_table_awaiting_one_consent();
        let mut session = mgr
            .try_session(&game_code)
            .expect("the game retains its session");
        // Flip the roles: the AI seat is the one starting Resolve All.
        session.state.priority_player = ai_player;
        session.state.waiting_for = WaitingFor::Priority { player: ai_player };
        session.state.priority_passes.clear();
        session.state.priority_passes.insert(PlayerId(0));

        apply(
            &mut session.state,
            ai_player,
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Own,
            },
        )
        .expect("the priority holder may start Resolve All");

        assert!(
            !matches!(
                session.state.waiting_for,
                WaitingFor::ResolveAllConsent { .. } | WaitingFor::ResolveAllReady { .. }
            ),
            "the human is never asked to approve another seat's Resolve All, got {:?}",
            session.state.waiting_for
        );
        assert!(
            session.state.resolve_all_consent_run.is_none(),
            "the requester's single-participant run materializes immediately"
        );
        assert!(session.state.stack.is_empty());
        assert!(session.state.stack_resolution_session.is_none());
    }

    /// Generic reconstruction deliberately preserves a coherent automation
    /// session. The restore owner must opt into the one explicit resume after
    /// it finishes attaching runtime authority.
    #[test]
    fn restored_session_resumes_a_coherent_automation_once_on_explicit_request() {
        let (mgr, game_code, ai_player) = ai_table_awaiting_one_consent();
        let mut session = mgr
            .try_session(&game_code)
            .expect("the game retains its session");
        let initial_stack_len = session.state.stack.len();
        let entry = session
            .state
            .stack
            .back()
            .expect("fixture retains a stack entry");
        session.state.stack_resolution_session = Some(StackResolutionSession {
            entries: vec![StackResolutionEntryFence::capture(entry)],
            cursor: 0,
            representatives: BTreeSet::from([PlayerId(0), ai_player]),
            verified_pass_owners: BTreeSet::new(),
            budget: StackResolutionBudget::Unlimited,
            policy: StackResolutionPolicy::Committed,
            auto_pass_overlay: StackResolutionAutoPassOverlay {
                baseline: BTreeMap::new(),
            },
        });
        for representative in [PlayerId(0), ai_player] {
            session.state.auto_pass.insert(
                representative,
                AutoPassMode::UntilStackEmpty {
                    initial_stack_len,
                    policy: StackResolutionPolicy::Committed,
                },
            );
        }
        assert!(session.state.stack_resolution_session.is_some());
        let revision_before = session.state_revision;
        let persisted = session.to_persisted();

        let mut restored = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .expect("the snapshot restores");

        assert!(
            restored.state.stack_resolution_session.is_some(),
            "generic restore must preserve the active shared session"
        );
        assert!(
            !restored.state.stack.is_empty(),
            "generic restore must not resolve a stack entry"
        );
        assert_eq!(restored.state_revision, revision_before);

        let resumed = restored
            .resume_restored_stack_automation()
            .expect("the fixture's restore resume is representable");
        assert_eq!(
            resumed.presentation.outcome,
            RestoredStackAutomationOutcome::Progressed,
            "the coherent authorization enters the ordinary runner"
        );
        assert_eq!(resumed.state_revision, Some(revision_before + 1));
        let broadcast = resumed
            .broadcast
            .as_ref()
            .expect("resume recomputes broadcast");
        let (expected_legal, expected_costs, expected_by_object) =
            engine_legal_actions_full(&restored.state);
        assert_eq!(&broadcast.0, &restored.state);
        assert_eq!(&broadcast.1, &expected_legal);
        assert_eq!(
            broadcast.2,
            auto_pass_recommended(&restored.state, &broadcast.1)
        );
        assert_eq!(&broadcast.3, &expected_costs);
        assert_eq!(&broadcast.4, &expected_by_object);
        assert!(
            resumed.presentation.omitted_event_count > 0,
            "the runner's complete internal event batch must be accounted for"
        );
        let presentation_wire =
            serde_json::to_string(&resumed.presentation).expect("bounded presentation serializes");
        assert!(
            !presentation_wire.contains("events"),
            "the transport presentation must not serialize the internal event batch"
        );
        assert!(restored.state.stack.is_empty());
        assert!(restored.state.stack_resolution_session.is_none());

        let repeated = restored
            .resume_restored_stack_automation()
            .expect("the fixture's restore resume is representable");
        assert_eq!(
            repeated.presentation.outcome,
            RestoredStackAutomationOutcome::Noop
        );
        assert_eq!(repeated.state_revision, None);
        assert!(repeated.broadcast.is_none());
        assert_eq!(
            restored.state_revision,
            revision_before + 1,
            "the explicit resume must be one-shot"
        );
    }

    /// Legacy Ready persistence is identified exclusively by its missing
    /// baseline; its explicit resume repair remains readable during migration.
    #[test]
    fn explicit_restore_resume_repairs_a_legacy_latch_whose_run_is_gone() {
        let (mgr, game_code, ai_player) = ai_table_awaiting_one_consent();
        let mut session = mgr
            .try_session(&game_code)
            .expect("the game retains its session");
        // `Shared` is the scope that still opens a consent queue; a missing
        // baseline is then what identifies the run as the legacy encoding this
        // migration path repairs.
        apply(
            &mut session.state,
            PlayerId(0),
            GameAction::BeginResolveAll {
                max_resolutions: 1,
                scope: ResolveAllScope::Shared,
            },
        )
        .expect("the priority holder may start a shared Resolve All");
        let WaitingFor::ResolveAllConsent { epoch, .. } = session.state.waiting_for else {
            panic!("expected a pending consent prompt");
        };
        session
            .state
            .resolve_all_consent_run
            .as_mut()
            .expect("fresh consent run exists")
            .auto_pass_baseline = None;
        apply(
            &mut session.state,
            ai_player,
            GameAction::RespondResolveAllConsent {
                epoch,
                decision: ResolveAllConsentDecision::Grant,
            },
        )
        .expect("the AI representative may grant");
        session.state.resolve_all_consent_run = None;
        let persisted = session.to_persisted();

        let mut restored = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .expect("the snapshot restores");

        assert!(matches!(
            restored.state.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        let revision_before = restored.state_revision;
        let original = restored.state.resolved_rules_journal.clone();
        let limit = u64::MAX - engine::types::resolved_commands::RESTORE_ORDINAL_RESERVE;
        let mut journal = serde_json::to_value(&original).unwrap();
        journal["next_command_ordinal"] = limit.into();
        restored.state.resolved_rules_journal = serde_json::from_value(journal).unwrap();
        restored.state.refuse_exhausted_rules_journal().unwrap();
        let error = restored
            .resume_restored_stack_automation()
            .expect_err("repair would spend the restore reserve");
        assert!(
            error
                .to_string()
                .contains("resolved-rules journal is exhausted"),
            "{error}"
        );
        assert_eq!(restored.state_revision, revision_before);
        assert_eq!(
            restored
                .state
                .resolved_rules_journal
                .next_command_ordinal()
                .0,
            limit
        );
        assert!(matches!(
            restored.state.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        assert_eq!(restored.state.stack.len(), 1);

        restored.state.resolved_rules_journal = original;
        let resumed = restored
            .resume_restored_stack_automation()
            .expect("the fixture's restore resume is representable");

        assert!(
            matches!(restored.state.waiting_for, WaitingFor::Priority { .. }),
            "a run-less latch must repair to ordinary priority, got {:?}",
            restored.state.waiting_for
        );
        assert_eq!(
            restored.state.stack.len(),
            1,
            "nothing may resolve without a run to authorize it"
        );
        assert_eq!(
            resumed.presentation.outcome,
            RestoredStackAutomationOutcome::ZeroResolutionRepair
        );
        assert_eq!(resumed.state_revision, Some(revision_before + 1));
        assert!(resumed.broadcast.is_some());
    }

    #[test]
    fn explicit_restore_resume_is_a_revision_preserving_noop_for_ordinary_priority() {
        let (mgr, game_code, _) = ai_table_awaiting_one_consent();
        let session = mgr.try_session(&game_code).expect("session exists");
        let persisted = session.to_persisted();
        let mut restored = GameSession::from_persisted(
            persisted,
            &Arc::new(CardDatabase::default()),
            &ComboTable::default(),
        )
        .expect("ordinary state restores");
        let revision_before = restored.state_revision;

        let resumed = restored
            .resume_restored_stack_automation()
            .expect("the fixture's restore resume is representable");

        assert_eq!(
            resumed.presentation.outcome,
            RestoredStackAutomationOutcome::Noop
        );
        assert_eq!(resumed.state_revision, None);
        assert!(resumed.broadcast.is_none());
        assert_eq!(restored.state_revision, revision_before);
    }

    // ── Seat deck provenance, persistence revision, and restore ────────────

    use engine::game::bracket_estimate::CommanderBracketTier;

    /// A minimal card entry for every name a fixture deck uses, so
    /// `resolve_deck` succeeds against a database this test owns.
    fn db_with_names(names: &[String]) -> Arc<CardDatabase> {
        db_with_core_type(names, CoreType::Land)
    }

    fn db_with_core_type(names: &[String], core_type: CoreType) -> Arc<CardDatabase> {
        let entries: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| {
                (
                    name.to_lowercase(),
                    serde_json::json!({
                        "name": name,
                        "mana_cost": { "type": "NoCost" },
                        "card_type": {
                            "supertypes": [], "core_types": [core_type], "subtypes": []
                        },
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
                    }),
                )
            })
            .collect();
        Arc::new(
            CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
                .expect("fixture database parses"),
        )
    }

    /// Row 9 leg (d)'s seed: Quicksilver Lapidary's real Oracle text run
    /// through the production parser, so the conjure the registry rebuild
    /// finds is the parser's own output rather than a hand-built AST.
    fn conjure_seed_face() -> engine::types::card::CardFace {
        const ORACLE: &str =
            "When Quicksilver Lapidary enters, conjure a card named Mox Opal into your hand.";
        let parsed = engine::parser::oracle::parse_oracle_text(
            ORACLE,
            "Quicksilver Lapidary",
            &[],
            &["Creature".to_string()],
            &["Phyrexian".to_string(), "Artificer".to_string()],
        );
        let mut face = make_deck().main_deck[0].card.clone();
        face.name = "Quicksilver Lapidary".to_string();
        face.card_type = CardType {
            supertypes: vec![],
            core_types: vec![engine::types::card_type::CoreType::Creature],
            subtypes: vec!["Phyrexian".to_string(), "Artificer".to_string()],
        };
        face.oracle_text = Some(ORACLE.to_string());
        face.abilities = parsed.abilities;
        face.triggers = parsed.triggers;
        face.static_abilities = parsed.statics;
        face.replacements = parsed.replacements;
        face
    }

    /// Row 9 leg (d): the faces a restore rebuilds from `deck_pools` alone.
    ///
    /// `rehydrate_card_db_metadata` is the first statement the restore
    /// closure's rehydrate call runs, and it reads `state.deck_pools` to
    /// rebuild `card_face_registry`. Both are `#[serde(skip)]`, so the gate is
    /// open after every decode — a reinstatement placed anywhere after that
    /// call loses every face seeded only by a pool entry.
    #[test]
    fn a_restore_rebuilds_conjure_faces_seeded_only_by_a_deck_pool() {
        let db = db_with_names(&[
            "Forest".to_string(),
            "Mox Opal".to_string(),
            "Quicksilver Lapidary".to_string(),
        ]);
        let seed = conjure_seed_face();

        let restored_registry = |pool_face: engine::types::card::CardFace| {
            let mut mgr = SessionManager::new();
            // Historic rather than the default Standard: a conjure face is
            // digital-only, and a Standard pool seeds no such face.
            let (code, _) = mgr
                .create_game_n_players(
                    make_deck(),
                    None,
                    String::new(),
                    None,
                    2,
                    MatchConfig::default(),
                    Some(FormatConfig::historic()),
                )
                .expect("Historic must admit a 2-seat session");
            let mut session = mgr.try_session(&code).unwrap();
            session.state.deck_pools = vec![PlayerDeckPool {
                player: PlayerId(0),
                registered_main: Arc::new(vec![DeckEntry {
                    card: pool_face.clone(),
                    count: 1,
                }]),
                current_main: Arc::new(vec![DeckEntry {
                    card: pool_face,
                    count: 1,
                }]),
                ..Default::default()
            }];
            // Reach guard: nothing in the object map can seed the registry, so
            // a face that survives came from the pools and nowhere else.
            assert_eq!(
                session.state.objects.len(),
                0,
                "reach guard: the walked object map must be empty, or a face \
                 could reach the registry without the pools"
            );
            let restored = round_trip_through_disk(&session, &db);
            assert_eq!(
                restored.state.deck_pools.len(),
                1,
                "the pools themselves must survive the round trip"
            );
            restored.state.card_face_registry.clone()
        };

        let seeded = restored_registry(seed);
        assert!(
            seeded.contains_key("mox opal"),
            "a conjure face seeded only by a deck-pool entry must survive the \
             restore; got {:?}",
            seeded.keys().collect::<Vec<_>>()
        );

        // Control: the same restore with a pool that conjures nothing must not
        // produce the face, so the leg above measures the seed rather than a
        // database the restore preloads wholesale.
        let unseeded = restored_registry(make_deck().main_deck[0].card.clone());
        assert!(
            !unseeded.contains_key("mox opal"),
            "control: a pool with no conjure card must seed no conjure face"
        );
    }

    fn lands_db() -> Arc<CardDatabase> {
        db_with_names(&["Forest".to_string(), "Mountain".to_string()])
    }

    /// Every starter deck resolves against this database, so a restore that
    /// re-drew one would produce a real deck rather than failing to resolve.
    fn every_starter_db() -> Arc<CardDatabase> {
        let mut names = vec!["Forest".to_string(), "Mountain".to_string()];
        for deck_name in crate::starter_decks::starter_deck_names() {
            names.extend(
                crate::starter_decks::find_starter_deck(deck_name)
                    .expect("the table names this deck")
                    .main_deck,
            );
        }
        db_with_names(&names)
    }

    fn name_deck(name: &str, count: usize) -> crate::starter_decks::DeckData {
        crate::starter_decks::DeckData {
            main_deck: vec![name.to_string(); count],
            ..Default::default()
        }
    }

    fn list_choice(name: &str, count: usize) -> DeckChoice {
        DeckChoice::DeckList(Box::new(name_deck(name, count)))
    }

    /// Uses the real conversion for submitted lists. Starter and random decks
    /// use Forest because the fixture databases don't include the starter table.
    struct NameListResolver;

    impl seat_reducer::types::DeckResolver for NameListResolver {
        fn resolve(
            &self,
            choice: &DeckChoice,
        ) -> Result<engine::game::deck_loading::PlayerDeckList, String> {
            Ok(match choice {
                DeckChoice::DeckList(data) => (**data).clone().into(),
                DeckChoice::Named(_) | DeckChoice::Random => {
                    engine::game::deck_loading::PlayerDeckList {
                        main_deck: vec!["Forest".to_string()],
                        ..Default::default()
                    }
                }
            })
        }
    }

    fn run_seat_mutation(
        mgr: &mut SessionManager,
        code: &str,
        db: &CardDatabase,
        mutation: SeatMutation,
    ) -> SeatDelta {
        let resolver = NameListResolver;
        let ctx = seat_reducer::types::ReducerCtx {
            platform: Platform::Native,
            deck_resolver: &resolver,
        };
        let mut seat_state = mgr.try_session(code).unwrap().seat_state();
        let delta = seat_reducer::apply(&mut seat_state, mutation, &ctx).expect("legal mutation");
        mgr.try_session(code).unwrap().apply_seat_delta(
            seat_state,
            &delta,
            db,
            &ComboTable::default(),
        );
        delta
    }

    fn seat_ai_at(seat_index: u8, deck: DeckChoice) -> SeatMutation {
        SeatMutation::SetKind {
            seat_index,
            expected_kind: None,
            kind: SeatKind::Ai {
                difficulty: AiDifficulty::Easy,
                deck,
            },
        }
    }

    fn main_deck_names(payload: &PlayerDeckPayload) -> Vec<String> {
        payload
            .main_deck
            .iter()
            .flat_map(|entry| std::iter::repeat_n(entry.card.name.clone(), entry.count as usize))
            .collect()
    }

    /// Mirrors `phase-server`'s `ServerDeckResolver` without its database check: a
    /// `DeckList` converts through the engine's `From<DeckData> for PlayerDeckList`,
    /// so every field the wire list carries reaches the seat delta.
    struct ConvertingResolver;

    impl seat_reducer::types::DeckResolver for ConvertingResolver {
        fn resolve(
            &self,
            choice: &DeckChoice,
        ) -> Result<engine::game::deck_loading::PlayerDeckList, String> {
            match choice {
                DeckChoice::DeckList(data) => Ok(engine::game::deck_loading::PlayerDeckList::from(
                    (**data).clone(),
                )),
                DeckChoice::Named(_) | DeckChoice::Random => {
                    Err("this resolver only converts submitted lists".to_string())
                }
            }
        }
    }

    /// An AI seat's submitted list keeps its printings sidecar through the reducer's
    /// delta into the session's stored payload. Reverting `apply_seat_delta` to a
    /// hand-written `DeckData` literal without the field leaves `decks[1].printings`
    /// empty and fails the last assertion.
    #[test]
    fn an_ai_seat_deck_list_keeps_its_printings_through_apply_seat_delta() {
        use engine::types::card_printing::{CardPrinting, DeckPrinting, DeckSection};

        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let mut data = name_deck("Forest", 1);
        data.printings = vec![DeckPrinting {
            section: DeckSection::MainDeck,
            name: "Forest".to_string(),
            count: 1,
            printing: CardPrinting::owner("lea", "294"),
        }];

        let resolver = ConvertingResolver;
        let ctx = seat_reducer::types::ReducerCtx {
            platform: Platform::Native,
            deck_resolver: &resolver,
        };
        let mut seat_state = mgr.try_session(&code).unwrap().seat_state();
        let delta = seat_reducer::apply(
            &mut seat_state,
            seat_ai_at(1, DeckChoice::DeckList(Box::new(data.clone()))),
            &ctx,
        )
        .expect("legal mutation");
        mgr.try_session(&code).unwrap().apply_seat_delta(
            seat_state,
            &delta,
            &db,
            &ComboTable::default(),
        );

        let session = mgr.try_session(&code).unwrap();
        let payload = session.decks[1].as_ref().expect("the AI seat resolved");
        // Reach guard: the seat's deck resolved, so the sidecar assertion below
        // is not reading a seat that was cleared.
        assert_eq!(main_deck_names(payload), vec!["Forest".to_string()]);
        assert_eq!(payload.printings, data.printings);
    }

    #[test]
    fn a_seat_edit_advances_the_persistence_revision() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let before = mgr.try_session(&code).unwrap().state_revision;

        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(1, list_choice("Forest", 1)),
        );

        assert!(
            mgr.try_session(&code).unwrap().state_revision > before,
            "a seat edit writes persisted fields, so it must allocate a revision"
        );
    }

    #[test]
    fn a_join_advances_the_persistence_revision() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let before = mgr.try_session(&code).unwrap().state_revision;

        join_game(&mut mgr, &code, make_deck(), None).expect("seat 1 is open");

        assert!(mgr.try_session(&code).unwrap().state_revision > before);
    }

    #[test]
    fn a_no_op_seat_edit_still_allocates_a_revision() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let before = mgr.try_session(&code).unwrap().state_revision;

        // The durability contract, not a state transition: an empty delta
        // still produces a snapshot that must clear the persistence fence.
        let seat_state = mgr.try_session(&code).unwrap().seat_state();
        mgr.try_session(&code).unwrap().apply_seat_delta(
            seat_state,
            &SeatDelta::empty(),
            &db,
            &ComboTable::default(),
        );

        assert!(mgr.try_session(&code).unwrap().state_revision > before);
    }

    #[test]
    fn conditional_seat_assignment_preserves_joined_session_and_advances_revision() {
        let mut mgr = SessionManager::new();
        let (code, host) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                Some(FormatConfig::commander()),
            )
            .unwrap();
        let db = lands_db();
        let guest_data = name_deck("Forest", 8);
        let (guest, _) = join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), &guest_data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(guest_data.clone()))),
            "Guest".to_string(),
        )
        .unwrap();
        let (other, _) =
            join_game_with_name(&mut mgr, &code, make_deck(), None, "Other".to_string()).unwrap();
        let before = mgr.try_session(&code).unwrap().state_revision;
        let mut mutation = seat_ai_at(1, list_choice("Mountain", 1));
        if let SeatMutation::SetKind { expected_kind, .. } = &mut mutation {
            *expected_kind = Some(SeatKind::WaitingHuman);
        }
        let delta = run_seat_mutation(&mut mgr, &code, &db, mutation);
        mgr.unindex_tokens(&delta.invalidated_tokens);
        {
            let session = mgr.try_session(&code).unwrap();
            assert_eq!(session.seat_state().seats[1], SeatKind::JoinedHuman);
            assert_eq!(
                session.player_tokens,
                vec![host.clone(), guest.clone(), other.clone(), String::new()]
            );
            assert_eq!(session.display_names[1], "Guest");
            assert!(session.connected[1]);
            assert_eq!(
                main_deck_names(session.decks[1].as_ref().unwrap()),
                guest_data.main_deck
            );
            assert_eq!(
                session.deck_choices[1],
                Some(DeckChoice::DeckList(Box::new(guest_data)))
            );
            assert!(session.state_revision > before);
        }
        assert_eq!(mgr.game_for_token(&guest), Some(code.as_str()));
        assert_eq!(mgr.game_for_token(&other), Some(code.as_str()));
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(3, list_choice("Mountain", 1)),
        );
        assert!(matches!(
            mgr.try_session(&code).unwrap().seat_state().seats[3],
            SeatKind::Ai { .. }
        ));
        let delta = run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            SeatMutation::SetKind {
                seat_index: 1,
                kind: SeatKind::WaitingHuman,
                expected_kind: None,
            },
        );
        mgr.unindex_tokens(&delta.invalidated_tokens);
        assert_eq!(delta.invalidated_tokens, vec![guest.clone()]);
        assert_eq!(mgr.game_for_token(&guest), None);
        assert_eq!(mgr.game_for_token(&host), Some(code.as_str()));
        assert_eq!(mgr.game_for_token(&other), Some(code.as_str()));
    }

    #[test]
    fn both_projections_echo_the_installed_ai_deck() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let choice = list_choice("Mountain", 1);

        run_seat_mutation(&mut mgr, &code, &db, seat_ai_at(1, choice.clone()));

        let session = mgr.try_session(&code).unwrap();
        let expected = SeatKind::Ai {
            difficulty: AiDifficulty::Easy,
            deck: choice,
        };
        assert_eq!(session.player_slot_info()[1].kind, expected, "wire view");
        assert_eq!(session.seat_state().seats[1], expected, "reducer input");
    }

    #[test]
    fn re_sending_the_same_ai_seat_yields_an_empty_delta() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let choice = list_choice("Mountain", 1);
        run_seat_mutation(&mut mgr, &code, &db, seat_ai_at(1, choice.clone()));

        // The loop the client's promote-on-non-DeckList effect drives: with the
        // choice echoed back, the reducer's `current == kind` short-circuit
        // fires and the seat is not torn down and re-resolved.
        let delta = run_seat_mutation(&mut mgr, &code, &db, seat_ai_at(1, choice));

        assert!(delta.new_ai.is_empty(), "new_ai: {:?}", delta.new_ai);
        assert!(
            delta.removed_ai.is_empty(),
            "removed_ai: {:?}",
            delta.removed_ai
        );
        assert!(
            delta.mutated_seats.is_empty(),
            "mutated_seats: {:?}",
            delta.mutated_seats
        );
    }

    #[test]
    fn a_named_ai_deck_choice_is_not_coerced_to_a_list() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        let choice = DeckChoice::Named("Red Deck Wins".to_string());

        run_seat_mutation(&mut mgr, &code, &db, seat_ai_at(1, choice.clone()));

        assert_eq!(
            mgr.try_session(&code).unwrap().player_slot_info()[1].kind,
            SeatKind::Ai {
                difficulty: AiDifficulty::Easy,
                deck: choice,
            }
        );
    }

    /// A Horde ruleset admitted at three seats, where two survivors share a pool
    /// of one and a single survivor would be dealt zero. Dropping the waiting seat
    /// must be refused up front: the rebuild deals for one survivor and
    /// `starting_life_seeds` panics on an invalid pool. The room must stay usable
    /// after the refusal.
    #[test]
    fn horde_room_refuses_a_seat_removal_its_ruleset_cannot_deal() {
        let mut ruleset = engine::types::format::ChallengeDeck::CybermanHorde.default_ruleset();
        ruleset.combined_base_life = 0;
        ruleset.per_extra_survivor_life_delta = 1;
        let format = FormatConfig::horde(ruleset);
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                3,
                MatchConfig::default(),
                Some(format),
            )
            .expect("two survivors have a pool of 1, so three seats are admitted");
        let db = lands_db();
        let resolver = NameListResolver;
        let ctx = seat_reducer::types::ReducerCtx {
            platform: Platform::Native,
            deck_resolver: &resolver,
        };

        // The Horde is the AI seat; the other two seats are survivors.
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(2, list_choice("Forest", 1)),
        );
        let mut seat_state = mgr.try_session(&code).unwrap().seat_state();
        let seats_before = seat_state.seats.clone();
        let err = seat_reducer::apply(
            &mut seat_state,
            SeatMutation::Remove { seat_index: 1 },
            &ctx,
        )
        .expect_err("a one-survivor pool of 0 is not a dealable roster");
        assert!(
            matches!(&err, seat_reducer::types::SeatError::InvalidRoster(reason)
                if reason.contains("Horde starting totals")),
            "{err:?}"
        );
        assert_eq!(seat_state.seats, seats_before, "no seat was dropped");

        // The refused change never reached the session; the room still takes
        // a legal change and keeps its three seats.
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(2, list_choice("Mountain", 1)),
        );
        assert_eq!(mgr.try_session(&code).unwrap().seat_state().seats.len(), 3);
    }

    #[test]
    fn removing_a_seat_renumbers_deck_and_choice_together() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr
            .create_game_n_players(
                make_deck(),
                None,
                "Host".to_string(),
                None,
                4,
                MatchConfig::default(),
                Some(FormatConfig::commander()),
            )
            .expect("commander supports four seats");
        let db = lands_db();
        let sleeve = Some(engine::types::sleeve::SleeveRef::Pattern {
            pattern: engine::types::sleeve::SleevePattern::Slash,
            color: engine::types::sleeve::SleeveColor::from_rgb(0x763137),
        });
        let decorated_choice = {
            let mut data = name_deck("Forest", 1);
            data.sleeve = sleeve;
            DeckChoice::DeckList(Box::new(data))
        };
        // The removed seat must itself be an AI: the reducer only reports a
        // seat in `removed_ai` when it was one, and that list is the input to
        // the cleanup pass that renumbering can put out of step. Removing a
        // waiting seat here would leave that pass untaken and the row would
        // hold with the arrays misaligned.
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(1, list_choice("Mountain", 1)),
        );
        let DeckChoice::DeckList(human_deck) = &decorated_choice else {
            unreachable!()
        };
        join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), human_deck).unwrap(),
            Some(decorated_choice.clone()),
            "Guest".to_owned(),
        )
        .unwrap();
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(3, list_choice("Mountain", 1)),
        );

        run_seat_mutation(&mut mgr, &code, &db, SeatMutation::Remove { seat_index: 1 });

        let session = mgr.try_session(&code).unwrap();
        // Each survivor keeps its OWN pairing, not a neighbour's.
        for (seat, name) in [(1usize, "Forest"), (2usize, "Mountain")] {
            assert_eq!(
                session.deck_choices[seat],
                Some(if seat == 1 {
                    decorated_choice.clone()
                } else {
                    list_choice(name, 1)
                }),
                "seat {seat} choice"
            );
            assert_eq!(
                main_deck_names(session.decks[seat].as_ref().expect("seat has a deck")),
                vec![name.to_string()],
                "seat {seat} resolved deck"
            );
            assert_eq!(
                session.decks[seat].as_ref().unwrap().sleeve,
                if seat == 1 { sleeve } else { None }
            );
        }
    }

    #[test]
    fn turning_an_ai_seat_back_into_a_waiting_seat_clears_both_arrays() {
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let db = lands_db();
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(1, list_choice("Forest", 1)),
        );
        // Reach guard: the seat really held a deck before the transition.
        assert!(mgr.try_session(&code).unwrap().decks[1].is_some());

        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            SeatMutation::SetKind {
                seat_index: 1,
                expected_kind: None,
                kind: SeatKind::WaitingHuman,
            },
        );

        let session = mgr.try_session(&code).unwrap();
        assert!(session.decks[1].is_none());
        assert!(session.deck_choices[1].is_none());
    }

    #[test]
    fn a_human_seats_choice_is_recorded_but_never_reaches_the_wire() {
        let db = lands_db();
        let data = name_deck("Forest", 8);
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(data.clone()))),
            "Guest".to_string(),
        )
        .expect("seat 1 is open");

        let session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.deck_choices[1],
            Some(DeckChoice::DeckList(Box::new(data)))
        );
        // The human variants carry no deck field, so the recorded list is
        // structurally unable to reach a slot broadcast.
        assert_eq!(session.player_slot_info()[1].kind, SeatKind::JoinedHuman);
    }

    #[test]
    fn a_human_seats_recorded_choice_re_resolves_to_its_payload() {
        let db = lands_db();
        let data = name_deck("Forest", 8);
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(data))),
            "Guest".to_string(),
        )
        .unwrap();

        let session = mgr.try_session(&code).unwrap();
        let Some(DeckChoice::DeckList(recorded)) = session.deck_choices[1].clone() else {
            panic!(
                "expected a recorded list, got {:?}",
                session.deck_choices[1]
            );
        };
        assert_eq!(
            main_deck_names(&crate::resolve_deck(&db, &ComboTable::default(), &recorded).unwrap(),),
            main_deck_names(session.decks[1].as_ref().unwrap())
        );
    }
    /// The pregame leg is the control: a `to_persisted` that dropped the field
    /// outright would satisfy the started leg on its own.
    #[test]
    fn a_started_sessions_snapshot_carries_no_deck_choices() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);
        assert!(mgr
            .try_session(&code)
            .unwrap()
            .to_persisted()
            .deck_choices
            .iter()
            .any(Option::is_some));

        let mut session = mgr.try_session(&code).unwrap();
        session.start_game(&db).expect("a fully decked room starts");
        assert!(session.to_persisted().deck_choices.is_empty());
    }

    #[test]
    fn starting_two_seat_room_rebinds_first_interaction_projection() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        // Chooser P1 discriminates: `GameState::new` binds `(P0, Single)` for its
        // pregame `Priority { player: P0 }`, so a missing post-start rebind
        // leaves a P0 slot.
        let (code, ()) = started_with_chooser(&mut mgr, PlayerId(1), |mgr| {
            let code = seat_room_in(mgr, &db, &data);
            mgr.try_session(&code)
                .unwrap()
                .start_game(&db)
                .expect("a fully decked room starts");
            (code, ())
        });

        let session = mgr
            .session_exclusive(&code)
            .expect("a freshly seated room is still solely owned by the manager");
        // CR 103.1: the first interaction is the choice, bound to the chooser.
        assert_eq!(session.state.active_interaction_slots.len(), 1);
        let slot = &session.state.active_interaction_slots[0];
        assert_eq!(slot.semantic_owner, 1);
        assert_eq!(slot.slot_kind, InteractionSlotKind::Single);
        let chooser_view = derive_viewer_interaction(
            &session.state,
            &filter_state_for_player(&session.state, PlayerId(1)),
            PlayerId(1),
        );
        assert!(chooser_view.can_submit);
        assert!(!chooser_view.opportunities.is_empty());
        let other_view = derive_viewer_interaction(
            &session.state,
            &filter_state_for_player(&session.state, PlayerId(0)),
            PlayerId(0),
        );
        assert!(!other_view.can_submit);

        let chooser_token = session.player_tokens[1].clone();
        session
            .handle_action(
                &chooser_token,
                GameAction::ChooseStartingPlayer {
                    player: PlayerId(1),
                },
            )
            .expect("the chooser elects to play first");
        assert_eq!(session.state.active_interaction_slots.len(), 2);
        for player in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_player(&session.state, player);
            let projection = derive_viewer_interaction(&session.state, &filtered, player);
            assert!(projection.can_submit);
            assert_eq!(projection.opportunities.len(), 1);
        }
    }

    #[test]
    fn seat_ai_records_the_choice_it_was_given() {
        let db = lands_db();
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(make_deck(), None);
        let data = name_deck("Mountain", 3);

        mgr.try_session(&code).unwrap().seat_ai(AiSeatSetup {
            seat_index: 1,
            difficulty: AiDifficulty::Hard,
            choice: DeckChoice::DeckList(Box::new(data.clone())),
            resolved: crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
        });

        assert_eq!(
            mgr.try_session(&code).unwrap().player_slot_info()[1].kind,
            SeatKind::Ai {
                difficulty: AiDifficulty::Hard,
                deck: DeckChoice::DeckList(Box::new(data)),
            }
        );
    }

    #[test]
    fn create_game_with_ai_records_the_host_choice_it_was_given() {
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut mgr = SessionManager::new();
        let asked_for = DeckChoice::Named("Sworn to Darkness".to_string());

        let (code, _token) = mgr
            .create_game_with_ai(
                make_deck(),
                asked_for.clone(),
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config");

        assert_eq!(
            mgr.try_session(&code).unwrap().deck_choices[0],
            Some(asked_for)
        );
    }

    fn create_requesting(
        mgr: &mut SessionManager,
        requested_code: Option<&str>,
    ) -> Result<(String, String), CreateGameError> {
        mgr.create_game_n_players_with_code(
            make_deck(),
            None,
            "Host".to_string(),
            None,
            2,
            MatchConfig::default(),
            None,
            requested_code.map(str::to_string),
        )
    }

    #[test]
    fn a_requested_code_is_claimed() {
        let mut mgr = SessionManager::new();

        let (code, _token) = create_requesting(&mut mgr, Some("BOTAB1")).expect("free code");

        assert_eq!(code, "BOTAB1");
        assert!(mgr.contains_game("BOTAB1"));
    }

    #[test]
    fn a_requested_code_held_by_a_live_session_is_code_in_use() {
        let mut mgr = SessionManager::new();
        let (_, first_token) = create_requesting(&mut mgr, Some("BOTAB1")).expect("free code");

        let refused = create_requesting(&mut mgr, Some("BOTAB1"));

        assert_eq!(
            refused,
            Err(CreateGameError::CodeInUse {
                game_code: "BOTAB1".to_string()
            })
        );
        assert_eq!(mgr.game_count(), 1);
        assert_eq!(mgr.game_for_token(&first_token), Some("BOTAB1"));
    }

    #[test]
    fn no_requested_code_mints_one() {
        let mut mgr = SessionManager::new();

        let (code, _token) = create_requesting(&mut mgr, None).expect("minted");

        assert_eq!(code.len(), 6);
        assert!(code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    }

    #[test]
    fn an_ai_create_claims_and_collides_on_a_requested_code() {
        let db = Arc::new(engine::database::CardDatabase::default());
        let mut mgr = SessionManager::new();
        let create = |mgr: &mut SessionManager| {
            mgr.create_game_with_ai_with_booster_pack_pool(
                make_deck(),
                DeckChoice::DeckList(Box::default()),
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                None,
                Some("BOTAI1".to_string()),
                &db,
            )
        };

        let (code, _token) = create(&mut mgr).expect("free code");
        assert_eq!(code, "BOTAI1");

        assert_eq!(
            create(&mut mgr),
            Err(CreateGameError::CodeInUse {
                game_code: "BOTAI1".to_string()
            })
        );
        assert_eq!(mgr.game_count(), 1);
    }

    #[test]
    fn create_game_error_maps_onto_the_wire_error() {
        match ServerMessage::from(CreateGameError::CodeInUse {
            game_code: "BOTAB1".to_string(),
        }) {
            ServerMessage::Error { message, code } => {
                assert_eq!(code, Some(ServerErrorCode::CodeInUse));
                assert_eq!(message, code_in_use_message("BOTAB1"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
        match ServerMessage::from(CreateGameError::Rejected("x".to_string())) {
            ServerMessage::Error { message, code } => {
                assert_eq!(message, "x");
                assert_eq!(code, None);
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    // ── Restore ────────────────────────────────────────────────────────────

    /// A two-seat room in `mgr` with only the host seated, its deck recorded
    /// the way the create path records it.
    fn host_room_in(
        mgr: &mut SessionManager,
        db: &CardDatabase,
        data: &crate::starter_decks::DeckData,
    ) -> String {
        let (code, _token) = mgr
            .create_game_n_players(
                crate::resolve_deck(db, &ComboTable::default(), data).unwrap(),
                Some(DeckChoice::DeckList(Box::new(data.clone()))),
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                None,
            )
            .unwrap();
        code
    }

    /// `host_room_in` with the second seat joined, both decks re-resolvable.
    fn seat_room_in(
        mgr: &mut SessionManager,
        db: &CardDatabase,
        data: &crate::starter_decks::DeckData,
    ) -> String {
        let code = host_room_in(mgr, db, data);
        join_game_with_name(
            mgr,
            &code,
            crate::resolve_deck(db, &ComboTable::default(), data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(data.clone()))),
            "Guest".to_string(),
        )
        .unwrap();
        code
    }

    /// A two-seat room with only the host seated, its deck recorded the way
    /// the create path records it.
    fn hosted_room(
        db: &CardDatabase,
        data: &crate::starter_decks::DeckData,
    ) -> (SessionManager, String) {
        let mut mgr = SessionManager::new();
        let code = host_room_in(&mut mgr, db, data);
        (mgr, code)
    }

    /// `hosted_room` with the second seat joined, both decks re-resolvable.
    fn seated_room(
        db: &CardDatabase,
        data: &crate::starter_decks::DeckData,
    ) -> (SessionManager, String) {
        let mut mgr = SessionManager::new();
        let code = seat_room_in(&mut mgr, db, data);
        (mgr, code)
    }

    #[test]
    fn ai_sleeve_survives_install_start_and_restore() {
        use engine::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};

        // Both are explicit wire lists: one pinned to a saved deck, and one
        // produced by a catalog draw, which omits the sleeve at submission.
        for sleeve in [
            Some(SleeveRef::Pattern {
                pattern: SleevePattern::Slash,
                color: SleeveColor::from_rgb(0x763137),
            }),
            None,
        ] {
            assert_ai_sleeve_across_session_lifecycle(sleeve);
        }
    }

    fn assert_ai_sleeve_across_session_lifecycle(
        bot_sleeve: Option<engine::types::sleeve::SleeveRef>,
    ) {
        use crate::protocol::ClientMessage;
        use engine::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};
        use serde_json::json;

        let db = lands_db();
        let human_sleeve = Some(SleeveRef::Pattern {
            pattern: SleevePattern::Panel,
            color: SleeveColor::from_rgb(0x171e2a),
        });
        let mut bot_deck = json!({"main_deck": vec!["Mountain"; 60]});
        if let Some(sleeve) = bot_sleeve {
            bot_deck["sleeve"] = json!(sleeve);
        }
        let frame: ClientMessage = serde_json::from_value(json!({
            "type": "CreateGameWithSettings",
            "data": {
                "deck": {"main_deck": vec!["Forest"; 60], "sleeve": human_sleeve},
                "display_name": "Host",
                "public": false,
                "ai_seats": [{
                    "seatIndex": 1, "difficulty": "Easy",
                    "deck": {"type": "DeckList", "data": bot_deck}
                }]
            }
        }))
        .unwrap();
        let ClientMessage::CreateGameWithSettings { deck, ai_seats, .. } = frame else {
            unreachable!()
        };
        let choice = ai_seats[0].deck.clone().unwrap();
        let DeckChoice::DeckList(bot) = &choice else {
            unreachable!()
        };
        assert_eq!(bot.sleeve, bot_sleeve);

        for hosting in [HostingMode::Shared, HostingMode::SingleUser] {
            let mut manager = match hosting {
                HostingMode::Shared => SessionManager::new(),
                HostingMode::SingleUser => SessionManager::single_user(Duration::from_secs(60)),
            };
            let code = host_room_in(&mut manager, &db, &deck);
            let pending = if hosting == HostingMode::Shared {
                let mut session = manager.try_session(&code).unwrap();
                session.seat_ai(AiSeatSetup {
                    seat_index: 1,
                    difficulty: AiDifficulty::Easy,
                    choice: choice.clone(),
                    resolved: crate::resolve_deck(&db, &ComboTable::default(), bot).unwrap(),
                });
                assert_eq!(session.decks[1].as_ref().unwrap().sleeve, bot_sleeve);
                round_trip_through_disk(&session, &db)
            } else {
                run_seat_mutation(&mut manager, &code, &db, seat_ai_at(1, choice.clone()));
                let session = manager.try_session(&code).unwrap();
                assert_eq!(session.decks[1].as_ref().unwrap().sleeve, bot_sleeve);
                round_trip_through_disk(&session, &db)
            };
            manager
                .restore_session(pending)
                .expect("restore pending session");
            let mut pending = manager.try_session(&code).unwrap();
            assert_eq!(pending.hosting(), hosting);
            assert_eq!(pending.decks[0].as_ref().unwrap().sleeve, human_sleeve);
            assert_eq!(pending.decks[1].as_ref().unwrap().sleeve, bot_sleeve);
            pending.start_game(&db).unwrap();
            let restored = round_trip_through_disk(&pending, &db);
            for session in [&*pending, &restored] {
                let viewer = filter_state_for_player(&session.state, PlayerId(0));
                assert_eq!(*viewer.players[0].sleeve.get(), human_sleeve);
                assert_eq!(*viewer.players[1].sleeve.get(), bot_sleeve);
            }
        }
    }

    #[test]
    fn native_guest_sleeve_admission_projects_on_start_and_reconnect() {
        use crate::protocol::ClientMessage;
        use serde_json::{json, Value};

        let db = lands_db();
        for (sleeve, expected_design) in [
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
            let mut manager = SessionManager::single_user(Duration::from_secs(60));
            let code = host_room_in(&mut manager, &db, &name_deck("Forest", 60));
            let mut deck = json!({"main_deck": vec!["Mountain"; 60]});
            if let Some(sleeve) = sleeve {
                deck["sleeve"] = sleeve;
            }
            // Native P2P guests attach through the same Full JoinGameWithPassword decoder and
            // session methods as other WebSocket clients.
            let message = serde_json::from_value::<ClientMessage>(json!({
                "type": "JoinGameWithPassword",
                "data": {"game_code": code, "deck": deck, "display_name": "Guest"}
            }));
            let ClientMessage::JoinGameWithPassword {
                game_code,
                deck,
                display_name,
                ..
            } = message.unwrap()
            else {
                unreachable!()
            };
            let (guest_token, _) = join_game_with_name(
                &mut manager,
                &game_code,
                crate::resolve_deck(&db, &ComboTable::default(), &deck).unwrap(),
                Some(DeckChoice::DeckList(Box::new(deck))),
                display_name,
            )
            .unwrap();

            let assert_projection = |view: &GameState| {
                let wire = serde_json::to_value(view).unwrap();
                assert_eq!(
                    wire["players"][1]["sleeve"]["pattern"].as_str(),
                    expected_design
                );
                let object = view.players[1].hand.front().expect("opening hand");
                assert_eq!(
                    wire["card_back_seats"][object.0.to_string()],
                    expected_design.map_or(Value::Null, |_| json!(1))
                );
            };
            {
                let mut session = manager.try_session(&code).unwrap();
                session.start_game(&db).unwrap();
                let setup = filter_state_for_player(&session.state, PlayerId(1));
                let setup = serde_json::to_value(setup).unwrap();
                assert_eq!(
                    setup["players"][1]["sleeve"]["pattern"].as_str(),
                    expected_design
                );
                let WaitingFor::ChooseStartingPlayer { player, .. } = session.state.waiting_for
                else {
                    panic!("expected starting-player choice");
                };
                let token = session.player_tokens[usize::from(player.0)].clone();
                session
                    .handle_action(
                        &token,
                        GameAction::ChooseStartingPlayer {
                            player: PlayerId(0),
                        },
                    )
                    .unwrap();
                assert_projection(&filter_state_for_player(&session.state, PlayerId(0)));
                assert_projection(&filter_state_for_player(&session.state, PlayerId(1)));
            }
            handle_disconnect(&mut manager, &code, PlayerId(1));
            assert_projection(&handle_reconnect(&mut manager, &code, &guest_token).unwrap());
        }
    }

    #[test]
    fn ws_create_and_join_sleeves_survive_pending_and_started_restore() {
        use crate::protocol::ClientMessage;
        use engine::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};
        use serde_json::json;

        let db = lands_db();
        for (design, expected) in [
            (
                Some("Panel"),
                Some(SleeveRef::Pattern {
                    pattern: SleevePattern::Panel,
                    color: SleeveColor::from_rgb(0x171e2a),
                }),
            ),
            (None, None),
            (Some("Future"), None),
        ] {
            let mut data = json!({"main_deck": vec!["Forest"; 60]});
            if let Some(design) = design {
                data["sleeve"] = json!({"type": "Pattern", "pattern": design, "color": "#171e2a"});
            }
            let host: ClientMessage = serde_json::from_value(json!({
                "type": "CreateGame", "data": {"deck": data}
            }))
            .unwrap();
            let ClientMessage::CreateGame { deck } = host else {
                unreachable!()
            };
            let (mut manager, code) = hosted_room(&db, &deck);
            let guest: ClientMessage = serde_json::from_value(json!({
                "type": "JoinGame", "data": {"game_code": code, "deck": data}
            }))
            .unwrap();
            let ClientMessage::JoinGame { game_code, deck } = guest else {
                unreachable!()
            };
            join_game_with_name(
                &mut manager,
                &game_code,
                crate::resolve_deck(&db, &ComboTable::default(), &deck).unwrap(),
                Some(DeckChoice::DeckList(Box::new(deck))),
                "Guest".to_owned(),
            )
            .unwrap();

            let mut pending = round_trip_through_disk(&manager.try_session(&code).unwrap(), &db);
            pending.start_game(&db).unwrap();
            let restored = round_trip_through_disk(&pending, &db);
            for session in [&pending, &restored] {
                assert_eq!(*session.state.players[0].sleeve.get(), expected);
                assert_eq!(*session.state.players[1].sleeve.get(), expected);
                let viewer = filter_state_for_player(&session.state, PlayerId(0));
                assert_eq!(*viewer.players[1].sleeve.get(), expected);
            }
        }
    }

    /// CR 103.1: `GameSession::start_game` rolls the contest on an OS-random seed
    /// (`rebuild_pregame_state`), so a test that needs a particular chooser starts
    /// fresh sessions until one waits on that seat. A two-seat contest names each
    /// seat with probability at least (1 − 20⁻¹⁶)/2, so 64 attempts all miss with
    /// probability at most ((1 + 20⁻¹⁶)/2)⁶⁴ ≈ 2⁻⁶⁴. Every session not kept is removed.
    fn started_with_chooser<T>(
        mgr: &mut SessionManager,
        chooser: PlayerId,
        mut start: impl FnMut(&mut SessionManager) -> (String, T),
    ) -> (String, T) {
        for _ in 0..64 {
            let (code, kept) = start(mgr);
            let found = matches!(
                mgr.try_session(&code).unwrap().state.waiting_for,
                WaitingFor::ChooseStartingPlayer { player, .. } if player == chooser
            );
            if found {
                return (code, kept);
            }
            mgr.remove_game(&code);
        }
        panic!("64 fresh sessions never made {chooser:?} the chooser");
    }

    /// CR 103.1: a server game reaches the choice, and its answer starts the
    /// game, for a human chooser and for an AI chooser.
    #[test]
    fn server_game_one_waits_for_the_chooser() {
        // (a) Two humans: the chooser names the other seat.
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        let code = seat_room_in(&mut mgr, &db, &data);
        let mut session = mgr.try_session(&code).unwrap();
        session.start_game(&db).expect("a fully decked room starts");
        let WaitingFor::ChooseStartingPlayer {
            player: chooser, ..
        } = session.state.waiting_for
        else {
            panic!("the start rests at the CR 103.1 choice");
        };
        assert!(
            matches!(
                session.start_events.as_slice(),
                [GameEvent::StartingPlayerContest { .. }]
            ),
            "the start batch is the contest alone: {:?}",
            session.start_events
        );
        let other = PlayerId(1 - chooser.0);
        let chooser_token = session.player_tokens[usize::from(chooser.0)].clone();
        let other_token = session.player_tokens[usize::from(other.0)].clone();

        assert!(
            session
                .handle_action(
                    &other_token,
                    GameAction::ChooseStartingPlayer { player: other },
                )
                .is_err(),
            "only the chooser may answer"
        );
        assert!(
            matches!(
                session.state.waiting_for,
                WaitingFor::ChooseStartingPlayer { player, .. } if player == chooser
            ),
            "the refused answer leaves the prompt in place"
        );

        session
            .handle_action(
                &chooser_token,
                GameAction::ChooseStartingPlayer { player: other },
            )
            .expect("the chooser names the other seat");
        assert_eq!(session.state.current_starting_player, other);
        assert!(matches!(
            session.state.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        drop(session);

        // (b) An AI chooser answers through the session's AI driver.
        let db = Arc::new(CardDatabase::default());
        let mut mgr = SessionManager::new();
        let (code, _token) = started_with_chooser(&mut mgr, PlayerId(1), |mgr| {
            mgr.create_game_with_ai(
                make_deck(),
                DeckChoice::Random,
                "Host".to_string(),
                None,
                MatchConfig::default(),
                vec![ai_setup(1, AiDifficulty::Easy, make_deck())],
                Vec::new().into(),
                None,
                &db,
            )
            .expect("supported format config")
        });
        let mut session = mgr.try_session(&code).unwrap();
        session.run_ai();
        assert_eq!(session.state.turn_number, 1);
        assert_eq!(session.state.current_starting_player, PlayerId(1));
        assert!(!matches!(
            session.state.waiting_for,
            WaitingFor::ChooseStartingPlayer { .. }
        ));
    }

    /// Single-user hosting offers game one's opening rewind boundary once the
    /// CR 103.1 choice starts turn 1, as game two's `ChoosePlayDraw` does, and
    /// the chooser's answer is an action-ring takeback point.
    #[test]
    fn game_one_opening_boundary_is_offered_after_the_choice() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        let code = seat_room_in(&mut mgr, &db, &data);
        let mut session = mgr.try_session(&code).unwrap();
        session.start_game(&db).expect("a fully decked room starts");
        session.set_hosting(HostingMode::SingleUser);
        let WaitingFor::ChooseStartingPlayer {
            player: chooser, ..
        } = session.state.waiting_for
        else {
            panic!("the start rests at the CR 103.1 choice");
        };
        let starter = PlayerId(1 - chooser.0);
        assert!(session.rewind_options().is_empty());
        assert_eq!(session.takeback.history().len(), 0);

        let chooser_token = session.player_tokens[usize::from(chooser.0)].clone();
        session
            .handle_action(
                &chooser_token,
                GameAction::ChooseStartingPlayer { player: starter },
            )
            .expect("the chooser names the other seat");

        assert_eq!(
            session.rewind_options(),
            vec![RewindOption {
                turn_number: 1,
                active_player: starter,
            }]
        );
        let history: Vec<_> = session.takeback.history().collect();
        assert_eq!(history.len(), 1, "the answer is one takeback point");
        let (actor, point) = history[0];
        assert_eq!(actor, chooser);
        assert!(matches!(
            point.waiting_for,
            WaitingFor::ChooseStartingPlayer { .. }
        ));
        assert_eq!(point.turn_number, 0);
    }

    fn install_ai_seat(
        mgr: &mut SessionManager,
        code: &str,
        db: &CardDatabase,
        difficulty: AiDifficulty,
        choice: DeckChoice,
        data: &crate::starter_decks::DeckData,
    ) {
        mgr.try_session(code).unwrap().seat_ai(AiSeatSetup {
            seat_index: 1,
            difficulty,
            choice,
            resolved: crate::resolve_deck(db, &ComboTable::default(), data).unwrap(),
        });
    }

    #[test]
    fn horde_start_rejects_each_supplementary_registration_on_the_supplied_seat() {
        let db = Arc::new(CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap());
        let mut survivor = name_deck("Plains", 99);
        survivor.commander.push("Isamaru, Hound of Konda".into());
        let (mut mgr, code) = hosted_room(&db, &survivor);
        mgr.try_session(&code).unwrap().state.format_config =
            FormatConfig::horde(ChallengeDeck::SauronHorde.default_ruleset());

        for registration in [
            crate::starter_decks::DeckData {
                attraction_deck: vec!["Clown Extruder".into()],
                ..Default::default()
            },
            crate::starter_decks::DeckData {
                contraption_deck: vec!["Hard Hat Area".into()],
                ..Default::default()
            },
            crate::starter_decks::DeckData {
                sticker_sheets: vec!["Playable Delusionary Hydra".into()],
                ..Default::default()
            },
        ] {
            install_ai_seat(
                &mut mgr,
                &code,
                &db,
                AiDifficulty::Easy,
                DeckChoice::DeckList(Box::new(registration.clone())),
                &registration,
            );
            let mut session = mgr.try_session(&code).unwrap();
            let revision = session.state_revision;
            assert!(matches!(
                session.start_game(&db),
                Err(StartGameError::InvalidSupplementaryDeck { seat_index: 1, reasons })
                    if reasons[0].starts_with("Horde challenge seats")
            ));
            assert_eq!(session.state_revision, revision);
            assert!(!session.game_started);
        }
        let empty = crate::starter_decks::DeckData::default();
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::DeckList(Box::new(empty.clone())),
            &empty,
        );
        let mut session = mgr.try_session(&code).unwrap();
        session.decks[0].as_mut().unwrap().sticker_sheets =
            vec!["Playable Delusionary Hydra".into()];
        assert!(matches!(
            session.start_game(&db),
            Err(StartGameError::InvalidSupplementaryDeck { seat_index: 0, reasons })
                if reasons[0].contains("at least 10")
        ));
        session.decks[0].as_mut().unwrap().sticker_sheets.clear();
        session.start_game(&db).expect("empty Horde seat starts");
        assert!(session.game_started);
        assert!(session.state.seats_with_empty_library().is_empty());
    }

    #[test]
    fn supplementary_gate_at_start_uses_the_changed_ai_seats_resolved_counts_and_custom_bans() {
        let names = [
            "Balloon Stand",
            "Bounce Chamber",
            "Bumper Cars",
            "Clown Extruder",
            "Concession Stand",
            "Costume Shop",
            "Drop Tower",
            "Ferris Wheel",
            "Foam Weapons Kiosk",
            "Fortune Teller",
        ];
        let mut rows = serde_json::Map::new();
        let forest = make_deck().main_deck[0].card.clone();
        rows.insert("forest".into(), serde_json::to_value(forest).unwrap());
        for name in names {
            let mut card = CardFace {
                name: name.into(),
                ..Default::default()
            };
            card.card_type.core_types = vec![engine::types::card_type::CoreType::Artifact];
            card.card_type.subtypes = vec!["Attraction".into()];
            rows.insert(name.to_lowercase(), serde_json::to_value(card).unwrap());
        }
        let db = Arc::new(
            CardDatabase::from_json_str(&serde_json::Value::Object(rows).to_string()).unwrap(),
        );
        let host = name_deck("Forest", 40);
        let (mut mgr, code) = hosted_room(&db, &host);
        let mut ai = host.clone();
        ai.attraction_deck = names.iter().map(|name| name.to_string()).collect();
        ai.attraction_deck.push(names[0].into());
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::DeckList(Box::new(ai.clone())),
            &ai,
        );
        let mut rules = engine::types::custom_format::CustomFormatDef::from_lobby_config(
            "Registered pool".into(),
            &FormatConfig::standard(),
        )
        .unwrap()
        .rules;
        rules.legality.banned.push("Clown Extruder".into());
        let mut session = mgr.try_session(&code).unwrap();
        session.state.format_config = FormatConfig::for_custom_rules(&rules);
        let revision = session.state_revision;
        assert_eq!(
            session.decks[1].as_ref().unwrap().attraction_deck[0].count,
            2
        );
        let Err(StartGameError::InvalidSupplementaryDeck {
            seat_index: 1,
            reasons,
        }) = session.start_game(&db)
        else {
            panic!("AI registration must be refused")
        };
        assert!(reasons
            .iter()
            .any(|reason| reason.contains("Attraction deck: duplicate card Balloon Stand")));
        assert!(reasons
            .iter()
            .any(|reason| reason.contains("Attraction deck: Clown Extruder is not legal")));
        assert_eq!(session.state_revision, revision);
        assert!(!session.game_started);
        drop(session);
        ai.attraction_deck.pop();
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::DeckList(Box::new(ai.clone())),
            &ai,
        );
        let mut session = mgr.try_session(&code).unwrap();
        let Err(StartGameError::InvalidSupplementaryDeck {
            seat_index: 1,
            reasons,
        }) = session.start_game(&db)
        else {
            panic!("the custom ban still applies at a legal count")
        };
        assert_eq!(reasons.len(), 1);
        assert!(reasons[0].contains("Attraction deck: Clown Extruder is not legal"));
        rules.legality.banned.clear();
        session.state.format_config = FormatConfig::for_custom_rules(&rules);
        session
            .start_game(&db)
            .expect("legacy admission checks only the supplied registration");
        assert!(session.game_started);
    }

    #[test]
    fn a_restored_room_keeps_every_seats_deck_and_deals_real_libraries() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);

        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert!(restored.decks.iter().all(Option::is_some), "restored decks");
        restored.start_game(&db).expect("a restored room starts");
        for player in &restored.state.players {
            assert!(
                !player.library.is_empty(),
                "restored seat dealt an empty library"
            );
        }
    }

    #[test]
    fn a_started_session_restores_without_re_resolving_its_seat_decks() {
        // A started session reaches neither reader of `decks` again:
        // `start_game` has already run, and the renumbering that copies the
        // array is behind a reducer that refuses a started room. Rebuilding it
        // on restore is work nothing consults, and it can log a seat as empty
        // while the running game is perfectly healthy. The pregame half is the
        // control: without it a restore that resolved nothing at all would pass
        // this row.
        let db = lands_db();
        let data = name_deck("Forest", 40);

        let (mgr, code) = seated_room(&db, &data);
        mgr.try_session(&code)
            .unwrap()
            .start_game(&db)
            .expect("the room starts");
        let restored_started = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);
        assert!(
            restored_started.decks.iter().all(Option::is_none),
            "a started session re-resolved decks that nothing will read"
        );

        let (pregame_mgr, pregame_code) = seated_room(&db, &data);
        let restored_pregame =
            round_trip_through_disk(&pregame_mgr.try_session(&pregame_code).unwrap(), &db);
        assert!(
            restored_pregame.decks.iter().all(Option::is_some),
            "a pregame restore must still resolve every seat"
        );
    }

    /// The restore guard's live population is a snapshot written before
    /// `to_persisted` began emptying the field, which carries the started flag
    /// *and* every seat's choice. `to_persisted` can no longer produce that
    /// shape, so the row that discriminates the guard builds it directly.
    #[test]
    fn a_started_snapshot_that_still_carries_choices_restores_without_re_resolving() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);

        let mut persisted = mgr.try_session(&code).unwrap().to_persisted();
        // Reach guard: the pregame snapshot really carries the choices, so an
        // all-`None` restore below cannot come from an empty list.
        assert!(persisted.deck_choices.iter().any(Option::is_some));
        persisted.game_started = true;

        let restored = GameSession::from_persisted(persisted, &db, &ComboTable::default())
            .expect("the snapshot restores");
        assert!(
            restored.decks.iter().all(Option::is_none),
            "a started restore re-resolved decks that nothing will read"
        );
    }

    #[test]
    fn a_live_room_still_starts_and_deals_cards() {
        // The paired positive control for the refusal rows below, which a
        // guard that refused everything would satisfy vacuously.
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);

        let mut session = mgr.try_session(&code).unwrap();
        session.start_game(&db).expect("a live room starts");

        for player in &session.state.players {
            assert!(!player.library.is_empty());
        }
    }

    #[test]
    fn a_restored_cedh_table_still_starts() {
        let db = lands_db();
        let mut data = name_deck("Forest", 40);
        data.bracket_tier = Some(CommanderBracketTier::Cedh);
        let (mut mgr, code) = hosted_room(&db, &data);
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::CEDH,
            DeckChoice::DeckList(Box::new(data.clone())),
            &data,
        );

        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert_eq!(restored.start_game(&db), Ok(()));
    }

    #[test]
    fn a_restored_non_cedh_deck_under_a_cedh_seat_is_still_refused() {
        // Reach guard for the row above: the bracket gate really does run on
        // the restored path rather than being skipped.
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mut mgr, code) = hosted_room(&db, &data);
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::CEDH,
            DeckChoice::DeckList(Box::new(data.clone())),
            &data,
        );

        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert!(matches!(
            restored.start_game(&db),
            Err(StartGameError::Bracket(
                CedhBracketError::DeckNotCedh { .. }
            ))
        ));
    }

    /// A host table built from the JSON the client emits for a cEDH table: the
    /// host's `deck` and the AI seat's `DeckList` choice are independent
    /// payloads, each carrying `bracket_tier` only when its tier is `Some`.
    /// The AI payload also resolves the AI seat's deck. Returns the table's
    /// session room after seating the AI at `CEDH` difficulty.
    fn client_emitted_cedh_table(
        db: &CardDatabase,
        host_bracket_tier: Option<&str>,
        ai_bracket_tier: Option<&str>,
    ) -> (SessionManager, String) {
        let deck_json = |bracket_tier: Option<&str>| {
            let mut deck = serde_json::json!({
                "main_deck": vec!["Forest"; 40],
                "sideboard": [],
                "commander": [],
                "planar_deck": [],
                "scheme_deck": [],
            });
            if let Some(tier) = bracket_tier {
                deck["bracket_tier"] = serde_json::json!(tier);
            }
            deck
        };
        let host: crate::starter_decks::DeckData =
            serde_json::from_value(deck_json(host_bracket_tier))
                .expect("the client's host deck shape parses");
        let ai_deck = deck_json(ai_bracket_tier);
        let ai: crate::starter_decks::DeckData = serde_json::from_value(ai_deck.clone())
            .expect("the client's AI seat deck shape parses");
        let ai_choice: DeckChoice =
            serde_json::from_value(serde_json::json!({ "type": "DeckList", "data": ai_deck }))
                .expect("the client's AI seat choice shape parses");
        let (mut mgr, code) = hosted_room(db, &host);
        install_ai_seat(&mut mgr, &code, db, AiDifficulty::CEDH, ai_choice, &ai);
        (mgr, code)
    }

    #[test]
    fn a_client_emitted_cedh_table_passes_the_start_gate() {
        let db = lands_db();
        let (mgr, code) = client_emitted_cedh_table(&db, Some("cedh"), Some("cedh"));

        assert_eq!(mgr.try_session(&code).unwrap().start_game(&db), Ok(()));
    }

    #[test]
    fn a_client_emitted_host_deck_without_a_declared_tier_is_refused_at_cedh() {
        // Paired negative isolating the host payload: the pre-fix host deck
        // omitted `bracket_tier`, which deserializes to undeclared (`None`).
        let db = lands_db();
        let (mgr, code) = client_emitted_cedh_table(&db, None, Some("cedh"));

        assert!(matches!(
            mgr.try_session(&code).unwrap().start_game(&db),
            Err(StartGameError::Bracket(
                CedhBracketError::DeckNotCedh { .. }
            ))
        ));
    }

    #[test]
    fn a_client_emitted_ai_deck_without_a_declared_tier_is_refused_at_cedh() {
        // Paired negative isolating the AI seat payload, with the host deck
        // correctly declared.
        let db = lands_db();
        let (mgr, code) = client_emitted_cedh_table(&db, Some("cedh"), None);

        assert!(matches!(
            mgr.try_session(&code).unwrap().start_game(&db),
            Err(StartGameError::Bracket(
                CedhBracketError::DeckNotCedh { .. }
            ))
        ));
    }

    #[test]
    fn a_restored_ai_seat_keeps_its_deck_and_its_choice() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let ai_data = name_deck("Mountain", 40);
        let (mut mgr, code) = hosted_room(&db, &data);
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::DeckList(Box::new(ai_data.clone())),
            &ai_data,
        );

        let restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert_eq!(
            restored.player_slot_info()[1].kind,
            SeatKind::Ai {
                difficulty: AiDifficulty::Easy,
                deck: DeckChoice::DeckList(Box::new(ai_data)),
            }
        );
        assert!(restored.decks[1].is_some());
    }

    #[test]
    fn a_restored_named_seat_resolves_to_its_starter_deck_and_keeps_its_sleeve() {
        let mut starter = crate::starter_decks::find_starter_deck("Red Deck Wins")
            .expect("the starter table names this deck");
        starter.sleeve = Some(engine::types::sleeve::SleeveRef::Pattern {
            pattern: engine::types::sleeve::SleevePattern::Panel,
            color: engine::types::sleeve::SleeveColor::from_rgb(0x171e2a),
        });
        let mut names = starter.main_deck.clone();
        names.push("Forest".to_string());
        let db = db_with_names(&names);
        let mut mgr = SessionManager::new();
        let (code, _) = mgr
            .create_game_n_players(
                crate::resolve_deck(&db, &ComboTable::default(), &starter).unwrap(),
                Some(DeckChoice::Named("Red Deck Wins".to_string())),
                "Host".to_string(),
                None,
                2,
                MatchConfig::default(),
                None,
            )
            .unwrap();

        let restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        let restored_deck = restored.decks[0].as_ref().expect("named seat restored");
        assert_eq!(restored_deck.sleeve, starter.sleeve);
        assert_eq!(
            main_deck_names(restored_deck),
            main_deck_names(&crate::resolve_deck(&db, &ComboTable::default(), &starter).unwrap(),)
        );
    }

    #[test]
    fn a_restored_named_deck_this_build_dropped_leaves_its_seat_empty() {
        // The negative twin of the row above: same install, a name the
        // starter table does not carry.
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mut mgr, code) = hosted_room(&db, &data);
        // Reach guard: the miss is the table's, not a typo that any name
        // would produce.
        assert!(crate::starter_decks::find_starter_deck("Red Deck Wins").is_some());
        assert!(crate::starter_decks::find_starter_deck("Retired Precon").is_none());
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::Named("Retired Precon".to_string()),
            &data,
        );

        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert!(restored.decks[1].is_none());
        assert_eq!(
            restored.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 1 })
        );
    }

    #[test]
    fn a_restored_deck_whose_cards_are_gone_leaves_its_seat_empty() {
        // The restore loop's own re-resolution `Err` arm — distinct from
        // `apply_seat_delta`'s, which the live-path row below drives.
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = hosted_room(&db, &data);

        // Same snapshot, restored against a build whose database no longer
        // carries the recorded names.
        let mut restored = round_trip_through_disk(
            &mgr.try_session(&code).unwrap(),
            &Arc::new(CardDatabase::default()),
        );

        assert!(restored.decks[0].is_none());
        assert_eq!(
            restored.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 0 })
        );
        // Paired positive control: the same snapshot against the database it
        // was recorded on restores the seat, so the row above measures the
        // missing cards and not a broken round trip.
        let intact = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);
        assert!(intact.decks[0].is_some());
    }

    #[test]
    fn a_restored_random_choice_invents_no_deck_and_the_guard_refuses() {
        // Not `lands_db`: a re-draw there would fail to resolve anyway, and
        // the row would pass without measuring the refusal to re-draw.
        let db = every_starter_db();
        let data = name_deck("Forest", 40);
        let (mut mgr, code) = hosted_room(&db, &data);
        install_ai_seat(
            &mut mgr,
            &code,
            &db,
            AiDifficulty::Easy,
            DeckChoice::Random,
            &data,
        );

        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);

        assert!(
            restored.decks[1].is_none(),
            "re-drawing would hand the seat a different deck"
        );
        assert_eq!(
            restored.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 1 })
        );
    }

    #[test]
    fn a_legacy_snapshot_without_deck_choices_still_loads() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);
        let mut json: serde_json::Value =
            serde_json::to_value(mgr.try_session(&code).unwrap().to_persisted()).unwrap();
        // Reach guard: the key really was there to remove.
        assert!(json.get("deck_choices").is_some());
        json.as_object_mut().unwrap().remove("deck_choices");

        let persisted: crate::persist::PersistedSession =
            serde_json::from_value(json).expect("a pre-field snapshot still decodes");
        let restored = GameSession::from_persisted(persisted, &db, &ComboTable::default()).unwrap();

        assert!(restored.decks.iter().all(Option::is_none));
        assert_eq!(restored.deck_choices.len(), restored.player_count as usize);
    }

    #[test]
    fn the_start_guard_refuses_instead_of_dealing_empty_libraries() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);
        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);
        restored.clear_seat_deck(0);

        let result = restored.start_game(&db);

        assert_eq!(
            result,
            Err(StartGameError::SeatDeckMissing { seat_index: 0 })
        );
        assert!(!restored.game_started);
        assert!(restored.state.players.iter().all(|p| p.library.is_empty()));
    }

    /// The reducer flags the seat state as started the moment it accepts a
    /// `Start`, and the host's start path applies that delta before calling
    /// `start_game`. Committing the flag there would leave a room the guard
    /// refuses flagged as started, which the reducer then refuses to edit.
    #[test]
    fn a_start_the_guard_refuses_leaves_the_room_editable() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mut mgr, code) = seated_room(&db, &data);
        mgr.try_session(&code).unwrap().clear_seat_deck(1);

        let delta = run_seat_mutation(&mut mgr, &code, &db, SeatMutation::Start);
        assert!(
            delta.now_started,
            "the reducer accepts Start on a full room"
        );
        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(
            session.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 1 })
        );
        assert!(
            !session.game_started,
            "a refused start must not flag the room"
        );
        drop(session);

        // Repairing the named seat and starting is the control: a flag that is
        // never set at all would satisfy the assertion above on its own.
        run_seat_mutation(
            &mut mgr,
            &code,
            &db,
            seat_ai_at(1, list_choice("Forest", 40)),
        );
        let mut session = mgr.try_session(&code).unwrap();
        assert_eq!(session.start_game(&db), Ok(()));
        assert!(session.game_started);
    }

    /// The provenance parameter on `create_game` is load-bearing. A seat filled
    /// through it with `None` holds a deck for as long as the process lives and
    /// holds nothing after a restart, because `from_persisted` rebuilds `decks`
    /// from `deck_choices` alone. Seat 0 is `SeatImmutable`, so no later reseat
    /// can repair it and the room never starts again.
    #[test]
    fn a_host_seat_created_without_provenance_is_refused_after_a_restart() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let mut mgr = SessionManager::new();
        let (code, _token) = mgr.create_game(
            crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
            None,
        );
        join_game_with_name(
            &mut mgr,
            &code,
            crate::resolve_deck(&db, &ComboTable::default(), &data).unwrap(),
            Some(DeckChoice::DeckList(Box::new(data.clone()))),
            "Guest".to_string(),
        )
        .unwrap();

        let live = mgr.try_session(&code).unwrap();
        // Both seats hold a deck right now and only seat 0 lacks the
        // provenance to rebuild it, so the refusal below is that loss and not
        // an empty create.
        assert!(live.decks.iter().all(Option::is_some));
        assert!(live.deck_choices[0].is_none());
        assert!(live.deck_choices[1].is_some());

        let mut restored = round_trip_through_disk(&live, &db);

        assert!(restored.decks[0].is_none());
        assert!(restored.decks[1].is_some());
        assert_eq!(
            restored.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 0 })
        );
    }

    #[test]
    fn a_faulted_session_is_still_a_no_op_even_with_a_missing_seat_deck() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mgr, code) = seated_room(&db, &data);
        let mut restored = round_trip_through_disk(&mgr.try_session(&code).unwrap(), &db);
        restored.clear_seat_deck(0);
        restored.ai_driver_fault = Some(AiDriverFault {
            id: 1,
            after_state_revision: restored.state_revision,
            cause: AiDriverFailure::ActionSafetyCapReached { limit: 1 },
        });

        // The fault is terminal and dominant: what the two start arms
        // broadcast for a faulted room must not change.
        assert_eq!(restored.start_game(&db), Ok(()));
    }

    #[test]
    fn an_ai_deck_that_fails_re_resolution_refuses_to_start() {
        let db = lands_db();
        let data = name_deck("Forest", 40);
        let (mut mgr, code) = hosted_room(&db, &data);
        // A database that no longer holds the AI seat's card drives
        // `apply_seat_delta`'s resolution `Err` arm.
        let empty_db = CardDatabase::default();
        run_seat_mutation(
            &mut mgr,
            &code,
            &empty_db,
            seat_ai_at(1, list_choice("Mountain", 1)),
        );

        let mut session = mgr.try_session(&code).unwrap();

        assert!(session.decks[1].is_none());
        assert_eq!(
            session.start_game(&db),
            Err(StartGameError::SeatDeckMissing { seat_index: 1 })
        );
    }

    #[test]
    fn the_bracket_message_is_unchanged_and_is_not_reused() {
        let bracket = StartGameError::Bracket(CedhBracketError::DeckNotCedh {
            seat_index: 0,
            actual_tier: Some(CommanderBracketTier::Core),
        });
        let inner = CedhBracketError::DeckNotCedh {
            seat_index: 0,
            actual_tier: Some(CommanderBracketTier::Core),
        };

        let rendered = bracket.to_string();
        assert!(
            rendered.starts_with("Cannot start cEDH game: "),
            "{rendered}"
        );
        assert!(rendered.contains(&inner.to_string()), "{rendered}");
        assert!(
            !StartGameError::SeatDeckMissing { seat_index: 1 }
                .to_string()
                .contains("cEDH"),
            "a missing deck must not be reported as a bracket violation"
        );
    }

    fn dandan_pile_face(name: &str, core_type: engine::types::card_type::CoreType) -> CardFace {
        let mut face = make_deck().main_deck[0].card.clone();
        face.name = name.to_string();
        face.card_type = CardType {
            supertypes: vec![],
            core_types: vec![core_type],
            subtypes: vec![],
        };
        face
    }

    /// Both hands go back to the 78 Island + 2 Opt pile, the pile is ordered by
    /// name, seat 0 is dealt seven Islands and seat 1 seven cards holding
    /// `ai_opts` Opts, seat 0 is the starting player, and the RNG is reseeded:
    /// the reveal chain is a function of `seed` alone, not of the session's
    /// randomly assigned object ids or first player.
    fn pin_dandan_hands(state: &mut GameState, seed: u64, ai_opts: usize) {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let holder = state.zone_storage_seat(Zone::Library, p0);
        for seat in [p0, p1] {
            let hand: Vec<ObjectId> = state.players[seat.0 as usize]
                .hand
                .iter()
                .copied()
                .collect();
            for id in hand {
                remove_from_zone(state, id, Zone::Hand, seat);
                add_to_zone(state, id, Zone::Library, holder);
                state.objects.get_mut(&id).unwrap().zone = Zone::Library;
            }
        }
        let mut pile: Vec<ObjectId> = state.library_of(p0).iter().copied().collect();
        pile.sort_by_key(|id| (state.objects[id].name.clone(), *id));
        *state.library_of_mut(p0) = pile.iter().copied().collect();
        let named = |state: &GameState, name: &str| -> Vec<ObjectId> {
            pile.iter()
                .copied()
                .filter(|id| state.objects[id].name == name)
                .collect()
        };
        let (islands, opts) = (named(state, "Island"), named(state, "Opt"));
        let mut ai_hand = islands[7..14 - ai_opts].to_vec();
        ai_hand.extend_from_slice(&opts[..ai_opts]);
        for (seat, cards) in [(p0, islands[..7].to_vec()), (p1, ai_hand)] {
            for id in cards {
                remove_from_zone(state, id, Zone::Library, holder);
                add_to_zone(state, id, Zone::Hand, seat);
                let object = state.objects.get_mut(&id).unwrap();
                object.zone = Zone::Hand;
                object.owner = seat;
            }
        }
        state.active_player = p0;
        state.current_starting_player = p0;
        state.rng_seed = seed;
        state.rng = engine::types::game_state::GameRng::seed_from_u64(seed);
    }

    /// The human keeps seven Islands, so the AI is offered the reveal on every
    /// hand a 78 Island + 2 Opt pile deals; the session driver still leaves the
    /// mulligan without tripping its action cap.
    #[test]
    fn ai_seat_leaves_a_dandan_mulligan_whose_every_redraw_is_offered_the_reveal() {
        let pile = PlayerDeckPayload {
            main_deck: vec![
                DeckEntry {
                    card: dandan_pile_face("Island", CoreType::Land),
                    count: 78,
                },
                DeckEntry {
                    card: dandan_pile_face("Opt", CoreType::Instant),
                    count: 2,
                },
            ],
            ..Default::default()
        };
        let reveal = GameAction::MulliganDecision {
            choice: MulliganChoice::FreeReveal,
        };
        for ai_opts in [0, 1] {
            let mut mgr = SessionManager::new();
            let db = Arc::new(CardDatabase::default());
            let (code, token) = started_with_chooser(&mut mgr, PlayerId(0), |mgr| {
                mgr.create_game_with_ai(
                    pile.clone(),
                    DeckChoice::Random,
                    "Host".to_string(),
                    None,
                    MatchConfig::default(),
                    vec![ai_setup(
                        1,
                        AiDifficulty::Easy,
                        PlayerDeckPayload::default(),
                    )],
                    Vec::new().into(),
                    Some(engine::types::format::FormatConfig::dandan()),
                    &db,
                )
                .unwrap()
            });
            let mut session = mgr.try_session(&code).unwrap();
            // CR 103.1: the human chooser elects to play first, the starter
            // `pin_dandan_hands` writes.
            session
                .handle_action(
                    &token,
                    GameAction::ChooseStartingPlayer {
                        player: PlayerId(0),
                    },
                )
                .expect("the human chooses to play first");
            pin_dandan_hands(&mut session.state, 0, ai_opts);
            assert!(
                legal_actions_for_viewer(&session.state, PlayerId(1))
                    .0
                    .contains(&reveal),
                "reach: the AI seat is offered the reveal"
            );

            session
                .handle_action(
                    &token,
                    GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                )
                .expect("the human keeps");
            let outcome = session.run_ai();

            assert!(
                outcome.failure.is_none(),
                "{ai_opts} Opts: {:?}",
                outcome.failure
            );
            assert!(session.ai_driver_fault().is_none(), "{ai_opts} Opts");
            assert!(
                !matches!(
                    session.state.waiting_for,
                    WaitingFor::MulliganDecision { .. }
                ),
                "{ai_opts} Opts: the AI left the mulligan"
            );
        }
    }

    /// PR #10440 B2: an old save (no `dealt_damage_kinds`, the OLD
    /// `Unrecognized` Ruric static) restored through
    /// `GameSession::from_persisted`. Rows i, ii, iii, ix and x of the shared
    /// recipe (the engine file `tests/integration/ruric_thar_magecrusher_hexproof.rs`
    /// holds the real-combat rows); the latch recovery is the engine's
    /// `prepare_for_restore` authority, shared with engine-wasm.
    mod ruric_legacy_restore {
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
        fn assert_restored(
            history: History,
            pre: &GameState,
            restored: &GameState,
            ruric: ObjectId,
        ) {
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
        fn from_persisted_recovers_old_save_damage_kinds() {
            let db = Arc::new(ruric_face_db());
            for history in HISTORIES {
                let (mgr, code, _token0, _token1) = setup_two_player_game();
                let mut persisted = mgr.try_session(&code).unwrap().to_persisted();
                let (pre, ruric, json) = old_save(&db, history);
                persisted.state = serde_json::from_value::<PersistedGameState>(json)
                    .expect("old-format persisted state decodes");
                let result = GameSession::from_persisted(persisted, &db, &ComboTable::default());
                if history.expected().is_none() {
                    let error = result.err().unwrap_or_else(|| {
                        panic!("{history:?}: an ambiguous save must be refused")
                    });
                    assert!(
                        error.to_string().contains("ambiguous"),
                        "{history:?}: refused for the ambiguity, got: {error}"
                    );
                    continue;
                }
                let restored =
                    result.unwrap_or_else(|error| panic!("{history:?}: restore failed: {error}"));
                assert_restored(history, &pre, &restored.state, ruric);
            }
        }
    }
}
