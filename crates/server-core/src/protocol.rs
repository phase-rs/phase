use std::collections::HashMap;

use engine::game::interaction::ObjectActionPayload;
use engine::game::{ClientEvents, ClientLog, ClientState};
use engine::types::ability::AbilityBlockEntry;
use engine::types::action_rejection::ActionRejection;
use engine::types::actions::GameAction;
use engine::types::format::{FormatConfig, GameFormat};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionPreview, InteractionPreviewRequest, InteractionSubmission, PreviewRequestId,
};
use engine::types::mana::ManaCost;
use engine::types::match_config::{MatchConfig, MatchType};
use engine::types::player::PlayerId;
use phase_ai::config::AiDifficulty;
use serde::{Deserialize, Serialize};

use crate::session::{AiDriverFault, FullSessionKey};
use crate::takeback::{RewindOption, RewindTarget, TakebackResolution};

/// Full game wire protocol version. Kept numerically aligned with the lobby
/// broker while state/action messages share the same WebSocket protocol enum.
pub const PROTOCOL_VERSION: u32 = lobby_broker::PROTOCOL_VERSION;

/// Minimum protocol version accepted by full game servers. Engine-owned
/// presentation fields can be serde-additive yet still require exact matching
/// when the client no longer derives a fallback from raw game state.
pub const MIN_SUPPORTED_PROTOCOL: u32 = PROTOCOL_VERSION;

/// Minimum protocol version accepted by lobby-only brokers from clients that
/// predate the lobby-owned version. Derived from `PROTOCOL_VERSION`, so it
/// slides on full-game churn — which is exactly why
/// [`MIN_SUPPORTED_LOBBY_PROTOCOL`] exists. Legacy path only.
pub const LOBBY_MIN_SUPPORTED_PROTOCOL: u32 = lobby_broker::MIN_SUPPORTED_PROTOCOL;

/// Wire version of the lobby message set, independent of [`PROTOCOL_VERSION`].
pub const LOBBY_PROTOCOL_VERSION: u32 = lobby_broker::LOBBY_PROTOCOL_VERSION;

/// Lowest [`LOBBY_PROTOCOL_VERSION`] a lobby broker accepts. No upper bound —
/// see `lobby_broker::protocol::MIN_SUPPORTED_LOBBY_PROTOCOL`.
pub const MIN_SUPPORTED_LOBBY_PROTOCOL: u32 = lobby_broker::MIN_SUPPORTED_LOBBY_PROTOCOL;

/// Git short-hash of the build. Emitted by `build.rs`; falls back to `"dev"`
/// when git isn't available (containers, source tarballs).
pub fn build_commit() -> &'static str {
    env!("PHASE_BUILD_COMMIT")
}

/// Advertised role of the server. `Full` runs game sessions end-to-end;
/// `LobbyOnly` acts as a matchmaking broker for P2P connections and rejects
/// game-state messages. Selected at server startup via the `--lobby-only`
/// CLI flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMode {
    Full,
    LobbyOnly,
}

/// Optional binary JSON envelopes a WebSocket peer can encode and decode.
/// Capabilities are negotiated independently of the semantic protocol version
/// so old peers retain the plain-text JSON path during rolling deployments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireFormat {
    GzipEnvelopeV1,
    /// Text frames over a bound arrive split, every frame but the last prefixed U+001E.
    ChunkedTextV1,
    /// Future capability advertised by a newer peer. Unknown entries must not
    /// make an otherwise compatible additive handshake fail.
    #[serde(other)]
    Unknown,
}

/// Optional recipient-projected state encoding, independent of compression.
/// Native Full servers confirm selection in a second plain-text ServerHello
/// before application dispatch. Frames encode the complete socket envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateCodec {
    StateCodecV1,
    #[serde(other)]
    Unknown,
}

/// Optional timing hints for application JSON Ping/Pong diagnostics.
/// These describe client JSON pings, not the native WebSocket Ping cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatContract {
    pub ping_interval_ms: u64,
    pub silence_budget_ms: u64,
}

/// Connection-scoped command ownership, never player authority or idempotency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub u64);

/// Optional command-completion correlation supported by a native server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandCorrelation {
    CommandIdV1,
    #[serde(other)]
    Unknown,
}

pub use engine::starter_decks::DeckData;

/// AI seat configuration sent by the client when creating a game with AI opponents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSeatRequest {
    pub seat_index: u8,
    pub difficulty: AiDifficulty,
    pub deck_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<DeckChoice>,
}

// `LobbyGame` and `DraftLobbyMetadata` are now DEFINED in `lobby-broker`
// (the WASM-safe broker crate owns the lobby-listing wire types) and
// re-exported here so `ServerMessage::LobbyUpdate { games: Vec<LobbyGame> }`
// and the broker reference the same struct. The serde shape is unchanged —
// wire bytes are byte-identical (guarded by tests/lobby_wire_contract.rs).
pub use lobby_broker::protocol::{DraftLobbyMetadata, LobbyGame, ServerErrorCode};

// The tournament wire surface follows the same rule for the same reason: the
// view projections are DEFINED in `lobby-broker` (which owns the token-free
// projection of its own domain types) and re-exported here, so the canonical
// `ServerMessage` and the broker's `LobbyServerMessage` carry the identical
// struct rather than two copies that could drift apart field by field.
pub use lobby_broker::protocol::{
    PairingView, PlayerSummary, TournamentRequestId, TournamentSummary, TournamentView,
};
// The domain types those views embed, re-exported for the same reason. All are
// already `Serialize`/`Deserialize` — `MatchArity` and `ScoringPolicy` through
// validated `try_from`/`into` boundaries, so a malformed value is refused at
// deserialization rather than discovered later inside pairing/scoring logic.
pub use lobby_broker::tournament::{
    BracketShape, MatchArity, PairingId, PairingOutcome, PodOutcome, ReportGate, ScoringPolicy,
    TournamentAction, TournamentRole, TournamentStanding, TournamentStatus,
};

pub use seat_reducer::types::{DeckChoice, SeatKind, SeatMutation, SeatTeamInfo, SeatView};

/// Client-authored source intent for a server-hosted draft.
///
/// This deliberately differs from [`draft_core::types::DraftSource`]. A
/// Chaos source persists one resolved set for every seat and booster round;
/// accepting that matrix from a client would let a host control the random
/// draw and would disclose assignments across the wire. The server resolves
/// this intent exactly once, then persists the resulting core source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DraftSourceIntent {
    /// Every seat opens the same set in each round. A short sequence repeats
    /// its final code, preserving the single-set shorthand.
    Uniform { set_codes: Vec<String> },
    /// The server randomly assigns one of these candidate sets to every
    /// `(seat, round)` before creating the session.
    Chaos { candidate_codes: Vec<String> },
}

impl DraftSourceIntent {
    /// Borrow the client-supplied set tokens for boundary validation before
    /// pool lookup. The returned list is never an assignment schedule.
    pub fn set_codes(&self) -> &[String] {
        match self {
            Self::Uniform { set_codes } => set_codes,
            Self::Chaos { candidate_codes } => candidate_codes,
        }
    }
}

/// Resolve the canonical source intent from a new `source` object or the
/// legacy top-level set spelling. Pre-multi-set clients sent `set_code` or
/// `set_codes` at the message root; both deliberately become a Uniform
/// intent, never a special third source form.
pub fn resolve_draft_source_intent(
    source: Option<DraftSourceIntent>,
    legacy_set_codes: Option<Vec<String>>,
) -> Result<DraftSourceIntent, String> {
    match (source, legacy_set_codes) {
        (Some(source), None) => Ok(source),
        (None, Some(set_codes)) => Ok(DraftSourceIntent::Uniform { set_codes }),
        (Some(_), Some(_)) => Err(
            "CreateDraftWithSettings must provide either source or legacy set_codes, not both"
                .to_string(),
        ),
        (None, None) => Err("CreateDraftWithSettings requires a draft source".to_string()),
    }
}

/// Borrowed form of [`DraftSourceIntent`] for pre-dispatch validation. This
/// keeps oversized malformed frames from being cloned merely to decide which
/// source spelling they used.
pub enum DraftSourceIntentRef<'a> {
    Uniform { set_codes: &'a [String] },
    Chaos { candidate_codes: &'a [String] },
}

impl DraftSourceIntentRef<'_> {
    pub fn set_codes(&self) -> &[String] {
        match self {
            Self::Uniform { set_codes } => set_codes,
            Self::Chaos { candidate_codes } => candidate_codes,
        }
    }
}

pub fn resolve_draft_source_intent_ref<'a>(
    source: Option<&'a DraftSourceIntent>,
    legacy_set_codes: Option<&'a Vec<String>>,
) -> Result<DraftSourceIntentRef<'a>, String> {
    match (source, legacy_set_codes) {
        (Some(DraftSourceIntent::Uniform { set_codes }), None) => {
            Ok(DraftSourceIntentRef::Uniform { set_codes })
        }
        (Some(DraftSourceIntent::Chaos { candidate_codes }), None) => {
            Ok(DraftSourceIntentRef::Chaos { candidate_codes })
        }
        (None, Some(set_codes)) => Ok(DraftSourceIntentRef::Uniform { set_codes }),
        (Some(_), Some(_)) => Err(
            "CreateDraftWithSettings must provide either source or legacy set_codes, not both"
                .to_string(),
        ),
        (None, None) => Err("CreateDraftWithSettings requires a draft source".to_string()),
    }
}

fn deserialize_optional_set_codes<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    draft_core::types::deserialize_set_codes(deserializer).map(Some)
}

/// Info about a single player slot in a waiting room, sent to all connected players.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSlotInfo {
    pub player_id: u8,
    pub name: String,
    pub kind: SeatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_info: Option<SeatTeamInfo>,
    #[serde(default)]
    pub reserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservation_expires_at_ms: Option<u64>,
}

/// A seat the table waits for, and the seconds left until it lapses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwaitedSeat {
    pub player: PlayerId,
    pub grace_seconds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedPlayerResult {
    pub player_id: u8,
    pub rating_before: i32,
    pub rating_after: i32,
    pub rating_delta: i32,
}

/// Recipient-safe presentation of an immutable Full terminal result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalMatchDisplay {
    pub winner: Option<PlayerId>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranked_result: Option<Vec<RankedPlayerResult>>,
}

/// Opaque identifier for one recipient's terminal delivery ledger row.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalDeliveryId(pub String);

/// Opaque capability for reading and acknowledging a terminal result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalCredential(pub String);

/// Immutable terminal access tuple issued only to the matching recipient.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentTerminalDelivery {
    pub key: FullSessionKey,
    pub terminal_revision: u64,
    pub delivery_id: TerminalDeliveryId,
    pub credential: TerminalCredential,
    pub display: TerminalMatchDisplay,
    /// Recipient-filtered final Full state with its server-derived projection.
    /// Raw JSON preserves object-key order across durable delivery retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_view: Option<Box<serde_json::value::RawValue>>,
}

/// Bootstrap proof held by a reconnecting player before the regular Full
/// session is attached. The request id makes retrying this terminal-only
/// exchange idempotent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalBootstrapRequest {
    pub key: FullSessionKey,
    pub player_token: String,
    pub request_id: String,
}

/// Un-card (no CR entry): the live timed spoken payment an expiry authority
/// must time — who owes it, who is authorized to submit for it, which
/// engine-minted payment it is, and the epoch-millisecond deadline the engine
/// stored for the next saying.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SayPhraseExpiryTarget {
    pub payer: PlayerId,
    pub submitter: PlayerId,
    pub payment: u64,
    pub deadline_ms: u64,
}

/// Opaque identity of one native draft command, minted by the client and echoed
/// on that command's result. It identifies the command only: the seat a command
/// acts for is the draft token's, never this id's. Not an idempotency key by
/// itself: on a pod whose seats keep command streams, a command's key is this
/// id with the generation it was sent under ([`DraftCommandKey`]).
/// Bounded to the integers a JavaScript number represents exactly.
///
/// The field is private; `#[serde(try_from = "u64")]` routes every wire value
/// through [`DraftRequestId::try_from`], so an id outside
/// `1..=MAX_DRAFT_JSON_INTEGER` fails typed decoding of the whole frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct DraftRequestId(u64);

impl TryFrom<u64> for DraftRequestId {
    type Error = String;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if (1..=draft_core::types::MAX_DRAFT_JSON_INTEGER).contains(&value) {
            Ok(Self(value))
        } else {
            Err(format!(
                "draft request id must be between 1 and {}, got {value}",
                draft_core::types::MAX_DRAFT_JSON_INTEGER
            ))
        }
    }
}

impl From<DraftRequestId> for u64 {
    fn from(id: DraftRequestId) -> Self {
        id.0
    }
}

/// One attachment of a seat to its command stream. The server issues it, saves
/// it before granting it, and grants a greater one on every accepted
/// attachment of the seat, so a later attachment's generation closes every
/// earlier one, across a restart too. Bounded like [`DraftRequestId`].
///
/// The field is private; `#[serde(try_from = "u64")]` routes every wire value
/// through [`DraftStreamGeneration::try_from`], so a generation outside
/// `1..=MAX_DRAFT_JSON_INTEGER` fails typed decoding of the whole frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct DraftStreamGeneration(u64);

impl DraftStreamGeneration {
    /// The generation of a seat's first attachment.
    pub const FIRST: Self = Self(1);

    /// The generation after this one, refused once it would leave the range a
    /// JavaScript number represents exactly.
    pub fn checked_next(self) -> Result<Self, String> {
        Self::try_from(self.0.saturating_add(1))
    }
}

impl TryFrom<u64> for DraftStreamGeneration {
    type Error = String;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if (1..=draft_core::types::MAX_DRAFT_JSON_INTEGER).contains(&value) {
            Ok(Self(value))
        } else {
            Err(format!(
                "draft stream generation must be between 1 and {}, got {value}",
                draft_core::types::MAX_DRAFT_JSON_INTEGER
            ))
        }
    }
}

impl From<DraftStreamGeneration> for u64 {
    fn from(generation: DraftStreamGeneration) -> Self {
        generation.0
    }
}

/// The key of one seat command on a pod that keeps command streams: the
/// generation the command was sent under and the client's request id. Keys
/// order by generation, then by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftCommandKey {
    pub stream_generation: DraftStreamGeneration,
    pub request_id: DraftRequestId,
}

/// What became of the command a reattaching seat names: its original result,
/// not committed (it will never be applied), or no longer kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PendingCommandOutcome {
    /// The command was applied; this is the result it was first answered with.
    /// The view is boxed so the outcome stays small beside its unit variants;
    /// the wire shape is the view's own.
    Committed {
        prompt_id: Option<draft_core::types::DraftPromptId>,
        view: Box<draft_core::view::DraftPlayerView>,
        /// The server's readings, read with `view`; absent only on a result
        /// answered from a receipt an earlier build saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readings: Option<NativeDraftReadings>,
    },
    /// The command was never applied, and its stream is closed.
    NotCommitted,
    /// The command's outcome is older than the results the seat keeps.
    ReceiptExpired,
}

/// What the server publishes beside a native seat's view: the lobby's start
/// readiness for every seat, and the host's offers for the host's seat alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeDraftReadings {
    pub start: StartReadiness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_offers: Option<HostOffers>,
}

/// The lobby's start readiness: the reading the server's start check refuses on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartReadiness {
    /// Every seat the views publish as filled (a bot, or a claimed human seat
    /// that is connected), ascending.
    pub filled_seats: Vec<u8>,
    pub start: StartAdmission,
}

/// The answer a start gets from the pod's current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartAdmission {
    /// In the lobby with every published seat filled: the start check admits a start.
    Admitted,
    /// A published seat is not filled: the start check refuses a start.
    WaitsForSeats,
    /// The pod has left its lobby: core refuses a start.
    PastLobby,
}

/// What the host may do now, as the server serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOffers {
    /// Each seat the host may replace with a bot now, ascending.
    pub replace_seats: Vec<u8>,
    /// Each current-round pairing whose result the host may override now, by
    /// match id, in pairing order.
    pub override_matches: Vec<String>,
    /// The same pairings as `override_matches`, in the same order, each with
    /// every result the host may record for it now.
    #[serde(default)]
    pub override_results: Vec<OverrideOffer>,
    /// The round the host's `AdvanceRound` would open, present exactly when
    /// the server takes one now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_round: Option<u8>,
}

/// One current-round pairing the host may record a result for, with every
/// winner the server takes for it now; `None` is a draw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverrideOffer {
    pub match_id: String,
    pub winner_seats: Vec<Option<u8>>,
}

/// The FIFO policy a native create may ask for. The server admits it for a
/// pick-and-pass kind only, and derives the effective clock with
/// `DraftClockPolicy::native(timer_seconds, review_seconds)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeFifoPolicyIntent {
    pub selection: draft_core::types::DraftSelectionPolicy,
    pub review_seconds: u32,
}

/// What an accepted native draft command produced, carried by
/// [`ServerMessage::DraftCommandAccepted`] to the requesting socket only.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DraftCommandResult {
    Created {
        draft_code: String,
        player_token: String,
        seat_index: u8,
        /// The command stream generation this attachment was granted, on a
        /// pod whose seats keep command streams; absent everywhere else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_generation: Option<DraftStreamGeneration>,
    },
    Joined {
        draft_code: String,
        player_token: String,
        seat_index: u8,
        view: draft_core::view::DraftPlayerView,
        /// The server's readings, read with `view`; every native seat's carrier holds them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readings: Option<NativeDraftReadings>,
        /// The command stream generation this attachment was granted, on a
        /// pod whose seats keep command streams; absent everywhere else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_generation: Option<DraftStreamGeneration>,
        /// The server's clock reading when this frame was sent, through the
        /// pod's core clamp; absent on a pod whose core keeps no clock.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_now_ms: Option<u64>,
    },
    Reconnected {
        view: draft_core::view::DraftPlayerView,
        /// The server's readings, read with `view`; every native seat's carrier holds them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readings: Option<NativeDraftReadings>,
        /// The command stream generation this attachment was granted, on a
        /// pod whose seats keep command streams; absent everywhere else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_generation: Option<DraftStreamGeneration>,
        /// What became of the command the reconnect named in
        /// `ReconnectDraft.pending_command`; absent when it named none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending_command: Option<PendingCommandOutcome>,
        /// The server's clock reading when this frame was sent, through the
        /// pod's core clamp; absent on a pod whose core keeps no clock.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_now_ms: Option<u64>,
    },
    /// An accepted `DraftAction`: the actor's view at acceptance, and the
    /// prompt the action answered (a `Select`'s; `None` for every other action).
    Applied {
        prompt_id: Option<draft_core::types::DraftPromptId>,
        view: draft_core::view::DraftPlayerView,
        /// The server's readings, read with `view`; absent only on a result
        /// answered from a receipt an earlier build saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readings: Option<NativeDraftReadings>,
        /// The server's clock reading when this frame was sent, through the
        /// pod's core clamp; absent on a pod whose core keeps no clock.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_now_ms: Option<u64>,
    },
}

/// Why a native draft command was refused, carried by
/// [`ServerMessage::DraftCommandRefused`] to the requesting socket only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DraftCommandRefusal {
    /// The pod is protected and the join carried no password.
    PasswordRequired,
    /// Every other refusal, with the server's reason.
    Rejected { reason: String },
    /// The command's result is not saved yet; resend the same command to
    /// receive it.
    ResultUnsaved,
}

/// The prompt an accepted draft action answered: a `Select`'s prompt, and
/// `None` for every action that answers no prompt.
pub fn answered_draft_prompt(
    action: &draft_core::types::DraftAction,
) -> Option<draft_core::types::DraftPromptId> {
    use draft_core::types::DraftAction;
    match action {
        DraftAction::Select { prompt_id, .. } => Some(prompt_id.clone()),
        DraftAction::StartDraft
        | DraftAction::Control { .. }
        | DraftAction::AdvanceClock
        | DraftAction::Pick { .. }
        | DraftAction::PickWithDraftEffect { .. }
        | DraftAction::SubmitDeck { .. }
        | DraftAction::GeneratePairings
        | DraftAction::ReportMatchResult { .. }
        | DraftAction::AdvanceRound
        | DraftAction::ReplaceSeatWithBot { .. }
        | DraftAction::SetSeatConnected { .. }
        | DraftAction::SharedStackDecision { .. } => None,
    }
}

// clippy::large_enum_variant: `CreateGameWithSettings` is the outlier. This
// enum is a short-lived per-frame deserialize target that is matched and
// destructured at once, never stored or queued, so boxing that variant's fields
// buys nothing but call-site churn.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ClientMessage {
    /// First frame the client must send after receiving `ServerHello`. Carries
    /// the client's version identity so the server can enforce compatibility
    /// before accepting any game-affecting message.
    ClientHello {
        client_version: String,
        build_commit: String,
        protocol_version: u32,
        /// The client's `lobby_broker::LOBBY_PROTOCOL_VERSION`. Only meaningful
        /// against a `LobbyOnly` server; `None` from clients that predate the
        /// lobby-owned version. See `lobby_broker::protocol` for why the lobby
        /// versions its own message set separately from `PROTOCOL_VERSION`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lobby_protocol_version: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        wire_formats: Vec<WireFormat>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        state_codecs: Vec<StateCodec>,
    },
    /// Request a FULL of this socket's currently authorized view. No client
    /// game, seat, hash or revision is accepted. Requires confirmed StateCodecV1
    /// on a native Full server. At most one response is pending until encoding
    /// completes; retries in that interval are no-ops charged to ingress quota.
    /// Rejection, enqueue/encoding failure and teardown release admission.
    ResyncState,
    CreateGame {
        deck: DeckData,
    },
    JoinGame {
        game_code: String,
        deck: DeckData,
    },
    Action {
        action: GameAction,
    },
    /// Read-only simulation of an exact automatic spell-cast action. The
    /// authenticated session, rather than the client, determines the actor.
    PreviewManaPayment {
        request_id: u64,
        action: GameAction,
    },
    /// Requests an unredacted, trusted engine snapshot for diagnostics. The
    /// server authorizes this capability from the authenticated host seat;
    /// neither a player token nor a game code travels in the payload.
    ExportAuthoritativeState,
    /// Un-card (no CR entry): the native P2P host's bounded read of the live
    /// timed spoken payment, optionally lapsing it first.
    ///
    /// Only the authenticated host seat of a single-user sidecar may send this;
    /// a shared server lapses spoken payments on its own clock. With
    /// `lapse: Some(payment)` the server drains the payer's ingress, then
    /// submits the expiry observation for the engine-owned payer under the
    /// payer's own authority (the payer's presence is never touched) when that
    /// payment is still live and past its deadline on the server's clock. The
    /// answer always carries the live payment afterwards, independent of any
    /// seat's (possibly withheld or oversized) state delivery.
    SayPhraseExpiry {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lapse: Option<u64>,
    },
    /// One opaque, engine-authored interaction response. The client echoes the
    /// submission the engine published in `ViewerInteraction`; it never derives
    /// a `GameAction` from the opportunity schema. Like `Action`, the
    /// authenticated session — not the payload — determines the acting seat.
    ///
    /// Unlike `Action`, a bounds rejection on this variant is answered on
    /// `ServerMessage::ActionRejected`, not `ServerMessage::Error`: a free-form
    /// `Text` response can exceed `MAX_INTERACTION_STRING_LEN` by an ordinary
    /// paste, and the native client tears the session down on any `Error`.
    /// See `client_message_wire_guard::wire_rejection_message`.
    Interaction {
        submission: InteractionSubmission,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    /// Read-only preview of one engine-authored interaction response. The client
    /// echoes the request it minted; the authenticated session — not the payload —
    /// determines the acting seat.
    ///
    /// The answer never travels on `ServerMessage::Error`: like `Interaction`, a
    /// preview is a routine client decision, and the native client tears the
    /// session down on any `Error`. Both answer variants carry the request's
    /// `PreviewRequestId` so the caller's pending promise settles.
    PreviewInteraction {
        request: InteractionPreviewRequest,
    },
    Reconnect {
        game_code: String,
        player_token: String,
        /// Server-issued Full session identity. Clients retain this exact key;
        /// they must never reconstruct a generation from the game code.
        full_key: FullSessionKey,
    },
    /// Permanently removes a full-mode game. The server authorizes this from
    /// the host's authenticated session; it is used to clean up a host-local
    /// native engine session that can no longer serve its P2P transport.
    AbandonGame,
    SubscribeLobby,
    UnsubscribeLobby,
    CreateGameWithSettings {
        deck: DeckData,
        display_name: String,
        public: bool,
        password: Option<String>,
        timer_seconds: Option<u32>,
        #[serde(default = "default_player_count")]
        player_count: u8,
        #[serde(default)]
        match_config: MatchConfig,
        #[serde(default)]
        ai_seats: Vec<AiSeatRequest>,
        /// Decoded as its writer recorded it for the lobby relay; Full mode re-checks it
        /// strictly (`guard_client_message_before_dispatch`).
        #[serde(
            default,
            deserialize_with = "FormatConfig::deserialize_recorded_option"
        )]
        format_config: Option<FormatConfig>,
        /// Optional distinct label for this room, separate from the host's
        /// player name. Routed into `LobbyGame.room_name`.
        #[serde(default)]
        room_name: Option<String>,
        /// PeerJS peer ID of the host, set when the client registers with a
        /// lobby-only server so guests can dial the host directly over P2P.
        /// `None` in `Full` server mode (the server runs the engine and P2P
        /// is not used). `Some("")` is treated identically to `None`.
        #[serde(default)]
        host_peer_id: Option<String>,
        /// Draft-specific metadata. When present, the lobby entry is badged
        /// as a draft pod instead of a constructed-play room.
        #[serde(default)]
        draft_metadata: Option<DraftLobbyMetadata>,
        /// When true, the server/host starts the game as soon as every seat is
        /// occupied. Defaulted so older clients keep the new intended behavior
        /// without requiring a protocol-version bump.
        #[serde(default = "default_true")]
        start_when_full: bool,
        /// Enable ranked rating updates for this room.
        #[serde(default)]
        ranked: bool,
        /// Room code pre-minted by a caller (the Discord LFG bot) that the host
        /// claims instead of a server-minted one; `None` keeps server minting.
        /// Twin of the lobby field added in lobby protocol 10. A server that
        /// predates it ignores it and mints its own, which the client detects
        /// as `GameCreated.game_code != requested`.
        #[serde(default)]
        requested_code: Option<String>,
        /// Host-private Cube draft source for a native Full-server game. This
        /// deliberately belongs to the Full session, never the lobby broker.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        booster_pack_pool: Option<Vec<String>>,
    },
    JoinGameWithPassword {
        game_code: String,
        deck: DeckData,
        display_name: String,
        password: Option<String>,
        #[serde(default)]
        reservation_token: Option<String>,
    },
    /// Read-only lookup used by typed-code joins before deck selection.
    /// Returns room metadata (`JoinTargetInfo`) without consuming a seat.
    LookupJoinTarget {
        game_code: String,
        password: Option<String>,
        #[serde(default)]
        reserve: bool,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        release_reservation_token: Option<String>,
    },
    Concede,
    /// Authenticated request to concede the entire current best-of-three
    /// match. The requester, winner, and trusted cause are deliberately not
    /// wire fields; the server binds them from the attached session.
    ConcedeMatch,
    /// Terminal-only recovery. This deliberately cannot attach a Full game
    /// session or fall through to ordinary reconnect handling.
    BootstrapTerminalDelivery {
        request: TerminalBootstrapRequest,
    },
    /// Reads an already-issued recipient delivery using its opaque capability.
    ReadTerminalResult {
        credential: TerminalCredential,
    },
    /// Idempotently acknowledges an already-issued recipient delivery.
    AckTerminalDelivery {
        delivery_id: TerminalDeliveryId,
        credential: TerminalCredential,
    },
    Emote {
        emote: String,
    },
    /// One click in the running Eye to Eye / Mouth to Mouth contest. Carries the
    /// engine-authored identity of the contest it is for (so a frame delayed from an
    /// earlier contest is dropped, never counted as activity in a later one) and a
    /// per-contest sequence number (duplicate / reorder protection): the sender is
    /// the authenticated seat and the instant is the server's own clock, so a client
    /// can claim neither a win nor a timestamp.
    ContestClick {
        contest: u64,
        seq: u32,
    },
    SpectatorJoin {
        game_code: String,
    },
    Ping {
        timestamp: u64,
    },
    /// Sent by a P2P host to update the lobby listing's player counts as
    /// guests join or leave over P2P. The server has no visibility into P2P
    /// connections, so the host must push count updates explicitly. Rejected
    /// if the caller's socket isn't the one that registered the game.
    UpdateLobbyMetadata {
        game_code: String,
        current_players: u8,
        max_players: u8,
        #[serde(default)]
        consumed_reservation_tokens: Vec<String>,
    },
    SeatMutate {
        mutation: SeatMutation,
    },
    /// Sent by a P2P host on a `LobbyOnly` server once their game is live
    /// (guest(s) have dialed in and the P2P session is established) so the
    /// lobby listing is removed immediately instead of waiting for the host
    /// socket to close or the 5-minute expiry to fire. The server rejects
    /// this message if the caller's socket isn't the one that registered
    /// the given `game_code`.
    UnregisterLobby {
        game_code: String,
    },
    CreateDraftWithSettings {
        display_name: String,
        /// Canonical client source request. For Chaos, this carries candidate
        /// set codes only; the server creates the private assignment matrix.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<DraftSourceIntent>,
        /// Legacy Uniform spelling from clients that predate the tagged
        /// `source` boundary. `set_code` and `set_codes` both normalize through
        /// [`resolve_draft_source_intent`] before validation or pool lookup.
        #[serde(
            default,
            alias = "set_code",
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_set_codes"
        )]
        set_codes: Option<Vec<String>>,
        /// The string encoding of the draft kind. `DraftKind` carries no
        /// `#[serde(other)]`, no `#[serde(default)]` and no `Default`, so an
        /// unrecognized kind name fails deserialization of the WHOLE frame
        /// rather than resolving to a fallback variant. That is what makes a
        /// version-skewed peer loud instead of silently creating the wrong
        /// kind of draft; do not add any of those three attributes to
        /// `DraftKind`.
        kind: draft_core::types::DraftKind,
        public: bool,
        password: Option<String>,
        timer_seconds: Option<u32>,
        tournament_format: draft_core::types::TournamentFormat,
        pod_policy: draft_core::types::PodPolicy,
        pod_size: u8,
        /// The FIFO policy the host asks for. Absent is the one spelling of
        /// "no FIFO policy": while native FIFO is closed the wire guard refuses
        /// every `Some`, explicit defaults included.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fifo_policy: Option<NativeFifoPolicyIntent>,
        request_id: DraftRequestId,
    },
    JoinDraftWithPassword {
        draft_code: String,
        display_name: String,
        password: Option<String>,
        request_id: DraftRequestId,
    },
    DraftAction {
        draft_code: String,
        action: draft_core::types::DraftAction,
        request_id: DraftRequestId,
        /// The stream generation this command was sent under; a command on a
        /// seat that holds a stream names it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_generation: Option<DraftStreamGeneration>,
    },
    ReconnectDraft {
        draft_code: String,
        player_token: String,
        request_id: DraftRequestId,
        /// The command this seat last sent and has not seen answered;
        /// answered in `Reconnected.pending_command`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending_command: Option<DraftCommandKey>,
    },
    SpectateDraft {
        draft_code: String,
    },
    /// GH #1507: ask every other human player at the table to approve
    /// rolling the game back. Auto-approves when the requester is the only
    /// human seat (e.g. solo vs. AI).
    ///
    /// A **newtype** variant carrying `Option<RewindTarget>`, not a struct
    /// variant, and that shape is load-bearing. `ClientMessage` is adjacently
    /// tagged (`tag = "type"`, `content = "data"`); serde synthesizes a
    /// missing-`data` arm only for unit and newtype variants, and only an
    /// `Option<T>` payload recovers from it. The client omits `data` entirely
    /// for a last-action undo, so a struct variant here would make this server
    /// reject its own same-version client's frame with ``missing field
    /// `data` ``. `None` normalizes to [`RewindTarget::LastAction`], which is
    /// exactly what an omitted payload means.
    RequestTakeback(Option<RewindTarget>),
    /// Approve or decline the table's pending takeback request. Any single
    /// decline withdraws the request — rollback requires unanimous approval.
    RespondTakeback {
        approve: bool,
    },
    /// Withdraw a takeback request the caller themselves made.
    CancelTakeback,

    // --- Tournament organizer ---------------------------------------------
    //
    // Field-for-field mirrors of `lobby_broker::LobbyClientMessage`'s own
    // tournament variants, sharing the same payload types by re-export above
    // so the projection in `to_lobby_client_message` stays a zero-cost
    // re-tag. Authority is the token in the payload, never the socket.
    CreateTournament {
        name: String,
        arity: MatchArity,
        /// Relaxed to an `Option` in lockstep with
        /// [`lobby_broker::LobbyClientMessage::CreateTournament`]'s, `None`
        /// meaning "the broker applies `ScoringPolicy::default_for_arity`".
        ///
        /// The mirror MUST relax with it. Leaving it required here would make
        /// broker-owned default scoring work over the lobby/Worker socket and
        /// hard-fail over the native `phase-server` game socket — a functional
        /// asymmetry in the exact layer this mirror exists to keep identical.
        /// `to_lobby_client_message`'s arm stays a pass-through; "repairing"
        /// its compile error with `Some(*scoring)` instead is the defect this
        /// note exists to foreclose, and
        /// `tournament_variants_survive_the_canonical_lobby_roundtrip` is what
        /// fails on it.
        #[serde(default)]
        scoring: Option<ScoringPolicy>,
        bracket: BracketShape,
        #[serde(default)]
        total_rounds: Option<u32>,
        /// "Automatic + N" round addend, mirroring
        /// [`lobby_broker::LobbyClientMessage::CreateTournament`]'s field in the
        /// same position with the same serde attribute (added in lockstep for
        /// lobby protocol 7). Mutually exclusive with `total_rounds`.
        #[serde(default)]
        plus_rounds: Option<u32>,
        /// The event's game-format label, mirroring
        /// [`lobby_broker::LobbyClientMessage::CreateTournament`]'s field. A
        /// display label only; the tournament enforces no deck legality.
        #[serde(default)]
        format: Option<GameFormat>,
        /// The match structure (Bo1 / Bo3), mirroring
        /// [`lobby_broker::LobbyClientMessage::CreateTournament`]'s field in the
        /// same position with the same serde attribute (lobby protocol 8).
        /// `None` resolves to the arity default; `Bo3` is head-to-head only.
        #[serde(default)]
        match_type: Option<MatchType>,
    },
    JoinTournament {
        code: String,
        /// Client-supplied stable entrant identity, opaque to the server —
        /// the same "the client names its own identity" precedent as
        /// `host_peer_id`.
        player_key: String,
        display_name: String,
    },
    GetTournament {
        code: String,
    },
    /// Ask for the presenting entrant's seat in their live server-hosted
    /// tournament game. Mirrors [`lobby_broker::LobbyClientMessage::ClaimHostedSeat`].
    /// Answered only to the requester, with [`ServerMessage::HostedSeatGranted`]
    /// or [`ServerMessage::HostedSeatRefused`], or with
    /// [`ServerMessage::TournamentActionRejected`] when its fields fail their
    /// bounds.
    ClaimHostedSeat {
        code: String,
        player_token: String,
        /// Echoed on the grant and on every refusal. Same position as the
        /// lobby mirror's field, for the canonical round trip.
        request_id: TournamentRequestId,
    },
    // The four GATED actions each mirror `lobby_broker`'s optional
    // `request_id`, in the same position with the same serde attributes. The
    // position is load-bearing, not cosmetic: serde emits struct-variant fields
    // in declaration order, and `tournament_variants_survive_the_canonical_lobby_roundtrip`
    // compares the two enums' serialized STRINGS, so a field that sits
    // elsewhere in one mirror breaks the projection's wire compatibility.
    StartTournamentRound {
        code: String,
        organizer_token: String,
        /// Mirrors [`lobby_broker::LobbyClientMessage::StartTournamentRound`]'s
        /// correlator. `None` from a client that predates correlation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    ReportMatchResult {
        code: String,
        pairing_id: PairingId,
        player_token: String,
        outcome: PodOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    SubmitTournamentDeck {
        code: String,
        player_token: String,
        deck: DeckData,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    DropFromTournament {
        code: String,
        player_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    EndTournament {
        code: String,
        organizer_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<TournamentRequestId>,
    },
    /// Mirrors [`lobby_broker::LobbyClientMessage::RenewTournamentCredential`].
    /// Present for the same reason the seven above are: a native-socket client
    /// must be able to rotate a credential the lobby socket can rotate, or the
    /// two transports diverge in what a holder can recover from.
    RenewTournamentCredential {
        code: String,
        role: TournamentRole,
        token: String,
        /// Mirrors `rotation_nonce` on the lobby variant: the client-minted,
        /// per-attempt nonce that lets a lost renewal reply be recovered by an
        /// idempotent replay. `#[serde(default)]` for the same wire tolerance.
        #[serde(default)]
        rotation_nonce: String,
    },
}

fn default_player_count() -> u8 {
    2
}

fn default_true() -> bool {
    true
}

/// Which frame a [`ServerMessage::StateWithheld`] replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum WithheldFrame {
    /// Carries the recipient's seat, the only seat assignment a board-less client receives.
    GameStarted {
        your_player: PlayerId,
    },
    StateUpdate,
}

/// On a codec-confirmed connection, top-level type values Full and Delta are
/// state-codec frames. These tags are reserved and must not become ServerMessage tags.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ServerMessage {
    /// Sent unprompted immediately on WebSocket accept. The client compares
    /// `protocol_version` against its own and refuses to proceed on mismatch.
    /// `build_commit` is the git short-hash of the server binary; it is used
    /// by the lobby to gate joins when host and guest are on different builds.
    /// Native Full servers repeat this in plain text with selected_state_codec
    /// before dispatching application commands for an opted-in peer.
    ServerHello {
        server_version: String,
        build_commit: String,
        protocol_version: u32,
        mode: ServerMode,
        /// This server's `lobby_broker::LOBBY_PROTOCOL_VERSION`, advertised
        /// alongside — never instead of — `protocol_version`, which clients
        /// predating the lobby-owned version still gate on. Additive and
        /// optional in both directions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lobby_protocol_version: Option<u32>,
        /// Public base URL clients should advertise when sharing a join code
        /// (e.g. `https://x.ngrok-free.app` from an embedded tunnel, or a
        /// `PUBLIC_URL` reverse proxy). Lets a host connected over `localhost`
        /// still surface a reachable `<code>@<host>` string. Additive and
        /// optional: older clients ignore it, older servers omit it. `None` for
        /// LobbyOnly brokers and for servers with no advertised address.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public_url: Option<String>,
        /// Binary envelopes this server can negotiate after the text hello.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        wire_formats: Vec<WireFormat>,
        /// Present when application Ping replies are independent of game CPU work.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heartbeat: Option<HeartbeatContract>,
        /// Completion ownership is optional transport-envelope metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_correlation: Option<CommandCorrelation>,
        /// Supported codecs; empty on LobbyOnly and broker projections.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        state_codecs: Vec<StateCodec>,
        /// Set only by the second plain-text negotiation confirmation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_state_codec: Option<StateCodec>,
    },
    GameCreated {
        game_code: String,
        player_token: String,
        /// Present only for Full authoritative sessions. Lobby-only brokers do
        /// not create a Full runtime and therefore cannot issue this key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
    },
    /// Confirms the authenticated server seat for one connection before a
    /// pregame room has started. A host-side P2P bridge binds this identity to
    /// its already-authenticated PeerJS seat; it must never infer it from join
    /// order.
    SessionAttached {
        game_code: String,
        player_id: PlayerId,
        player_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
    },
    GameStarted {
        /// Monotonic server-authored snapshot revision. Every viewer of this
        /// authoritative state receives the same revision.
        state_revision: u64,
        /// Boxed: inline, `GameState` makes every `ServerMessage` value about 20 KB,
        /// which overflows thread stacks in unoptimized builds. Wire format unchanged.
        state: ClientState,
        your_player: PlayerId,
        opponent_name: Option<String>,
        #[serde(default)]
        player_names: Vec<String>,
        #[serde(default)]
        legal_actions: Vec<GameAction>,
        #[serde(default)]
        auto_pass_recommended: bool,
        /// Ordered CR 116.2c offers projected by the engine for direct rendering.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        end_continuous_effect_offers: Vec<GameAction>,
        /// Exact engine-authored actions for the deterministic mana-payment shortcut.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mana_payment_shortcut_actions: Vec<GameAction>,
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        spell_costs: HashMap<ObjectId, ManaCost>,
        /// Per-card grouping of `legal_actions` keyed by `GameAction::source_object()`.
        /// Frontends use this map for "what can I do with this card?" lookups without
        /// introspecting `GameAction` variants client-side. Empty for non-actors.
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        legal_actions_by_object: HashMap<ObjectId, Vec<ObjectActionPayload>>,
        /// CR 118.3: per-object read-out of activated abilities the acting player
        /// is not being offered solely because they can't pay the cost right now.
        /// Acting-player-scoped and empty for non-actors, exactly like
        /// `legal_actions_by_object` above. Display only — never dispatchable.
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        activation_block_reasons: HashMap<ObjectId, Vec<AbilityBlockEntry>>,
        /// Engine-authored presentation projections computed alongside
        /// `state`. See `engine::game::derived_views::DerivedViews`.
        /// Required for Commander-format games so the CommanderDamage HUD
        /// renders; empty in non-Commander formats (JIT short-circuit).
        #[serde(default)]
        derived: engine::game::derived_views::DerivedViews,
        /// Viewer-scoped interactive opportunities derived from the same
        /// authoritative state as this filtered snapshot.
        viewer_interaction: engine::types::interaction::ViewerInteraction,
        /// Included for joiners so they can persist the token for reconnection,
        /// and for a draft seat attached to its match game, as that seat's own
        /// Full credential. Omitted (None) for hosts (who get it via
        /// GameCreated) and other reconnects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player_token: Option<String>,
        /// The exact Full identity associated with this state stream. It is
        /// omitted only for wire-compatible non-Full producers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        /// Engine events produced by `start_game` — currently the d20
        /// first-player contest (`StartingPlayerContest`) event. Populated ONLY
        /// on the initial post-start broadcast; empty for late joiners and
        /// reconnects (a reconnecting player must not re-see the contest). The
        /// contest is public (no `visibility.rs` redaction), so it goes to every
        /// seat. `serde(default)` keeps this back-compat for older clients.
        #[serde(default)]
        events: ClientEvents,
        /// Turn boundaries this session currently offers as rollback targets.
        /// Populated here as well as on `StateUpdate` so a reconnect mid-game
        /// sees the list immediately rather than waiting for the next action.
        /// Empty for every deployment except a `SingleUser` sidecar.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rewind_targets: Vec<RewindOption>,
    },
    StateUpdate {
        /// The exact Full identity associated with this state stream. It is
        /// omitted only for wire-compatible non-Full producers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        /// Monotonic server-authored snapshot revision. Reused for read-only
        /// snapshots and advanced only by authoritative state transitions.
        state_revision: u64,
        /// Boxed for the same stack-size reason as `GameStarted::state`.
        state: ClientState,
        events: ClientEvents,
        #[serde(default)]
        legal_actions: Vec<GameAction>,
        #[serde(default)]
        auto_pass_recommended: bool,
        /// Ordered CR 116.2c offers projected by the engine for direct rendering.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        end_continuous_effect_offers: Vec<GameAction>,
        /// Exact engine-authored actions for the deterministic mana-payment shortcut.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mana_payment_shortcut_actions: Vec<GameAction>,
        #[serde(default)]
        eliminated_players: Vec<PlayerId>,
        #[serde(default, skip_serializing_if = "ClientLog::is_empty")]
        log_entries: ClientLog,
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        spell_costs: HashMap<ObjectId, ManaCost>,
        /// Per-card grouping of `legal_actions` keyed by `GameAction::source_object()`.
        /// Empty for non-actors.
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        legal_actions_by_object: HashMap<ObjectId, Vec<ObjectActionPayload>>,
        /// CR 118.3: per-object "can't pay this cost right now" read-out.
        /// Acting-player-scoped and empty for non-actors, exactly like
        /// `legal_actions_by_object` above. Display only — never dispatchable.
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        activation_block_reasons: HashMap<ObjectId, Vec<AbilityBlockEntry>>,
        /// Engine-authored presentation projections for this state snapshot.
        /// See `engine::game::derived_views::DerivedViews`. Always populated
        /// by server construction sites — the `#[serde(default)]` exists
        /// only for wire-format forward compatibility, never as an intended
        /// silent fallback (CLAUDE.md: engine owns all logic).
        #[serde(default)]
        derived: engine::game::derived_views::DerivedViews,
        /// Viewer-scoped interactive opportunities derived from the same
        /// authoritative state as this filtered snapshot.
        viewer_interaction: engine::types::interaction::ViewerInteraction,
        /// Turn boundaries this session currently offers as rollback targets,
        /// published alongside the state they describe rather than out of band.
        /// Empty for every deployment except a `SingleUser` sidecar.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rewind_targets: Vec<RewindOption>,
        /// Whether this state revision resulted from a spoken payment or lapse.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        saying: bool,
    },
    ActionRejected {
        rejection: ActionRejection,
    },
    /// An operational failure while processing one submitted game action or
    /// interaction. This deliberately carries no engine-rejection DTO.
    ActionFailed {
        message: String,
    },
    /// A request outside the engine game-action boundary was refused. This is
    /// deliberately prose: takeback and match-lifecycle requests have no
    /// engine action/rejection provenance to expose. A draft seat's reattach
    /// whose match game cannot be attached is answered `Reconnected` first,
    /// then this frame naming the match's refusal; it settles no command.
    RequestRejected {
        reason: String,
    },
    /// Confirms an authenticated action that intentionally produced no state
    /// transition. The submitting adapter resolves its pending request without
    /// caching or publishing a replacement snapshot.
    ActionNoOp,
    /// Sent in place of a `GameStarted` or `StateUpdate` over the frame bound.
    /// The action it answers applied; only its state was not delivered.
    StateWithheld {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        state_revision: u64,
        withheld: WithheldFrame,
        reason: String,
        /// Whether this withheld revision resulted from a spoken payment or lapse.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        saying: bool,
    },
    /// Acknowledges a host-authorized permanent game cleanup.
    GameAbandoned {
        game_code: String,
    },
    /// Mana sources the engine's automatic payment path would use for one
    /// `PreviewManaPayment` request. Sent only to the requesting player.
    ManaPaymentPreview {
        request_id: u64,
        source_ids: Vec<ObjectId>,
    },
    ManaPaymentPreviewRejected {
        request_id: u64,
        rejection: ActionRejection,
    },
    /// Requester-only operational failure for a mana-payment preview.
    ManaPaymentPreviewFailed {
        request_id: u64,
        message: String,
    },
    /// Host-only trusted engine persistence snapshot. This deliberately
    /// contains no server-session metadata or player reconnect tokens.
    AuthoritativeStateExport {
        state: String,
    },
    /// Requester-only operational or authorization failure for an
    /// authoritative-state export.
    AuthoritativeStateExportFailed {
        message: String,
    },
    /// Requester-only answer to `ClientMessage::SayPhraseExpiry`: the live
    /// timed spoken payment the host must time, if any.
    SayPhraseExpiry {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<SayPhraseExpiryTarget>,
    },
    /// Requester-only operational or authorization failure for
    /// `ClientMessage::SayPhraseExpiry`.
    SayPhraseExpiryFailed {
        request_id: u64,
        message: String,
    },
    /// Answer to a `PreviewInteraction` request, carrying the engine's own DTO —
    /// including its `Rejected` status, so there is no `*Rejected` sibling. Sent
    /// only to the requesting player.
    InteractionPreview {
        preview: InteractionPreview,
    },
    /// Correlated operational failure for an interaction preview: the session
    /// could not be reached, was interlocked, or the socket is no longer
    /// current. Never `Error`, which the native client treats as a session
    /// teardown.
    InteractionPreviewFailed {
        request_id: PreviewRequestId,
        message: String,
    },
    OpponentDisconnected {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        grace_seconds: u32,
        #[serde(default)]
        player: Option<PlayerId>,
    },
    OpponentReconnected {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        #[serde(default)]
        player: Option<PlayerId>,
    },
    /// Every seat the table waits for, in seat order; replaces any earlier
    /// list.
    AwaitedSeats {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        seats: Vec<AwaitedSeat>,
    },
    GameOver {
        winner: Option<PlayerId>,
        reason: String,
        /// Present for ranked games where a two-player result produced
        /// rating changes for both seats.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ranked_result: Option<Vec<RankedPlayerResult>>,
    },
    /// A durable native AI driver failure. The referenced revision is the
    /// final authoritative state frame that must be delivered before clients
    /// surface the fault.
    AiDriverFault {
        fault: AiDriverFault,
    },
    /// Terminal-only bootstrap response. `None` means the exact keyed Full
    /// session has no prepared terminal artifact, so the caller may attempt
    /// its ordinary reconnect path on a separate socket.
    TerminalBootstrapResult {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<CurrentTerminalDelivery>,
    },
    /// Terminal-only capability read response.
    TerminalResult {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<CurrentTerminalDelivery>,
    },
    /// Terminal-only acknowledgement receipt.
    TerminalDeliveryAcknowledged {
        delivery_id: TerminalDeliveryId,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<ServerErrorCode>,
    },
    LobbyUpdate {
        games: Vec<LobbyGame>,
    },
    LobbyGameAdded {
        game: LobbyGame,
    },
    /// Broadcast when an existing lobby entry's mutable state changes
    /// (e.g. `current_players` ticks up as a guest joins). Lets clients
    /// refresh a single row without a full `LobbyUpdate` resync.
    LobbyGameUpdated {
        game: LobbyGame,
    },
    LobbyGameRemoved {
        game_code: String,
    },
    PlayerCount {
        count: u32,
    },
    PasswordRequired {
        game_code: String,
    },
    /// Read-only response describing how a typed-code join should be routed.
    /// Returned by `LookupJoinTarget` on both Full and LobbyOnly servers.
    JoinTargetInfo {
        game_code: String,
        is_p2p: bool,
        #[serde(default)]
        format_config: Option<FormatConfig>,
        #[serde(default)]
        match_config: MatchConfig,
        player_count: u8,
        filled_seats: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_expires_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft_metadata: Option<DraftLobbyMetadata>,
    },
    PlayerSlotsUpdate {
        slots: Vec<PlayerSlotInfo>,
    },
    Conceded {
        player: PlayerId,
    },
    Emote {
        from_player: PlayerId,
        emote: String,
    },
    /// Live click counters of the running contest, sent between full state
    /// transitions (display only — the counts never decide the winner).
    ContestProgress {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_key: Option<FullSessionKey>,
        /// The contest these counters belong to; a client ignores any other.
        contest: u64,
        clicks: Vec<(PlayerId, u32)>,
    },
    TimerUpdate {
        player: PlayerId,
        remaining_seconds: u32,
    },
    Pong {
        timestamp: u64,
    },
    /// Sent by a `LobbyOnly` server in response to `JoinGameWithPassword`.
    /// Hands the guest the host's PeerJS peer ID and room metadata so the
    /// guest can dial the host directly; the server never touches game
    /// state in this mode. `filled_seats` and `player_count` let the guest
    /// refuse to dial a full room without paying a P2P handshake.
    PeerInfo {
        game_code: String,
        host_peer_id: String,
        #[serde(default)]
        format_config: Option<FormatConfig>,
        #[serde(default)]
        match_config: MatchConfig,
        player_count: u8,
        filled_seats: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reservation_token: Option<String>,
    },
    /// The accepted result of one native draft command, sent only to the
    /// socket that sent it and carrying that command's own id.
    DraftCommandAccepted {
        request_id: DraftRequestId,
        result: DraftCommandResult,
    },
    /// The refusal of one native draft command, sent only to the socket that
    /// sent it and carrying that command's own id, whether the command was
    /// refused before dispatch or in it.
    DraftCommandRefused {
        request_id: DraftRequestId,
        refusal: DraftCommandRefusal,
    },
    /// An unsolicited draft view: the pod's fan-out after a change. It
    /// carries no request id and never acknowledges a command; a command's
    /// outcome is only its `DraftCommandAccepted` or `DraftCommandRefused`.
    DraftStateUpdate {
        view: draft_core::view::DraftPlayerView,
        /// The server's readings, read with `view`; every native seat's carrier holds them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readings: Option<NativeDraftReadings>,
        /// The server's clock reading when this frame was sent, through the
        /// pod's core clamp; absent on a pod whose core keeps no clock.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_now_ms: Option<u64>,
    },
    DraftMatchStart {
        match_id: String,
        round: u8,
        game_code: String,
        /// Exact identity of the spawned Full session. The client accepts the
        /// following `GameStarted` only when it carries this same key.
        full_key: FullSessionKey,
        /// Stable draft-seat credential used to reattach this socket. The Full
        /// game token is derived from the pairing and reaches the seat only in
        /// its own following `GameStarted`.
        player_token: String,
        your_player: PlayerId,
        opponent_name: String,
        /// The opponent's player in the Full game.
        opponent_player: PlayerId,
    },
    DraftTimerSync {
        remaining_ms: u32,
    },
    DraftOver {
        standings: Vec<draft_core::view::StandingEntry>,
    },
    DraftSpectatorView {
        view: draft_core::view::SpectatorDraftView,
        /// The server's clock reading when this frame was sent, through the
        /// pod's core clamp; absent on a pod whose core keeps no clock.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_now_ms: Option<u64>,
    },
    /// GH #1507: a human player has requested a takeback. Sent to every
    /// connected seat (including the requester) so the UI can prompt the
    /// other human players for approval.
    TakebackRequested {
        requester: PlayerId,
        requester_name: String,
        /// The seats asked to approve; the UI offers Approve/Decline only to them.
        voters: Vec<PlayerId>,
    },
    /// The pending takeback vote ended, for `resolution`'s reason. On
    /// `approved`, a `StateUpdate` carrying the rolled-back state is sent to
    /// every seat immediately before this message.
    TakebackResolved {
        resolution: TakebackResolution,
        /// The player whose response concluded the request: the decliner,
        /// or the requester on self-cancel. `None` when every human seat
        /// approved without a final distinguished responder (e.g. the
        /// requester was the sole human seat).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_by: Option<PlayerId>,
    },

    // --- Tournament organizer ---------------------------------------------
    //
    // Mirrors of `lobby_broker::LobbyServerMessage`'s tournament variants.
    // `TournamentCreated`/`TournamentJoined` are the only two carrying a
    // token, and both are point replies to the caller who just earned it;
    // every broadcast variant carries only token-free views.
    TournamentCreated {
        code: String,
        organizer_token: String,
        /// When `organizer_token` stops being accepted, in epoch
        /// milliseconds. Mirrors
        /// [`lobby_broker::LobbyServerMessage::TournamentCreated`]'s, in the
        /// same position — the position is load-bearing, see the client-mirror
        /// note above.
        expires_at_ms: u64,
        view: TournamentView,
    },
    TournamentJoined {
        code: String,
        player_token: String,
        /// When `player_token` stops being accepted, in epoch milliseconds.
        expires_at_ms: u64,
        view: TournamentView,
    },
    TournamentUpdate {
        code: String,
        view: TournamentView,
    },
    TournamentRemoved {
        code: String,
    },
    TournamentListUpdate {
        tournaments: Vec<TournamentSummary>,
    },
    /// Requester-only acknowledgement of one gated tournament action, carrying
    /// the correlator the caller minted. Mirrors
    /// [`lobby_broker::LobbyServerMessage::TournamentActionAck`]. Carries no
    /// token: the caller already holds the one that authorized the action.
    TournamentActionAck {
        request_id: TournamentRequestId,
        code: String,
        view: TournamentView,
    },
    /// Requester-only refusal of one gated tournament action. Mirrors
    /// [`lobby_broker::LobbyServerMessage::TournamentActionRejected`].
    TournamentActionRejected {
        request_id: TournamentRequestId,
        message: String,
    },
    /// Point reply carrying a freshly rotated credential. Mirrors
    /// [`lobby_broker::LobbyServerMessage::TournamentCredentialRenewed`].
    TournamentCredentialRenewed {
        code: String,
        role: TournamentRole,
        token: String,
        expires_at_ms: u64,
    },
    /// Point reply to an authenticated `ClaimHostedSeat`: the seat credential
    /// of the entrant's live hosted game. It is sent only to the claimant,
    /// never broadcast, because `player_token` is the game seat's secret. The
    /// client attaches with the ordinary `Reconnect { game_code, player_token,
    /// full_key }`. The seat was started by the server with the entrant's
    /// submitted deck, so there is nothing to join and no deck to send.
    HostedSeatGranted {
        /// The claim's own correlator.
        request_id: TournamentRequestId,
        code: String,
        pairing_id: lobby_broker::tournament::PairingId,
        game_code: String,
        /// Exact identity of the hosted Full session, echoed back in
        /// `Reconnect`. Clients never derive it from the game code.
        full_key: FullSessionKey,
        player_token: String,
        your_player: PlayerId,
    },
    /// Point reply refusing a `ClaimHostedSeat`. Mirrors
    /// [`lobby_broker::LobbyServerMessage::HostedSeatRefused`].
    HostedSeatRefused {
        request_id: TournamentRequestId,
        code: String,
        reason: String,
    },
}

impl ServerMessage {
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
            code: None,
        }
    }

    pub fn error_with_code(code: ServerErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
            code: Some(code),
        }
    }

    /// The accepted result of the native draft command `request_id` names.
    pub fn draft_accepted(request_id: DraftRequestId, result: DraftCommandResult) -> Self {
        Self::DraftCommandAccepted { request_id, result }
    }

    /// The refusal, with the server's reason, of the native draft command
    /// `request_id` names.
    pub fn draft_rejected(request_id: DraftRequestId, reason: impl Into<String>) -> Self {
        Self::DraftCommandRefused {
            request_id,
            refusal: DraftCommandRefusal::Rejected {
                reason: reason.into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::types::events::GameEvent;
    use engine::types::game_state::GameState;
    use engine::types::log::GameLogEntry;

    /// The sealed parts serialize exactly as the raw values they wrap.
    #[test]
    fn state_messages_keep_their_wire_shape() {
        let raw = GameState::new_two_player(42);
        let viewer_interaction =
            engine::game::interaction::derive_viewer_interaction(&raw, &raw, PlayerId(0));
        let filtered = engine::game::filter_state_for_viewer(&raw, PlayerId(0));
        let events = vec![GameEvent::GameStarted];
        let log = vec![GameLogEntry {
            seq: 0,
            game_number: 1,
            turn: 1,
            phase: engine::types::phase::Phase::PreCombatMain,
            category: engine::types::log::LogCategory::Game,
            segments: vec![engine::types::log::LogSegment::Text("started".to_string())],
            presentation: Default::default(),
            token_image_ref: None,
        }];
        let state_json = serde_json::to_string(&filtered).unwrap();
        let events_json = serde_json::to_string(&events).unwrap();
        let log_json = serde_json::to_string(&log).unwrap();
        let state = ClientState::for_tests(filtered);
        let events = ClientEvents::for_tests(events);

        let update = |log_entries: ClientLog| ServerMessage::StateUpdate {
            full_key: None,
            state_revision: 0,
            state: state.clone(),
            events: events.clone(),
            legal_actions: Vec::new(),
            auto_pass_recommended: false,
            end_continuous_effect_offers: Vec::new(),
            mana_payment_shortcut_actions: Vec::new(),
            eliminated_players: Vec::new(),
            log_entries,
            spell_costs: HashMap::new(),
            legal_actions_by_object: HashMap::new(),
            activation_block_reasons: HashMap::new(),
            derived: Default::default(),
            viewer_interaction: viewer_interaction.clone(),
            rewind_targets: Vec::new(),
            saying: false,
        };
        let with_log = serde_json::to_string(&update(ClientLog::for_tests(log))).unwrap();
        let without_log = serde_json::to_string(&update(ClientLog::default())).unwrap();
        let started = serde_json::to_string(&ServerMessage::GameStarted {
            state_revision: 0,
            state: state.clone(),
            your_player: PlayerId(0),
            opponent_name: None,
            player_names: Vec::new(),
            legal_actions: Vec::new(),
            auto_pass_recommended: false,
            end_continuous_effect_offers: Vec::new(),
            mana_payment_shortcut_actions: Vec::new(),
            spell_costs: HashMap::new(),
            legal_actions_by_object: HashMap::new(),
            activation_block_reasons: HashMap::new(),
            derived: Default::default(),
            viewer_interaction: viewer_interaction.clone(),
            player_token: None,
            full_key: None,
            events: events.clone(),
            rewind_targets: Vec::new(),
        })
        .unwrap();

        assert!(with_log.contains(&format!(
            "\"state\":{state_json},\"events\":{events_json},\"legal_actions\""
        )));
        assert!(with_log.contains(&format!("\"log_entries\":{log_json}")));
        assert!(!without_log.contains("\"log_entries\""));
        assert!(started.contains(&format!("\"state\":{state_json},\"your_player\"")));
        assert!(started.contains(&format!("\"events\":{events_json}")));
        for text in [&with_log, &without_log, &started] {
            serde_json::from_str::<ServerMessage>(text).expect("message decodes");
        }
    }
    use crate::session::AiDriverFailure;
    use engine::types::ability::{TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef};
    use engine::types::format::GameFormat;
    use engine::types::game_state::ProductionOverride;
    use engine::types::identifiers::ObjectIncarnationRef;
    use engine::types::mana::{
        ManaSourceOutput, ManaSourcePenalty, ManaSourceQuantity, ManaSourceSelection, ManaType,
        TapsForManaSelection,
    };
    use serde_json::Value;

    fn load_fixture(path: &str) -> Value {
        serde_json::from_str(path).unwrap()
    }

    #[test]
    fn client_message_create_game_roundtrips() {
        let msg = ClientMessage::CreateGame {
            deck: DeckData {
                main_deck: vec!["Lightning Bolt".to_string(); 4],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateGame { deck } => {
                assert_eq!(deck.main_deck.len(), 4);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_join_game_roundtrips() {
        let msg = ClientMessage::JoinGame {
            game_code: "ABC123".to_string(),
            deck: DeckData {
                main_deck: vec!["Forest".to_string()],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::JoinGame { game_code, .. } => {
                assert_eq!(game_code, "ABC123");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_action_roundtrips() {
        let action = GameAction::TapLandForMana {
            selection: ManaSourceSelection {
                source: ObjectIncarnationRef::of(ObjectId(7), 3),
                ability_index: None,
                mana_type: ManaType::Green,
                output: engine::types::mana::ManaSourceOutput::Concrete(ManaType::Green),
                atomic_combination: None,
                restrictions: Vec::new(),
                penalty: ManaSourcePenalty::None,
                taps_for_mana: vec![TapsForManaSelection {
                    source: ObjectIncarnationRef::of(ObjectId(9), 2),
                    occurrence: TriggerDefinitionOccurrenceRef::Printed {
                        base_set: TriggerBaseSetInstanceRef::INITIAL,
                        printed_index: 0,
                    },
                    production_override: ProductionOverride::SingleColor(ManaType::Red),
                }],
            },
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        };
        let msg = ClientMessage::Action {
            action: action.clone(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::Action {
                action: restored_action,
            } => {
                assert_eq!(restored_action, action);
            }
            _ => panic!("wrong variant"),
        }

        // CR 605.3a + CR 602.2b: a Manual land tap carries its mode on the wire;
        // Auto is omitted, so only this case shows the mode survives.
        let GameAction::TapLandForMana { selection, .. } = action.clone() else {
            unreachable!("fixture action is a land-mana selection");
        };
        let manual = GameAction::TapLandForMana {
            selection,
            payment_mode: engine::types::game_state::CastPaymentMode::Manual,
        };
        let json = serde_json::to_string(&ClientMessage::Action {
            action: manual.clone(),
        })
        .unwrap();
        assert!(
            json.contains(r#""payment_mode":{"type":"Manual"}"#),
            "Manual is written: {json}"
        );
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::Action {
                action: restored_action,
            } => assert_eq!(restored_action, manual),
            _ => panic!("wrong variant"),
        }

        let GameAction::TapLandForMana { selection, .. } = action else {
            unreachable!("fixture action is a land-mana selection");
        };
        let generic = GameAction::ActivateManaSource { selection };
        let json = serde_json::to_string(&ClientMessage::Action {
            action: generic.clone(),
        })
        .unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::Action {
                action: restored_action,
            } => assert_eq!(restored_action, generic),
            _ => panic!("wrong variant"),
        }

        let GameAction::ActivateManaSource { mut selection } = generic else {
            unreachable!("fixture action is a generic mana-source selection");
        };
        selection.ability_index = Some(0);
        selection.penalty = ManaSourcePenalty::Sacrifices;
        selection.taps_for_mana.clear();
        for quantity in [ManaSourceQuantity::Fixed(3), ManaSourceQuantity::Variable] {
            selection.output = ManaSourceOutput::DeferredColorChoice { quantity };
            selection.mana_type = ManaType::Colorless;
            let msg = ClientMessage::Action {
                action: GameAction::ActivateManaSource {
                    selection: selection.clone(),
                },
            };
            let json = serde_json::to_string(&msg).unwrap();
            let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
            let ClientMessage::Action { action } = parsed else {
                panic!("wrong variant");
            };
            assert_eq!(
                action,
                GameAction::ActivateManaSource {
                    selection: selection.clone()
                }
            );
        }
    }

    #[test]
    fn client_message_mana_payment_preview_roundtrips() {
        let msg = ClientMessage::PreviewManaPayment {
            request_id: 7,
            action: GameAction::PassPriority,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::PreviewManaPayment { request_id, action } => {
                assert_eq!(request_id, 7);
                assert_eq!(action, GameAction::PassPriority);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn authoritative_state_export_messages_roundtrip() {
        let request = ClientMessage::ExportAuthoritativeState;
        let request_json = serde_json::to_string(&request).unwrap();
        assert!(matches!(
            serde_json::from_str::<ClientMessage>(&request_json).unwrap(),
            ClientMessage::ExportAuthoritativeState
        ));

        let response = ServerMessage::AuthoritativeStateExport {
            state: "{\"state\":{}}".to_string(),
        };
        let response_json = serde_json::to_string(&response).unwrap();
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&response_json).unwrap(),
            ServerMessage::AuthoritativeStateExport { state } if state == "{\"state\":{}}"
        ));
    }

    #[test]
    fn server_message_mana_payment_preview_roundtrips() {
        let msg = ServerMessage::ManaPaymentPreview {
            request_id: 7,
            source_ids: vec![ObjectId(12)],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::ManaPaymentPreview {
                request_id,
                source_ids,
            } => {
                assert_eq!(request_id, 7);
                assert_eq!(source_ids, vec![ObjectId(12)]);
            }
            _ => panic!("wrong variant"),
        }
    }

    fn preview_request() -> InteractionPreviewRequest {
        use engine::types::interaction::{InteractionChoiceId, InteractionId, InteractionResponse};
        InteractionPreviewRequest {
            request_id: PreviewRequestId("req-1".to_string()),
            interaction_id: InteractionId("interaction-1".to_string()),
            response: InteractionResponse::Choose {
                choice_id: InteractionChoiceId("a".to_string()),
            },
        }
    }

    /// Row 7's full-game leg. The known tag is the positive control on the
    /// identical decoder in the same test: without it, the `Err` below would
    /// be indistinguishable from a decoder that rejects everything.
    #[test]
    fn client_message_interaction_preview_roundtrips_and_an_unknown_tag_is_a_benign_err() {
        let request = preview_request();
        let json = serde_json::to_string(&ClientMessage::PreviewInteraction {
            request: request.clone(),
        })
        .unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::PreviewInteraction { request: restored } => {
                assert_eq!(restored, request);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // The cross-language contract the three adapters send against:
        // `ClientMessage` carries no `rename_all`, so `data` is snake_case
        // while the engine DTO inside it is camelCase.
        assert_eq!(
            json,
            r#"{"type":"PreviewInteraction","data":{"request":{"requestId":"req-1","interactionId":"interaction-1","response":{"type":"choose","data":{"choiceId":"a"}}}}}"#
        );

        // The decode loop answers this `Err` with `ServerMessage::error` and
        // continues; a peer that does not know the new tag degrades to phase
        // 7's rendering rather than losing its session.
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"type":"PreviewInteractionFromTheFuture","data":{}}"#
        )
        .is_err());
    }

    #[test]
    fn server_message_interaction_preview_roundtrips() {
        use engine::types::interaction::{
            InteractionOutcomeCode, InteractionPreviewStatus, InteractionProgress,
            InteractionSummaryCode,
        };
        let request = preview_request();
        let preview = InteractionPreview {
            request_id: request.request_id.clone(),
            interaction_id: request.interaction_id.clone(),
            status: InteractionPreviewStatus::Confirmable,
            progress: InteractionProgress {
                confirmable: true,
                ..InteractionProgress::default()
            },
            outcome: InteractionOutcomeCode::Advanced,
            summaries: vec![InteractionSummaryCode::ConfirmAvailable],
            shortcut_preview: None,
        };

        let json = serde_json::to_string(&ServerMessage::InteractionPreview {
            preview: preview.clone(),
        })
        .unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::InteractionPreview { preview: restored } => {
                assert_eq!(restored, preview);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // The failure frame is correlated: the adapter keys its pending map on
        // this field, so an uncorrelated frame would leave a promise hanging.
        // `ServerMessage` carries no `rename_all`, so this field is snake_case
        // on the wire while the DTO inside `InteractionPreview` is camelCase.
        let failed = serde_json::to_string(&ServerMessage::InteractionPreviewFailed {
            request_id: request.request_id.clone(),
            message: "preview lookup failed".to_string(),
        })
        .unwrap();
        assert_eq!(
            failed,
            r#"{"type":"InteractionPreviewFailed","data":{"request_id":"req-1","message":"preview lookup failed"}}"#
        );
        match serde_json::from_str::<ServerMessage>(&failed).unwrap() {
            ServerMessage::InteractionPreviewFailed {
                request_id,
                message,
            } => {
                assert_eq!(request_id, request.request_id);
                assert_eq!(message, "preview lookup failed");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn meld_actions_roundtrip() {
        use engine::game::combat::AttackTarget;
        use engine::types::identifiers::ObjectId;

        for action in [
            GameAction::ChooseMeldPair {
                source_id: ObjectId(10),
                partner_id: ObjectId(11),
            },
            GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Battle(ObjectId(12)),
            },
        ] {
            let json = serde_json::to_string(&ClientMessage::Action {
                action: action.clone(),
            })
            .unwrap();
            let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(parsed, ClientMessage::Action { action: parsed_action } if parsed_action == action)
            );
        }
    }

    #[test]
    fn server_message_game_created_roundtrips() {
        let msg = ServerMessage::GameCreated {
            game_code: "XYZ789".to_string(),
            player_token: "abc123def456".to_string(),
            full_key: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::GameCreated {
                game_code,
                player_token,
                full_key,
            } => {
                assert_eq!(game_code, "XYZ789");
                assert_eq!(player_token, "abc123def456");
                assert!(full_key.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_game_over_roundtrips() {
        let msg = ServerMessage::GameOver {
            winner: Some(PlayerId(1)),
            reason: "opponent conceded".to_string(),
            ranked_result: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::GameOver {
                winner,
                reason,
                ranked_result,
            } => {
                assert_eq!(winner, Some(PlayerId(1)));
                assert_eq!(reason, "opponent conceded");
                assert!(ranked_result.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_ai_driver_fault_roundtrips_with_client_wire_keys() {
        let msg = ServerMessage::AiDriverFault {
            fault: AiDriverFault {
                id: 7,
                after_state_revision: 3,
                cause: AiDriverFailure::ActionSafetyCapReached { limit: 200 },
            },
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["type"], "AiDriverFault");
        assert_eq!(json["data"]["fault"]["id"], 7);
        assert_eq!(json["data"]["fault"]["after_state_revision"], 3);
        assert_eq!(
            json["data"]["fault"]["cause"]["ActionSafetyCapReached"]["limit"],
            200
        );

        let parsed: ServerMessage = serde_json::from_value(json).unwrap();
        assert!(matches!(
            parsed,
            ServerMessage::AiDriverFault {
                fault: AiDriverFault {
                    id: 7,
                    after_state_revision: 3,
                    cause: AiDriverFailure::ActionSafetyCapReached { limit: 200 },
                },
            }
        ));
    }

    #[test]
    fn terminal_bootstrap_request_roundtrips_with_exact_full_key() {
        let msg = ClientMessage::BootstrapTerminalDelivery {
            request: TerminalBootstrapRequest {
                key: FullSessionKey {
                    game_code: "TERM01".to_string(),
                    generation: 4,
                },
                player_token: "pre-terminal-token".to_string(),
                request_id: "retry-1".to_string(),
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::BootstrapTerminalDelivery { request } => {
                assert_eq!(request.key.game_code, "TERM01");
                assert_eq!(request.key.generation, 4);
                assert_eq!(request.request_id, "retry-1");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn terminal_delivery_response_roundtrips() {
        let msg = ServerMessage::TerminalBootstrapResult {
            delivery: Some(CurrentTerminalDelivery {
                key: FullSessionKey {
                    game_code: "TERM01".to_string(),
                    generation: 4,
                },
                terminal_revision: 9,
                delivery_id: TerminalDeliveryId("delivery-0".to_string()),
                credential: TerminalCredential("credential".to_string()),
                display: TerminalMatchDisplay {
                    winner: Some(PlayerId(1)),
                    reason: "Match conceded".to_string(),
                    ranked_result: None,
                },
                final_view: Some(
                    serde_json::value::RawValue::from_string(
                        r#"{"turn_number":7,"derived":{"unique_authorized_submitter":1}}"#
                            .to_string(),
                    )
                    .unwrap(),
                ),
            }),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""terminalRevision":9"#));
        assert!(json.contains(r#""deliveryId":"delivery-0""#));
        assert!(json.contains(
            r#""finalView":{"turn_number":7,"derived":{"unique_authorized_submitter":1}}"#
        ));
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::TerminalBootstrapResult {
                delivery: Some(delivery),
            } => {
                assert_eq!(delivery.key.generation, 4);
                assert_eq!(delivery.terminal_revision, 9);
                assert_eq!(delivery.delivery_id.0, "delivery-0");
                assert_eq!(
                    delivery.final_view.as_ref().unwrap().get(),
                    r#"{"turn_number":7,"derived":{"unique_authorized_submitter":1}}"#
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_tagged_json_format() {
        let msg = ServerMessage::OpponentReconnected {
            full_key: None,
            player: None,
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["type"], "OpponentReconnected");
    }

    #[test]
    fn client_message_subscribe_lobby_roundtrips() {
        let msg = ClientMessage::SubscribeLobby;
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::SubscribeLobby));
    }

    #[test]
    fn client_message_unsubscribe_lobby_roundtrips() {
        let msg = ClientMessage::UnsubscribeLobby;
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::UnsubscribeLobby));
    }

    #[test]
    fn client_message_create_game_with_settings_roundtrips() {
        let msg = ClientMessage::CreateGameWithSettings {
            deck: DeckData {
                main_deck: vec!["Forest".to_string()],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
            display_name: "Alice".to_string(),
            public: true,
            password: Some("secret".to_string()),
            timer_seconds: Some(60),
            player_count: 4,
            match_config: MatchConfig::default(),
            ai_seats: vec![],
            format_config: None,
            room_name: Some("Friday Night Commander".to_string()),
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: None,
            booster_pack_pool: Some(vec![
                "Cube Card".into(),
                "Cube Card".into(),
                "Undealt sentinel".into(),
            ]),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings {
                display_name,
                public,
                password,
                timer_seconds,
                player_count,
                match_config,
                room_name,
                booster_pack_pool,
                ..
            } => {
                assert_eq!(display_name, "Alice");
                assert!(public);
                assert_eq!(password, Some("secret".to_string()));
                assert_eq!(timer_seconds, Some(60));
                assert_eq!(player_count, 4);
                assert_eq!(match_config, MatchConfig::default());
                assert_eq!(room_name, Some("Friday Night Commander".to_string()));
                assert_eq!(
                    booster_pack_pool,
                    Some(vec![
                        "Cube Card".into(),
                        "Cube Card".into(),
                        "Undealt sentinel".into()
                    ])
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_missing_match_config_defaults_to_bo1() {
        let json = r#"{
          "type":"CreateGameWithSettings",
          "data":{
            "deck":{"main_deck":["Forest"],"sideboard":[]},
            "display_name":"Alice",
            "public":true,
            "password":null,
            "timer_seconds":null,
            "player_count":2
          }
        }"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { match_config, .. } => {
                assert_eq!(match_config, MatchConfig::default());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_join_game_with_password_roundtrips() {
        let msg = ClientMessage::JoinGameWithPassword {
            game_code: "ABC123".to_string(),
            deck: DeckData {
                main_deck: vec!["Forest".to_string()],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
            display_name: "Bob".to_string(),
            password: None,
            reservation_token: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::JoinGameWithPassword {
                game_code,
                display_name,
                password,
                ..
            } => {
                assert_eq!(game_code, "ABC123");
                assert_eq!(display_name, "Bob");
                assert_eq!(password, None);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_lookup_join_target_roundtrips() {
        let msg = ClientMessage::LookupJoinTarget {
            game_code: "ABC123".to_string(),
            password: Some("pw".to_string()),
            reserve: false,
            display_name: None,
            release_reservation_token: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::LookupJoinTarget {
                game_code,
                password,
                reserve,
                display_name,
                release_reservation_token,
            } => {
                assert_eq!(game_code, "ABC123");
                assert_eq!(password, Some("pw".to_string()));
                assert!(!reserve);
                assert_eq!(display_name, None);
                assert_eq!(release_reservation_token, None);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_concede_roundtrips() {
        let msg = ClientMessage::Concede;
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::Concede));
    }

    #[test]
    fn client_message_concede_match_roundtrips_without_authority_payload() {
        let json = serde_json::to_string(&ClientMessage::ConcedeMatch).unwrap();
        assert_eq!(json, r#"{"type":"ConcedeMatch"}"#);
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::ConcedeMatch));
    }

    #[test]
    fn client_message_abandon_game_roundtrips() {
        let json = serde_json::to_string(&ClientMessage::AbandonGame).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::AbandonGame));
    }

    #[test]
    fn session_attached_roundtrips_with_only_its_own_token() {
        let msg = ServerMessage::SessionAttached {
            game_code: "ABC123".to_string(),
            player_id: PlayerId(1),
            player_token: "token".to_string(),
            full_key: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::SessionAttached {
                game_code,
                player_id,
                player_token,
                full_key,
            } => {
                assert_eq!(game_code, "ABC123");
                assert_eq!(player_id, PlayerId(1));
                assert_eq!(player_token, "token");
                assert!(full_key.is_none());
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn client_message_emote_roundtrips() {
        let msg = ClientMessage::Emote {
            emote: "GG".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::Emote { emote } => assert_eq!(emote, "GG"),
            _ => panic!("wrong variant"),
        }
    }

    mod emote_guard_tests {
        use crate::emote_guard::{guard_emote, MAX_EMOTE_LEN};

        #[test]
        fn emote_accepts_valid_text() {
            assert!(guard_emote("GG").is_ok());
        }

        #[test]
        fn emote_rejects_oversized_text() {
            let err = guard_emote(&"a".repeat(MAX_EMOTE_LEN + 1)).unwrap_err();
            assert!(err.contains("emote"));
        }
    }

    #[test]
    fn server_message_game_started_with_opponent_name_roundtrips() {
        let state = GameState::new_two_player(42);
        let action = GameAction::PassPriority;
        let end_offer = GameAction::EndContinuousEffect {
            group: engine::types::game_state::EndEffectGroupId(8),
            source_name: "Calming Licid".to_string(),
            cost: ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::White],
                generic: 0,
            },
        };
        let interaction_action_id = engine::game::interaction::interaction_action_id(&action);
        let viewer_interaction =
            engine::game::interaction::derive_viewer_interaction(&state, &state, PlayerId(0));
        let msg = ServerMessage::GameStarted {
            state_revision: 0,
            state: ClientState::for_tests(engine::game::filter_state_for_viewer(
                &state,
                PlayerId(0),
            )),
            your_player: PlayerId(0),
            opponent_name: Some("Opponent".to_string()),
            player_names: vec!["Me".to_string(), "Opponent".to_string()],
            legal_actions: vec![action.clone()],
            auto_pass_recommended: false,
            end_continuous_effect_offers: vec![end_offer.clone()],
            mana_payment_shortcut_actions: vec![],
            spell_costs: HashMap::new(),
            legal_actions_by_object: HashMap::from([(
                engine::types::identifiers::ObjectId(7),
                vec![engine::game::interaction::ObjectActionPayload {
                    action,
                    interaction_action_id: interaction_action_id.clone(),
                }],
            )]),
            activation_block_reasons: HashMap::new(),
            derived: Default::default(),
            viewer_interaction: viewer_interaction.clone(),
            player_token: None,
            full_key: None,
            events: Default::default(),
            rewind_targets: vec![],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::GameStarted {
                your_player,
                opponent_name,
                player_names,
                legal_actions,
                end_continuous_effect_offers,
                legal_actions_by_object,
                viewer_interaction: decoded_viewer_interaction,
                ..
            } => {
                assert_eq!(your_player, PlayerId(0));
                assert_eq!(opponent_name, Some("Opponent".to_string()));
                assert_eq!(player_names.len(), 2);
                assert_eq!(legal_actions.len(), 1);
                assert_eq!(end_continuous_effect_offers, vec![end_offer]);
                assert_eq!(decoded_viewer_interaction, viewer_interaction);
                assert_eq!(
                    legal_actions_by_object[&engine::types::identifiers::ObjectId(7)][0]
                        .interaction_action_id,
                    interaction_action_id
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_game_started_without_opponent_name_roundtrips() {
        let state = GameState::new_two_player(42);
        let msg = ServerMessage::GameStarted {
            state_revision: 0,
            state: ClientState::for_tests(engine::game::filter_state_for_viewer(
                &state,
                PlayerId(1),
            )),
            your_player: PlayerId(1),
            opponent_name: None,
            player_names: vec![],
            legal_actions: vec![],
            auto_pass_recommended: false,
            end_continuous_effect_offers: vec![],
            mana_payment_shortcut_actions: vec![],
            spell_costs: HashMap::new(),
            legal_actions_by_object: HashMap::new(),
            activation_block_reasons: HashMap::new(),
            derived: Default::default(),
            viewer_interaction: engine::game::interaction::derive_viewer_interaction(
                &state,
                &state,
                PlayerId(1),
            ),
            player_token: None,
            full_key: None,
            events: Default::default(),
            rewind_targets: vec![],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::GameStarted {
                your_player,
                opponent_name,
                legal_actions,
                ..
            } => {
                assert_eq!(your_player, PlayerId(1));
                assert_eq!(opponent_name, None);
                assert!(legal_actions.is_empty());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_lobby_update_roundtrips() {
        let msg = ServerMessage::LobbyUpdate {
            games: vec![LobbyGame {
                game_code: "ABC123".to_string(),
                host_name: "Alice".to_string(),
                created_at: 1700000000,
                has_password: false,
                host_version: "0.1.11".to_string(),
                host_build_commit: "abc1234".to_string(),
                current_players: 1,
                max_players: 2,
                format: None,
                room_name: None,
                is_p2p: false,
                is_sandbox: false,
                is_ranked: false,
                draft_metadata: None,
            }],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::LobbyUpdate { games } => {
                assert_eq!(games.len(), 1);
                assert_eq!(games[0].game_code, "ABC123");
                assert_eq!(games[0].host_name, "Alice");
                assert!(!games[0].has_password);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_lobby_game_added_roundtrips() {
        let msg = ServerMessage::LobbyGameAdded {
            game: LobbyGame {
                game_code: "XYZ789".to_string(),
                host_name: "Bob".to_string(),
                created_at: 1700000000,
                has_password: true,
                host_version: "0.1.11".to_string(),
                host_build_commit: "abc1234".to_string(),
                current_players: 1,
                max_players: 2,
                format: None,
                room_name: None,
                is_p2p: true,
                is_sandbox: false,
                is_ranked: false,
                draft_metadata: None,
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::LobbyGameAdded { game } => {
                assert_eq!(game.game_code, "XYZ789");
                assert!(game.has_password);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_lobby_game_updated_roundtrips() {
        let msg = ServerMessage::LobbyGameUpdated {
            game: LobbyGame {
                game_code: "ABC123".to_string(),
                host_name: "Alice".to_string(),
                created_at: 1700000000,
                has_password: false,
                host_version: "0.1.11".to_string(),
                host_build_commit: "abc1234".to_string(),
                current_players: 2,
                max_players: 4,
                format: Some(GameFormat::Commander),
                room_name: Some("Board-wipe special".to_string()),
                is_p2p: false,
                is_sandbox: false,
                is_ranked: false,
                draft_metadata: None,
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::LobbyGameUpdated { game } => {
                assert_eq!(game.game_code, "ABC123");
                assert_eq!(game.current_players, 2);
                assert_eq!(game.max_players, 4);
                assert_eq!(game.format, Some(GameFormat::Commander));
                assert_eq!(game.room_name, Some("Board-wipe special".to_string()));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_lobby_game_removed_roundtrips() {
        let msg = ServerMessage::LobbyGameRemoved {
            game_code: "ABC123".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::LobbyGameRemoved { game_code } => {
                assert_eq!(game_code, "ABC123");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_player_count_roundtrips() {
        let msg = ServerMessage::PlayerCount { count: 42 };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::PlayerCount { count } => assert_eq!(count, 42),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_password_required_roundtrips() {
        let msg = ServerMessage::PasswordRequired {
            game_code: "ABC123".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::PasswordRequired { game_code } => {
                assert_eq!(game_code, "ABC123");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_conceded_roundtrips() {
        let msg = ServerMessage::Conceded {
            player: PlayerId(0),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::Conceded { player } => assert_eq!(player, PlayerId(0)),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_emote_roundtrips() {
        let msg = ServerMessage::Emote {
            from_player: PlayerId(1),
            emote: "Nice!".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::Emote { from_player, emote } => {
                assert_eq!(from_player, PlayerId(1));
                assert_eq!(emote, "Nice!");
            }
            _ => panic!("wrong variant"),
        }
    }

    /// `ContestClick` carries only a contest identity and a sequence number: no seat,
    /// timestamp or count for a client to forge. The exact wire shape is pinned because the TypeScript adapter
    /// (`ws-adapter.ts` `submitContestClick`) writes it by hand.
    #[test]
    fn client_message_contest_click_roundtrips_with_only_a_sequence() {
        let json =
            serde_json::to_string(&ClientMessage::ContestClick { contest: 3, seq: 7 }).unwrap();
        assert_eq!(
            json,
            r#"{"type":"ContestClick","data":{"contest":3,"seq":7}}"#
        );
        assert!(matches!(
            serde_json::from_str::<ClientMessage>(&json).unwrap(),
            ClientMessage::ContestClick { contest: 3, seq: 7 }
        ));
    }

    #[test]
    fn server_message_contest_progress_roundtrips() {
        let msg = ServerMessage::ContestProgress {
            full_key: None,
            contest: 3,
            clicks: vec![(PlayerId(0), 12), (PlayerId(1), 9)],
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            json,
            r#"{"type":"ContestProgress","data":{"contest":3,"clicks":[[0,12],[1,9]]}}"#
        );
        match serde_json::from_str::<ServerMessage>(&json).unwrap() {
            ServerMessage::ContestProgress { clicks, .. } => {
                assert_eq!(clicks, vec![(PlayerId(0), 12), (PlayerId(1), 9)]);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_timer_update_roundtrips() {
        let msg = ServerMessage::TimerUpdate {
            player: PlayerId(0),
            remaining_seconds: 30,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::TimerUpdate {
                player,
                remaining_seconds,
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(remaining_seconds, 30);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn ai_seat_request_roundtrips() {
        let req = AiSeatRequest {
            seat_index: 1,
            difficulty: AiDifficulty::Hard,
            deck_name: Some("Mono Red".to_string()),
            deck: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: AiSeatRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.seat_index, 1);
        assert_eq!(parsed.difficulty, AiDifficulty::Hard);
        assert_eq!(parsed.deck_name, Some("Mono Red".to_string()));
    }

    #[test]
    fn ai_seat_request_uses_camel_case_keys() {
        let req = AiSeatRequest {
            seat_index: 1,
            difficulty: AiDifficulty::Medium,
            deck_name: None,
            deck: None,
        };
        let json = serde_json::to_value(&req).unwrap();
        assert!(json.get("seatIndex").is_some());
        assert!(json.get("deckName").is_some());
        // Verify snake_case keys are NOT present
        assert!(json.get("seat_index").is_none());
        assert!(json.get("deck_name").is_none());
    }

    #[test]
    fn create_game_with_settings_ai_seats_roundtrips() {
        let msg = ClientMessage::CreateGameWithSettings {
            deck: DeckData {
                main_deck: vec!["Forest".to_string()],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
            display_name: "Host".to_string(),
            public: false,
            password: None,
            timer_seconds: None,
            player_count: 2,
            match_config: MatchConfig::default(),
            ai_seats: vec![AiSeatRequest {
                seat_index: 1,
                difficulty: AiDifficulty::VeryHard,
                deck_name: None,
                deck: None,
            }],
            format_config: None,
            room_name: None,
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: None,
            booster_pack_pool: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { ai_seats, .. } => {
                assert_eq!(ai_seats.len(), 1);
                assert_eq!(ai_seats[0].seat_index, 1);
                assert_eq!(ai_seats[0].difficulty, AiDifficulty::VeryHard);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn seat_mutation_deck_list_choice_roundtrips() {
        let msg = ClientMessage::SeatMutate {
            mutation: SeatMutation::SetKind {
                seat_index: 1,
                expected_kind: None,
                kind: SeatKind::Ai {
                    difficulty: AiDifficulty::Medium,
                    deck: DeckChoice::DeckList(Box::new(DeckData {
                        main_deck: vec!["Forest".to_string(); 60],
                        ..Default::default()
                    })),
                },
            },
        };

        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::SeatMutate {
                mutation:
                    SeatMutation::SetKind {
                        kind:
                            SeatKind::Ai {
                                deck: DeckChoice::DeckList(deck),
                                ..
                            },
                        ..
                    },
            } => {
                assert_eq!(deck.main_deck.len(), 60);
                assert_eq!(deck.main_deck[0], "Forest");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn decoded_conditional_seat_mutation_preserves_joined_human() {
        struct Resolver;
        impl seat_reducer::types::DeckResolver for Resolver {
            fn resolve(
                &self,
                _choice: &DeckChoice,
            ) -> Result<engine::game::deck_loading::PlayerDeckList, String> {
                Ok(Default::default())
            }
        }
        let context = seat_reducer::types::ReducerCtx {
            platform: phase_ai::config::Platform::Native,
            deck_resolver: &Resolver,
        };
        let mut state = seat_reducer::types::SeatState {
            seats: vec![SeatKind::HostHuman, SeatKind::JoinedHuman],
            tokens: vec!["host".to_string(), "guest".to_string()],
            format: engine::types::format::FormatConfig::standard(),
            game_started: false,
        };
        let mut frame = serde_json::json!({
            "type": "SeatMutate",
            "data": { "mutation": {
                "type": "SetKind",
                "data": {
                    "seatIndex": 1,
                    "kind": { "type": "Ai", "data": {
                        "difficulty": "Medium", "deck": { "type": "Random" }
                    }},
                    "expectedKind": { "type": "WaitingHuman" }
                }
            }}
        });
        let ClientMessage::SeatMutate { mutation } = serde_json::from_value(frame.clone()).unwrap()
        else {
            panic!("expected seat mutation");
        };
        crate::seat_mutation_wire_guard::guard_seat_mutation(&mutation).unwrap();
        let delta = seat_reducer::apply(&mut state, mutation, &context).unwrap();
        assert_eq!(state.seats[1], SeatKind::JoinedHuman);
        assert_eq!(state.tokens[1], "guest");
        assert!(delta.invalidated_tokens.is_empty());

        frame["data"]["mutation"]["data"]
            .as_object_mut()
            .unwrap()
            .remove("expectedKind");
        let ClientMessage::SeatMutate { mutation } = serde_json::from_value(frame).unwrap() else {
            panic!("expected seat mutation");
        };
        assert!(serde_json::to_value(&mutation).unwrap()["data"]
            .get("expectedKind")
            .is_none());
        let delta = seat_reducer::apply(&mut state, mutation, &context).unwrap();
        assert_eq!(delta.invalidated_tokens, vec!["guest"]);
        assert!(matches!(state.seats[1], SeatKind::Ai { .. }));
    }

    #[test]
    fn client_message_ping_roundtrips() {
        let msg = ClientMessage::Ping {
            timestamp: 1700000000123,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::Ping { timestamp } => assert_eq!(timestamp, 1700000000123),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_pong_roundtrips() {
        let msg = ServerMessage::Pong {
            timestamp: 1700000000123,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::Pong { timestamp } => assert_eq!(timestamp, 1700000000123),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_missing_ai_seats_defaults_to_empty() {
        let json = r#"{
          "type":"CreateGameWithSettings",
          "data":{
            "deck":{"main_deck":["Forest"],"sideboard":[]},
            "display_name":"Alice",
            "public":true,
            "password":null,
            "timer_seconds":null,
            "player_count":2
          }
        }"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { ai_seats, .. } => {
                assert!(ai_seats.is_empty());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_hello_roundtrips() {
        let msg = ClientMessage::ClientHello {
            client_version: "0.1.11".to_string(),
            build_commit: "abc1234".to_string(),
            protocol_version: PROTOCOL_VERSION,
            lobby_protocol_version: Some(LOBBY_PROTOCOL_VERSION),
            wire_formats: vec![WireFormat::GzipEnvelopeV1],
            state_codecs: Vec::new(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::ClientHello {
                client_version,
                build_commit,
                protocol_version,
                lobby_protocol_version,
                wire_formats,
                state_codecs,
            } => {
                assert_eq!(client_version, "0.1.11");
                assert_eq!(build_commit, "abc1234");
                assert_eq!(protocol_version, PROTOCOL_VERSION);
                assert_eq!(lobby_protocol_version, Some(LOBBY_PROTOCOL_VERSION));
                assert_eq!(wire_formats, vec![WireFormat::GzipEnvelopeV1]);
                assert!(state_codecs.is_empty());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_hello_defaults_missing_and_future_wire_formats_safely() {
        let legacy = r#"{"type":"ClientHello","data":{"client_version":"0.1.0","build_commit":"abc","protocol_version":1}}"#;
        assert!(matches!(
            serde_json::from_str::<ClientMessage>(legacy).unwrap(),
            ClientMessage::ClientHello { wire_formats, .. } if wire_formats.is_empty()
        ));

        let future = r#"{"type":"ClientHello","data":{"client_version":"0.1.0","build_commit":"abc","protocol_version":1,"wire_formats":["FutureEnvelopeV2"]}}"#;
        assert!(matches!(
            serde_json::from_str::<ClientMessage>(future).unwrap(),
            ClientMessage::ClientHello { wire_formats, .. }
                if wire_formats == vec![WireFormat::Unknown]
        ));

        let chunked = r#"{"type":"ClientHello","data":{"client_version":"0.1.0","build_commit":"abc","protocol_version":1,"wire_formats":["ChunkedTextV1","FutureEnvelopeV2"]}}"#;
        let ClientMessage::ClientHello { wire_formats, .. } =
            serde_json::from_str::<ClientMessage>(chunked).unwrap()
        else {
            panic!("hello expected")
        };
        assert_eq!(
            wire_formats,
            vec![WireFormat::ChunkedTextV1, WireFormat::Unknown]
        );
        assert_eq!(
            serde_json::to_value(WireFormat::ChunkedTextV1).unwrap(),
            "ChunkedTextV1"
        );
    }

    #[test]
    fn codec_hello_missing_and_unknown_capabilities_are_tolerated() {
        for (advertisement, expected) in [
            (None, Vec::new()),
            (
                Some(serde_json::json!(["FutureCodec"])),
                vec![StateCodec::Unknown],
            ),
            (
                Some(serde_json::json!(["FutureCodec", "StateCodecV1"])),
                vec![StateCodec::Unknown, StateCodec::StateCodecV1],
            ),
        ] {
            let mut wire = serde_json::json!({"type": "ClientHello", "data": {
                "client_version": "peer", "build_commit": "build", "protocol_version": PROTOCOL_VERSION
            }});
            if let Some(advertisement) = advertisement {
                wire["data"]["state_codecs"] = advertisement;
            }
            let ClientMessage::ClientHello { state_codecs, .. } =
                serde_json::from_value(wire).unwrap()
            else {
                panic!("hello expected")
            };
            assert_eq!(state_codecs, expected);
        }
        let hello: ServerMessage = serde_json::from_value(serde_json::json!({
            "type": "ServerHello", "data": {"server_version": "server", "build_commit": "build",
                "protocol_version": PROTOCOL_VERSION, "mode": "Full"}
        }))
        .unwrap();
        assert!(matches!(hello, ServerMessage::ServerHello {
            state_codecs, selected_state_codec: None, ..
        } if state_codecs.is_empty()));
    }

    #[test]
    fn server_hello_roundtrips() {
        let msg = ServerMessage::ServerHello {
            server_version: "0.1.11".to_string(),
            build_commit: "abc1234".to_string(),
            protocol_version: PROTOCOL_VERSION,
            mode: ServerMode::Full,
            lobby_protocol_version: Some(LOBBY_PROTOCOL_VERSION),
            public_url: Some("https://x.ngrok-free.app".to_string()),
            wire_formats: vec![WireFormat::GzipEnvelopeV1],
            heartbeat: Some(HeartbeatContract {
                ping_interval_ms: 5_000,
                silence_budget_ms: 45_000,
            }),
            command_correlation: None,
            state_codecs: vec![StateCodec::StateCodecV1],
            selected_state_codec: Some(StateCodec::StateCodecV1),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let wire: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            wire["data"]["heartbeat"],
            serde_json::json!({"ping_interval_ms": 5000, "silence_budget_ms": 45000})
        );
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::ServerHello {
                server_version,
                build_commit,
                protocol_version,
                mode,
                lobby_protocol_version,
                public_url,
                wire_formats,
                heartbeat,
                command_correlation: _,
                state_codecs,
                selected_state_codec,
            } => {
                assert_eq!(server_version, "0.1.11");
                assert_eq!(build_commit, "abc1234");
                assert_eq!(protocol_version, PROTOCOL_VERSION);
                assert_eq!(mode, ServerMode::Full);
                assert_eq!(lobby_protocol_version, Some(LOBBY_PROTOCOL_VERSION));
                assert_eq!(public_url.as_deref(), Some("https://x.ngrok-free.app"));
                assert_eq!(wire_formats, vec![WireFormat::GzipEnvelopeV1]);
                assert_eq!(state_codecs, vec![StateCodec::StateCodecV1]);
                assert_eq!(selected_state_codec, Some(StateCodec::StateCodecV1));
                assert_eq!(
                    heartbeat,
                    Some(HeartbeatContract {
                        ping_interval_ms: 5_000,
                        silence_budget_ms: 45_000,
                    })
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_hello_omits_public_url_when_none() {
        // `skip_serializing_if` keeps the wire identical to a server with no
        // advertised URL — and identical to the lobby-broker ServerHello, which
        // has no such field (asserted by the lobby wire-contract test).
        let msg = ServerMessage::ServerHello {
            server_version: "0.1.11".to_string(),
            build_commit: "abc1234".to_string(),
            protocol_version: PROTOCOL_VERSION,
            mode: ServerMode::LobbyOnly,
            lobby_protocol_version: None,
            public_url: None,
            wire_formats: Vec::new(),
            heartbeat: None,
            command_correlation: None,
            state_codecs: Vec::new(),
            selected_state_codec: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(!json.contains("public_url"), "None must be omitted: {json}");
        // Same `skip_serializing_if` contract: a build that advertises no
        // lobby version must be byte-identical to one that never had the field.
        assert!(
            !json.contains("lobby_protocol_version"),
            "None must be omitted: {json}"
        );
        assert!(
            !json.contains("wire_formats"),
            "empty list must be omitted: {json}"
        );
    }

    #[test]
    fn legacy_hello_does_not_advertise_compute_independent_heartbeats() {
        let legacy = serde_json::json!({
            "type": "ServerHello",
            "data": {
                "server_version": "0.109.0",
                "build_commit": "legacy",
                "protocol_version": PROTOCOL_VERSION,
                "mode": "Full"
            }
        });
        let parsed: ServerMessage = serde_json::from_value(legacy).unwrap();
        assert!(matches!(
            parsed,
            ServerMessage::ServerHello {
                heartbeat: None,
                ..
            }
        ));
        let encoded = serde_json::to_value(parsed).unwrap();
        assert!(encoded["data"].get("heartbeat").is_none());
    }

    #[test]
    fn lobby_game_with_full_metadata_roundtrips() {
        let game = LobbyGame {
            game_code: "ABC123".to_string(),
            host_name: "Alice".to_string(),
            created_at: 1700000000,
            has_password: false,
            host_version: "0.2.0".to_string(),
            host_build_commit: "def5678".to_string(),
            current_players: 2,
            max_players: 4,
            format: Some(GameFormat::Commander),
            room_name: Some("Spellslingers".to_string()),
            is_p2p: true,
            is_sandbox: false,
            is_ranked: false,
            draft_metadata: None,
        };
        let json = serde_json::to_string(&game).unwrap();
        let parsed: LobbyGame = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.host_version, "0.2.0");
        assert_eq!(parsed.host_build_commit, "def5678");
        assert_eq!(parsed.current_players, 2);
        assert_eq!(parsed.max_players, 4);
        assert_eq!(parsed.format, Some(GameFormat::Commander));
        assert_eq!(parsed.room_name, Some("Spellslingers".to_string()));
        assert!(parsed.is_p2p);
        assert!(parsed.draft_metadata.is_none());
    }

    #[test]
    fn lobby_game_without_optional_metadata_deserializes_with_defaults() {
        // Older clients / persisted entries may lack the new fields.
        let json = r#"{
            "game_code": "OLD123",
            "host_name": "Legacy",
            "created_at": 1700000000,
            "has_password": false
        }"#;
        let parsed: LobbyGame = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.host_version, "");
        assert_eq!(parsed.host_build_commit, "");
        assert_eq!(parsed.current_players, 0);
        assert_eq!(parsed.max_players, 0);
        assert_eq!(parsed.format, None);
        assert_eq!(parsed.room_name, None);
        // Pre-PR-2 servers never emitted is_p2p; decoding such a payload must
        // default to `false` so legacy rows are treated as server-run.
        assert!(!parsed.is_p2p);
    }

    #[test]
    fn build_commit_is_nonempty() {
        // Whether in git or not, build.rs always emits something.
        assert!(!build_commit().is_empty());
    }

    #[test]
    fn peer_info_roundtrips() {
        let msg = ServerMessage::PeerInfo {
            game_code: "ABC123".to_string(),
            host_peer_id: "peer-host-xyz".to_string(),
            format_config: None,
            match_config: MatchConfig::default(),
            player_count: 4,
            filled_seats: 2,
            reservation_token: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::PeerInfo {
                game_code,
                host_peer_id,
                player_count,
                filled_seats,
                ..
            } => {
                assert_eq!(game_code, "ABC123");
                assert_eq!(host_peer_id, "peer-host-xyz");
                assert_eq!(player_count, 4);
                assert_eq!(filled_seats, 2);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn join_target_info_roundtrips() {
        let msg = ServerMessage::JoinTargetInfo {
            game_code: "ABC123".to_string(),
            is_p2p: true,
            format_config: Some(FormatConfig::commander()),
            match_config: MatchConfig::default(),
            player_count: 4,
            filled_seats: 2,
            reservation_token: None,
            reservation_expires_at_ms: None,
            draft_metadata: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::JoinTargetInfo {
                game_code,
                is_p2p,
                format_config,
                player_count,
                filled_seats,
                ..
            } => {
                assert_eq!(game_code, "ABC123");
                assert!(is_p2p);
                assert_eq!(format_config, Some(FormatConfig::commander()));
                assert_eq!(player_count, 4);
                assert_eq!(filled_seats, 2);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn unregister_lobby_roundtrips() {
        let msg = ClientMessage::UnregisterLobby {
            game_code: "ABC123".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::UnregisterLobby { game_code } => {
                assert_eq!(game_code, "ABC123");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_host_peer_id_roundtrips() {
        let msg = ClientMessage::CreateGameWithSettings {
            deck: DeckData {
                main_deck: vec!["Forest".to_string()],
                sideboard: Vec::new(),
                commander: Vec::new(),
                ..Default::default()
            },
            display_name: "Alice".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            player_count: 2,
            match_config: MatchConfig::default(),
            ai_seats: vec![],
            format_config: None,
            room_name: None,
            host_peer_id: Some("peer-host-abc".to_string()),
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: None,
            booster_pack_pool: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { host_peer_id, .. } => {
                assert_eq!(host_peer_id, Some("peer-host-abc".to_string()));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_requested_code_roundtrips() {
        let msg = ClientMessage::CreateGameWithSettings {
            deck: DeckData::default(),
            display_name: "Alice".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            player_count: 2,
            match_config: MatchConfig::default(),
            ai_seats: vec![],
            format_config: None,
            room_name: None,
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: true,
            ranked: false,
            requested_code: Some("AB12CD".to_string()),
            booster_pack_pool: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { requested_code, .. } => {
                assert_eq!(requested_code.as_deref(), Some("AB12CD"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_missing_requested_code_defaults_to_none() {
        let json = r#"{
          "type":"CreateGameWithSettings",
          "data":{
            "deck":{"main_deck":["Forest"],"sideboard":[]},
            "display_name":"Alice",
            "public":true,
            "password":null,
            "timer_seconds":null,
            "player_count":2
          }
        }"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { requested_code, .. } => {
                assert_eq!(requested_code, None);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn create_game_with_settings_missing_host_peer_id_defaults_to_none() {
        // Full-mode clients never send host_peer_id; it should deserialize
        // as None so those clients keep working.
        let json = r#"{
          "type":"CreateGameWithSettings",
          "data":{
            "deck":{"main_deck":["Forest"],"sideboard":[]},
            "display_name":"Alice",
            "public":true,
            "password":null,
            "timer_seconds":null,
            "player_count":2
          }
        }"#;
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::CreateGameWithSettings { host_peer_id, .. } => {
                assert_eq!(host_peer_id, None);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn game_started_fixture_matches_server_message_contract() {
        let fixture = load_fixture(include_str!(
            "../../../fixtures/adapter-contract/game_started.json"
        ));
        let parsed: ServerMessage = serde_json::from_value(fixture).unwrap();
        match parsed {
            ServerMessage::GameStarted {
                your_player,
                opponent_name,
                legal_actions,
                ..
            } => {
                assert_eq!(your_player, PlayerId(0));
                assert_eq!(opponent_name.as_deref(), Some("Opponent"));
                assert_eq!(legal_actions, vec![GameAction::PassPriority]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn state_update_fixture_matches_server_message_contract() {
        let fixture = load_fixture(include_str!(
            "../../../fixtures/adapter-contract/state_update.json"
        ));
        let parsed: ServerMessage = serde_json::from_value(fixture).unwrap();
        match parsed {
            ServerMessage::StateUpdate {
                events,
                legal_actions,
                ..
            } => {
                assert_eq!(events.len(), 1);
                assert_eq!(legal_actions, vec![GameAction::PassPriority]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    fn request_id(value: u64) -> DraftRequestId {
        DraftRequestId::try_from(value).expect("a test request id is in range")
    }

    fn create_draft_frame(set_codes: Vec<String>) -> ClientMessage {
        ClientMessage::CreateDraftWithSettings {
            display_name: "Alice".to_string(),
            source: Some(DraftSourceIntent::Uniform { set_codes }),
            set_codes: None,
            kind: draft_core::types::DraftKind::Sealed,
            public: true,
            password: Some("secret".to_string()),
            timer_seconds: Some(75),
            tournament_format: draft_core::types::TournamentFormat::Swiss,
            pod_policy: draft_core::types::PodPolicy::Competitive,
            pod_size: 8,
            fifo_policy: None,
            request_id: request_id(1),
        }
    }

    fn roundtripped_set_codes(msg: &ClientMessage) -> Vec<String> {
        let json = serde_json::to_string(msg).unwrap();
        parsed_set_codes(&json)
    }

    fn parsed_set_codes(json: &str) -> Vec<String> {
        let parsed: ClientMessage = serde_json::from_str(json).unwrap();
        match parsed {
            ClientMessage::CreateDraftWithSettings {
                source, set_codes, ..
            } => resolve_draft_source_intent(source, set_codes)
                .unwrap()
                .set_codes()
                .to_vec(),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn client_message_create_sealed_draft_with_settings_roundtrips() {
        let msg = create_draft_frame(vec!["MKM".to_string()]);
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::CreateDraftWithSettings {
                display_name,
                source,
                set_codes,
                kind,
                public,
                password,
                timer_seconds,
                pod_size,
                ..
            } => {
                assert_eq!(display_name, "Alice");
                assert_eq!(
                    resolve_draft_source_intent(source, set_codes),
                    Ok(DraftSourceIntent::Uniform {
                        set_codes: vec!["MKM".to_string()]
                    })
                );
                assert_eq!(kind, draft_core::types::DraftKind::Sealed);
                assert!(public);
                assert_eq!(password, Some("secret".to_string()));
                assert_eq!(timer_seconds, Some(75));
                assert_eq!(pod_size, 8);
            }
            _ => panic!("wrong variant"),
        }
    }

    /// The multi-set claim at the wire: a pod's ORDER is what the frame carries,
    /// so a repeated set and a reordering must both survive the round trip.
    /// Deduping or sorting here would silently rewrite which set fills which
    /// booster.
    #[test]
    fn create_draft_frame_preserves_pack_order_and_repeats() {
        let ordered = vec![
            "ISD".to_string(),
            "DKA".to_string(),
            "ISD".to_string(),
            "AVR".to_string(),
        ];
        assert_eq!(
            roundtripped_set_codes(&create_draft_frame(ordered.clone())),
            ordered
        );

        let reversed: Vec<String> = ordered.iter().rev().cloned().collect();
        assert_ne!(
            roundtripped_set_codes(&create_draft_frame(reversed.clone())),
            ordered
        );
        assert_eq!(
            roundtripped_set_codes(&create_draft_frame(reversed.clone())),
            reversed
        );
    }

    /// A client that predates multi-set pods sends the single `"set_code"`
    /// string. It must arrive as the one-element sequence it always meant
    /// rather than failing the whole frame — the same contract
    /// `DraftSource`'s `code`/`codes` alias gives snapshots.
    #[test]
    fn create_draft_frame_accepts_the_legacy_single_set_code() {
        let legacy = r#"{"type":"CreateDraftWithSettings","data":{
            "display_name":"Alice","set_code":"MKM","kind":"Sealed","public":true,
            "password":null,"timer_seconds":null,"tournament_format":"Swiss",
            "pod_policy":"Competitive","pod_size":8,"request_id":1}}"#;
        assert_eq!(parsed_set_codes(legacy), vec!["MKM".to_string()]);
    }

    #[test]
    fn create_draft_frame_accepts_the_legacy_set_codes_sequence_as_uniform() {
        let legacy = r#"{"type":"CreateDraftWithSettings","data":{
            "display_name":"Alice","set_codes":["ISD","DKA"],"kind":"Premier","public":true,
            "password":null,"timer_seconds":null,"tournament_format":"Swiss",
            "pod_policy":"Competitive","pod_size":8,"request_id":1}}"#;
        assert_eq!(
            parsed_set_codes(legacy),
            vec!["ISD".to_string(), "DKA".to_string()]
        );
    }

    /// A new client emits the tagged source spelling. Legacy root keys remain
    /// deserialize-only, so a Chaos request can never carry assignments.
    #[test]
    fn create_draft_frame_serializes_the_tagged_uniform_source() {
        let json = serde_json::to_string(&create_draft_frame(vec![
            "ISD".to_string(),
            "DKA".to_string(),
        ]))
        .unwrap();
        assert!(
            json.contains(r#""source":{"type":"Uniform","data":{"set_codes":["ISD","DKA"]}}"#),
            "{json}"
        );
        assert!(!json.contains(r#""set_code":"#), "{json}");
    }

    #[test]
    fn create_draft_frame_serializes_chaos_candidates_without_assignments() {
        let msg = ClientMessage::CreateDraftWithSettings {
            display_name: "Alice".to_string(),
            source: Some(DraftSourceIntent::Chaos {
                candidate_codes: vec!["AAA".to_string(), "BBB".to_string()],
            }),
            set_codes: None,
            kind: draft_core::types::DraftKind::Premier,
            public: true,
            password: None,
            timer_seconds: None,
            tournament_format: draft_core::types::TournamentFormat::Swiss,
            pod_policy: draft_core::types::PodPolicy::Competitive,
            pod_size: 8,
            fifo_policy: None,
            request_id: request_id(1),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(
            json.contains(r#""candidate_codes":["AAA","BBB"]"#),
            "{json}"
        );
        assert!(!json.contains("assignments"), "{json}");
    }

    #[test]
    fn client_message_join_draft_with_password_roundtrips() {
        let msg = ClientMessage::JoinDraftWithPassword {
            draft_code: "ABCD12".to_string(),
            display_name: "Bob".to_string(),
            password: None,
            request_id: request_id(7),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::JoinDraftWithPassword {
                draft_code,
                display_name,
                password,
                request_id: id,
            } => {
                assert_eq!(draft_code, "ABCD12");
                assert_eq!(display_name, "Bob");
                assert_eq!(password, None);
                assert_eq!(id, request_id(7));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_draft_action_roundtrips() {
        let msg = ClientMessage::DraftAction {
            draft_code: "ABCD12".to_string(),
            action: draft_core::types::DraftAction::Pick {
                seat: 3,
                card_instance_ids: vec!["card-001".to_string()],
            },
            request_id: request_id(8),
            stream_generation: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        // Pin the wire KEY, not just the Rust round-trip: a round-trip alone
        // passes for any field name, since both sides move together. The
        // client emits this exact literal (`server-draft-adapter.test.ts`), and
        // `DraftAction` carries no `serde(rename)`/`alias` on this field, so
        // this assertion is what ties the two halves of the contract together.
        assert!(
            json.contains(r#""card_instance_ids":["card-001"]"#),
            "unexpected wire shape: {json}"
        );
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::DraftAction {
                draft_code,
                action,
                request_id: id,
                stream_generation,
            } => {
                assert_eq!(stream_generation, None);
                assert_eq!(draft_code, "ABCD12");
                assert_eq!(
                    action,
                    draft_core::types::DraftAction::Pick {
                        seat: 3,
                        card_instance_ids: vec!["card-001".to_string()],
                    }
                );
                assert_eq!(id, request_id(8));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_reconnect_draft_roundtrips() {
        let msg = ClientMessage::ReconnectDraft {
            draft_code: "ABCD12".to_string(),
            player_token: "tok123".to_string(),
            request_id: request_id(9),
            pending_command: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::ReconnectDraft {
                draft_code,
                player_token,
                request_id: id,
                pending_command,
            } => {
                assert!(pending_command.is_none());
                assert_eq!(draft_code, "ABCD12");
                assert_eq!(player_token, "tok123");
                assert_eq!(id, request_id(9));
            }
            _ => panic!("wrong variant"),
        }
    }

    /// The JSON body of each native draft command, keyed by its tag, with its
    /// request id spelled as `id` (a raw JSON token, so a test can write any
    /// value there) or left out when `id` is `None`.
    fn draft_command_frames(id: Option<&str>) -> Vec<(&'static str, String)> {
        let id = id.map_or(String::new(), |id| format!(r#","request_id":{id}"#));
        vec![
            (
                "CreateDraftWithSettings",
                format!(
                    r#"{{"type":"CreateDraftWithSettings","data":{{"display_name":"Alice","source":{{"type":"Uniform","data":{{"set_codes":["TST"]}}}},"kind":"Premier","public":true,"password":null,"timer_seconds":null,"tournament_format":"Swiss","pod_policy":"Competitive","pod_size":8{id}}}}}"#
                ),
            ),
            (
                "JoinDraftWithPassword",
                format!(
                    r#"{{"type":"JoinDraftWithPassword","data":{{"draft_code":"ABCD12","display_name":"Bob","password":null{id}}}}}"#
                ),
            ),
            (
                "DraftAction",
                format!(
                    r#"{{"type":"DraftAction","data":{{"draft_code":"ABCD12","action":{{"type":"StartDraft"}}{id}}}}}"#
                ),
            ),
            (
                "ReconnectDraft",
                format!(
                    r#"{{"type":"ReconnectDraft","data":{{"draft_code":"ABCD12","player_token":"tok"{id}}}}}"#
                ),
            ),
        ]
    }

    fn decoded_request_id(message: &ClientMessage) -> u64 {
        match message {
            ClientMessage::CreateDraftWithSettings { request_id, .. }
            | ClientMessage::JoinDraftWithPassword { request_id, .. }
            | ClientMessage::DraftAction { request_id, .. }
            | ClientMessage::ReconnectDraft { request_id, .. } => u64::from(*request_id),
            other => panic!("not a draft command: {other:?}"),
        }
    }

    #[test]
    fn draft_command_request_ids_are_bounded_and_required() {
        for accepted in ["1", "9007199254740991"] {
            for (tag, json) in draft_command_frames(Some(accepted)) {
                let message: ClientMessage = serde_json::from_str(&json)
                    .unwrap_or_else(|error| panic!("{tag} with id {accepted}: {error}"));
                assert_eq!(
                    decoded_request_id(&message),
                    accepted.parse::<u64>().unwrap(),
                    "{tag}"
                );
            }
        }
        for refused in [
            Some("0"),
            Some("9007199254740992"),
            Some("-1"),
            Some("1.5"),
            Some(r#""1""#),
            Some("null"),
            None,
        ] {
            for (tag, json) in draft_command_frames(refused) {
                assert!(
                    serde_json::from_str::<ClientMessage>(&json).is_err(),
                    "{tag} with id {refused:?} must fail typed decoding"
                );
            }
        }
        assert_eq!(DraftRequestId::try_from(0).ok(), None);
        assert_eq!(
            DraftRequestId::try_from(draft_core::types::MAX_DRAFT_JSON_INTEGER + 1).ok(),
            None
        );
    }

    #[test]
    fn a_create_carries_its_fifo_policy_intent_only_when_present() {
        let absent = serde_json::to_string(&create_draft_frame(vec!["TST".to_string()])).unwrap();
        assert!(!absent.contains("fifo_policy"), "{absent}");
        assert!(absent.ends_with(r#","request_id":1}}"#), "{absent}");

        let intent = NativeFifoPolicyIntent {
            selection: draft_core::types::DraftSelectionPolicy {
                burns_per_pick: 1,
                discard_threshold: 0,
            },
            review_seconds: 30,
        };
        let mut frame = create_draft_frame(vec!["TST".to_string()]);
        if let ClientMessage::CreateDraftWithSettings { fifo_policy, .. } = &mut frame {
            *fifo_policy = Some(intent);
        }
        let present = serde_json::to_string(&frame).unwrap();
        assert!(
            present.ends_with(
                r#","fifo_policy":{"selection":{"burns_per_pick":1,"discard_threshold":0},"review_seconds":30},"request_id":1}}"#
            ),
            "{present}"
        );
        match serde_json::from_str::<ClientMessage>(&present).unwrap() {
            ClientMessage::CreateDraftWithSettings { fifo_policy, .. } => {
                assert_eq!(fifo_policy, Some(intent));
            }
            other => panic!("wrong variant: {other:?}"),
        }

        let unknown = present.replace(
            r#""review_seconds":30"#,
            r#""review_seconds":30,"flow":"FifoAsync""#,
        );
        assert!(unknown.contains(r#""flow":"FifoAsync""#), "{unknown}");
        assert!(serde_json::from_str::<ClientMessage>(&unknown).is_err());
    }

    #[test]
    fn an_accepted_action_answers_with_the_prompt_it_answered() {
        use draft_core::types::{DraftAction, DraftControl, DraftPromptId, DraftSessionId};

        let prompt = DraftPromptId {
            session_id: DraftSessionId("session".to_string()),
            seat: 2,
            generation: 7,
        };
        assert_eq!(
            answered_draft_prompt(&DraftAction::Select {
                seat: 2,
                prompt_id: prompt.clone(),
                picked_card_instance_ids: vec!["card".to_string()],
                burned_card_instance_ids: Vec::new(),
                effect_card_instance_ids: Vec::new(),
            }),
            Some(prompt)
        );
        for action in [
            DraftAction::StartDraft,
            DraftAction::Control {
                control: DraftControl::Resume,
            },
            DraftAction::AdvanceClock,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["card".to_string()],
            },
            DraftAction::GeneratePairings,
            DraftAction::AdvanceRound,
        ] {
            assert_eq!(answered_draft_prompt(&action), None, "{action:?}");
        }
    }

    #[test]
    fn draft_command_results_have_exact_wire_shapes() {
        use draft_core::types::{DraftPromptId, DraftSessionId};

        let view = deckbuilding_draft_view();
        let view_json = serde_json::to_string(&view).unwrap();
        let prompt = DraftPromptId {
            session_id: DraftSessionId("session".to_string()),
            seat: 1,
            generation: 4,
        };
        // The readings' exact shape: a guest holds the start readiness alone,
        // the host its offers too.
        let guest_readings = NativeDraftReadings {
            start: StartReadiness {
                filled_seats: vec![0, 2],
                start: StartAdmission::WaitsForSeats,
            },
            host_offers: None,
        };
        let host_readings = NativeDraftReadings {
            start: StartReadiness {
                filled_seats: vec![0, 1, 2, 3],
                start: StartAdmission::Admitted,
            },
            host_offers: Some(HostOffers {
                replace_seats: vec![1, 3],
                override_matches: vec!["r1-m0".to_string()],
                override_results: vec![OverrideOffer {
                    match_id: "r1-m0".to_string(),
                    winner_seats: vec![Some(0), Some(1), None],
                }],
                advance_round: None,
            }),
        };
        let guest_json = r#"{"start":{"filled_seats":[0,2],"start":"WaitsForSeats"}}"#;
        let host_json = r#"{"start":{"filled_seats":[0,1,2,3],"start":"Admitted"},"host_offers":{"replace_seats":[1,3],"override_matches":["r1-m0"],"override_results":[{"match_id":"r1-m0","winner_seats":[0,1,null]}]}}"#;
        assert_eq!(serde_json::to_string(&guest_readings).unwrap(), guest_json);
        assert_eq!(serde_json::to_string(&host_readings).unwrap(), host_json);
        // Offers an earlier build saved in a receipt carry neither the result
        // choices nor the Advance round, and load with none of either.
        let saved: HostOffers =
            serde_json::from_str(r#"{"replace_seats":[1],"override_matches":["r1-m0"]}"#).unwrap();
        assert!(saved.override_results.is_empty());
        assert_eq!(saved.advance_round, None);
        let advancing = HostOffers {
            replace_seats: Vec::new(),
            override_matches: Vec::new(),
            override_results: Vec::new(),
            advance_round: Some(3),
        };
        assert_eq!(
            serde_json::to_string(&advancing).unwrap(),
            r#"{"replace_seats":[],"override_matches":[],"override_results":[],"advance_round":3}"#
        );
        assert_eq!(
            serde_json::to_string(&StartAdmission::PastLobby).unwrap(),
            r#""PastLobby""#
        );
        let cases = [
            (
                ServerMessage::draft_accepted(
                    request_id(11),
                    DraftCommandResult::Created {
                        draft_code: "ABCD12".to_string(),
                        player_token: "tok".to_string(),
                        seat_index: 0,
                        stream_generation: None,
                    },
                ),
                r#"{"type":"DraftCommandAccepted","data":{"request_id":11,"result":{"type":"Created","data":{"draft_code":"ABCD12","player_token":"tok","seat_index":0}}}}"#.to_string(),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(12),
                    DraftCommandResult::Joined {
                        draft_code: "ABCD12".to_string(),
                        player_token: "tok".to_string(),
                        seat_index: 1,
                        view: view.clone(),
                        readings: None,
                        stream_generation: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":12,"result":{{"type":"Joined","data":{{"draft_code":"ABCD12","player_token":"tok","seat_index":1,"view":{view_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(13),
                    DraftCommandResult::Reconnected {
                        view: view.clone(),
                        readings: None,
                        stream_generation: None,
                        pending_command: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":13,"result":{{"type":"Reconnected","data":{{"view":{view_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(14),
                    DraftCommandResult::Applied {
                        prompt_id: None,
                        view: view.clone(),
                        readings: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":14,"result":{{"type":"Applied","data":{{"prompt_id":null,"view":{view_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(15),
                    DraftCommandResult::Applied {
                        prompt_id: Some(prompt.clone()),
                        view: view.clone(),
                        readings: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":15,"result":{{"type":"Applied","data":{{"prompt_id":{{"session_id":"session","seat":1,"generation":4}},"view":{view_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(18),
                    DraftCommandResult::Applied {
                        prompt_id: Some(prompt),
                        view: view.clone(),
                        readings: Some(host_readings.clone()),
                        server_now_ms: Some(1_234),
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":18,"result":{{"type":"Applied","data":{{"prompt_id":{{"session_id":"session","seat":1,"generation":4}},"view":{view_json},"readings":{host_json},"server_now_ms":1234}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(19),
                    DraftCommandResult::Joined {
                        draft_code: "ABCD12".to_string(),
                        player_token: "tok".to_string(),
                        seat_index: 1,
                        view: view.clone(),
                        readings: Some(guest_readings.clone()),
                        stream_generation: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":19,"result":{{"type":"Joined","data":{{"draft_code":"ABCD12","player_token":"tok","seat_index":1,"view":{view_json},"readings":{guest_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::draft_accepted(
                    request_id(20),
                    DraftCommandResult::Reconnected {
                        view: view.clone(),
                        readings: Some(host_readings.clone()),
                        stream_generation: None,
                        pending_command: None,
                        server_now_ms: None,
                    },
                ),
                format!(
                    r#"{{"type":"DraftCommandAccepted","data":{{"request_id":20,"result":{{"type":"Reconnected","data":{{"view":{view_json},"readings":{host_json}}}}}}}}}"#
                ),
            ),
            (
                ServerMessage::DraftCommandRefused {
                    request_id: request_id(16),
                    refusal: DraftCommandRefusal::PasswordRequired,
                },
                r#"{"type":"DraftCommandRefused","data":{"request_id":16,"refusal":{"type":"PasswordRequired"}}}"#.to_string(),
            ),
            (
                ServerMessage::draft_rejected(request_id(17), "Wrong password"),
                r#"{"type":"DraftCommandRefused","data":{"request_id":17,"refusal":{"type":"Rejected","data":{"reason":"Wrong password"}}}}"#.to_string(),
            ),
        ];
        for (message, expected) in cases {
            assert_eq!(serde_json::to_string(&message).unwrap(), expected);
            let parsed: ServerMessage = serde_json::from_str(&expected)
                .unwrap_or_else(|error| panic!("{expected}: {error}"));
            assert_eq!(serde_json::to_string(&parsed).unwrap(), expected);
        }

        for removed in [
            r#"{"type":"DraftCreated","data":{"draft_code":"ABCD12","player_token":"tok","seat_index":0}}"#.to_string(),
            format!(
                r#"{{"type":"DraftJoined","data":{{"draft_code":"ABCD12","player_token":"tok","seat_index":1,"view":{view_json}}}}}"#
            ),
            r#"{"type":"DraftActionRejected","data":{"reason":"Not your turn"}}"#.to_string(),
        ] {
            assert!(
                serde_json::from_str::<ServerMessage>(&removed).is_err(),
                "a removed draft reply still decodes: {removed}"
            );
        }
    }

    #[test]
    fn command_streams_wire_is_optional_and_js_safe() {
        let generation = |value: u64| DraftStreamGeneration::try_from(value).unwrap();
        let key = DraftCommandKey {
            stream_generation: generation(2),
            request_id: request_id(5),
        };
        let frames: HashMap<&str, String> = draft_command_frames(Some("1")).into_iter().collect();

        // Absent: the base frames' bytes exactly.
        let action = |stream_generation| ClientMessage::DraftAction {
            draft_code: "ABCD12".to_string(),
            action: draft_core::types::DraftAction::StartDraft,
            request_id: request_id(1),
            stream_generation,
        };
        let reconnect = |pending_command| ClientMessage::ReconnectDraft {
            draft_code: "ABCD12".to_string(),
            player_token: "tok".to_string(),
            request_id: request_id(1),
            pending_command,
        };
        assert_eq!(
            serde_json::to_string(&action(None)).unwrap(),
            frames["DraftAction"]
        );
        assert_eq!(
            serde_json::to_string(&reconnect(None)).unwrap(),
            frames["ReconnectDraft"]
        );
        let view = deckbuilding_draft_view();
        let view_json = serde_json::to_string(&view).unwrap();
        let created = |stream_generation| DraftCommandResult::Created {
            draft_code: "ABCD12".to_string(),
            player_token: "tok".to_string(),
            seat_index: 0,
            stream_generation,
        };
        let joined = |stream_generation| DraftCommandResult::Joined {
            draft_code: "ABCD12".to_string(),
            player_token: "tok".to_string(),
            seat_index: 1,
            view: view.clone(),
            readings: None,
            stream_generation,
            server_now_ms: None,
        };
        let reconnected = |stream_generation, pending_command| DraftCommandResult::Reconnected {
            view: view.clone(),
            readings: None,
            stream_generation,
            pending_command,
            server_now_ms: None,
        };
        assert_eq!(
            serde_json::to_string(&created(None)).unwrap(),
            r#"{"type":"Created","data":{"draft_code":"ABCD12","player_token":"tok","seat_index":0}}"#
        );
        assert_eq!(
            serde_json::to_string(&joined(None)).unwrap(),
            format!(
                r#"{{"type":"Joined","data":{{"draft_code":"ABCD12","player_token":"tok","seat_index":1,"view":{view_json}}}}}"#
            )
        );
        assert_eq!(
            serde_json::to_string(&reconnected(None, None)).unwrap(),
            format!(r#"{{"type":"Reconnected","data":{{"view":{view_json}}}}}"#)
        );

        // Present: carried and round-tripped.
        let keyed = serde_json::to_string(&action(Some(generation(2)))).unwrap();
        assert!(keyed.ends_with(r#","stream_generation":2}}"#), "{keyed}");
        match serde_json::from_str::<ClientMessage>(&keyed).unwrap() {
            ClientMessage::DraftAction {
                stream_generation, ..
            } => assert_eq!(stream_generation, Some(generation(2))),
            other => panic!("wrong variant: {other:?}"),
        }
        let querying = serde_json::to_string(&reconnect(Some(key))).unwrap();
        assert!(
            querying.ends_with(r#","pending_command":{"stream_generation":2,"request_id":5}}}"#),
            "{querying}"
        );
        match serde_json::from_str::<ClientMessage>(&querying).unwrap() {
            ClientMessage::ReconnectDraft {
                pending_command, ..
            } => assert_eq!(pending_command, Some(key)),
            other => panic!("wrong variant: {other:?}"),
        }
        for result in [
            created(Some(generation(3))),
            joined(Some(generation(3))),
            reconnected(
                Some(generation(3)),
                Some(PendingCommandOutcome::Committed {
                    prompt_id: None,
                    view: Box::new(view.clone()),
                    readings: None,
                }),
            ),
            reconnected(
                Some(generation(3)),
                Some(PendingCommandOutcome::Committed {
                    prompt_id: None,
                    view: Box::new(view.clone()),
                    readings: Some(NativeDraftReadings {
                        start: StartReadiness {
                            filled_seats: vec![0],
                            start: StartAdmission::PastLobby,
                        },
                        host_offers: Some(HostOffers {
                            replace_seats: Vec::new(),
                            override_matches: Vec::new(),
                            override_results: Vec::new(),
                            advance_round: Some(2),
                        }),
                    }),
                }),
            ),
            reconnected(
                Some(generation(3)),
                Some(PendingCommandOutcome::NotCommitted),
            ),
            reconnected(
                Some(generation(3)),
                Some(PendingCommandOutcome::ReceiptExpired),
            ),
        ] {
            let json = serde_json::to_string(&result).unwrap();
            assert!(json.contains(r#""stream_generation":3"#), "{json}");
            let parsed: DraftCommandResult = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }

        // A generation or an id a JavaScript number cannot carry exactly, or
        // that is not a positive integer, fails typed decoding of the frame.
        for bad in ["0", "-1", "1.5", "9007199254740992"] {
            let frames = [
                frames["DraftAction"].replace(
                    r#""request_id":1}"#,
                    &format!(r#""request_id":1,"stream_generation":{bad}}}"#),
                ),
                frames["ReconnectDraft"].replace(
                    r#""request_id":1}"#,
                    &format!(
                        r#""request_id":1,"pending_command":{{"stream_generation":{bad},"request_id":1}}}}"#
                    ),
                ),
                frames["ReconnectDraft"].replace(
                    r#""request_id":1}"#,
                    &format!(
                        r#""request_id":1,"pending_command":{{"stream_generation":1,"request_id":{bad}}}}}"#
                    ),
                ),
            ];
            for frame in frames {
                assert!(frame.contains(bad), "{frame}");
                assert!(
                    serde_json::from_str::<ClientMessage>(&frame).is_err(),
                    "{frame} must fail typed decoding"
                );
            }
        }
        assert_eq!(DraftStreamGeneration::try_from(0).ok(), None);
        assert_eq!(
            generation(draft_core::types::MAX_DRAFT_JSON_INTEGER)
                .checked_next()
                .ok(),
            None
        );

        // The new tags round-trip; an unknown outcome tag fails.
        for json in [
            r#"{"type":"ResultUnsaved"}"#,
            r#"{"type":"PasswordRequired"}"#,
        ] {
            let refusal: DraftCommandRefusal = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::to_string(&refusal).unwrap(), json);
        }
        for json in [r#"{"type":"NotCommitted"}"#, r#"{"type":"ReceiptExpired"}"#] {
            let outcome: PendingCommandOutcome = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::to_string(&outcome).unwrap(), json);
        }
        assert!(serde_json::from_str::<PendingCommandOutcome>(r#"{"type":"Lost"}"#).is_err());

        // Hostile: a key with an extra field fails.
        assert!(serde_json::from_str::<DraftCommandKey>(
            r#"{"stream_generation":2,"request_id":5,"seat":3}"#
        )
        .is_err());
        assert_eq!(
            serde_json::from_str::<DraftCommandKey>(r#"{"stream_generation":2,"request_id":5}"#)
                .unwrap(),
            key
        );

        // A committed outcome carries its readings when saved with them, omits
        // the key when not, and reads a frame without the key as none.
        let committed = |readings| PendingCommandOutcome::Committed {
            prompt_id: None,
            view: Box::new(view.clone()),
            readings,
        };
        let bare = serde_json::to_string(&committed(None)).unwrap();
        assert_eq!(
            bare,
            format!(r#"{{"type":"Committed","data":{{"prompt_id":null,"view":{view_json}}}}}"#)
        );
        match serde_json::from_str::<PendingCommandOutcome>(&bare).unwrap() {
            PendingCommandOutcome::Committed { readings, .. } => assert_eq!(readings, None),
            other => panic!("wrong variant: {other:?}"),
        }
        let readings = NativeDraftReadings {
            start: StartReadiness {
                filled_seats: vec![1],
                start: StartAdmission::WaitsForSeats,
            },
            host_offers: None,
        };
        let carried = serde_json::to_string(&committed(Some(readings.clone()))).unwrap();
        assert!(
            carried.ends_with(
                r#","readings":{"start":{"filled_seats":[1],"start":"WaitsForSeats"}}}}"#
            ),
            "{carried}"
        );
        match serde_json::from_str::<PendingCommandOutcome>(&carried).unwrap() {
            PendingCommandOutcome::Committed {
                readings: parsed, ..
            } => assert_eq!(parsed, Some(readings)),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// A Deckbuilding Sealed seat's view over two cards, shared by the draft
    /// view and draft result round trips.
    fn deckbuilding_draft_view() -> draft_core::view::DraftPlayerView {
        use draft_core::types::*;
        use draft_core::view::{
            DraftLaunchCapability, DraftPlayerView, DraftPoolGroups, DraftSourceView, SetLayoutView,
        };

        let first_pull = DraftCardInstance {
            instance_id: "pack-1-card-1".to_string(),
            name: "First Pull".to_string(),
            set_code: "TST".to_string(),
            collector_number: "1".to_string(),
            printing: None,
            rarity: "common".to_string(),
            colors: vec!["W".to_string()],
            cmc: 1,
            type_line: "Creature — Test".to_string(),
            land_kind: None,
            draft_effect: None,
        };
        let second_pull = DraftCardInstance {
            instance_id: "pack-2-card-1".to_string(),
            name: "Tormod's Crypt".to_string(),
            set_code: "DMR".to_string(),
            collector_number: "388".to_string(),
            printing: Some(engine::types::card_printing::CardPrinting {
                finish: Some(serde_json::json!({"foil":"retro"})),
                ..engine::types::card_printing::CardPrinting::owner("DMR", "388")
            }),
            rarity: "uncommon".to_string(),
            colors: Vec::new(),
            cmc: 0,
            type_line: "Artifact".to_string(),
            land_kind: None,
            draft_effect: None,
        };
        let pool = vec![first_pull.clone(), second_pull.clone()];
        let pool_groups = DraftPoolGroups::from_pool(&pool, &DraftSource::single_set("TST"));
        DraftPlayerView {
            flow: draft_core::types::DraftFlow::LegacyBarrier,
            fifo: None,
            status: DraftStatus::Deckbuilding,
            kind: DraftKind::Sealed,
            source: DraftSourceView::Set {
                layout: SetLayoutView::UniformByRound {
                    codes: vec!["TST".to_string()],
                },
            },
            launch_capability: DraftLaunchCapability::None,
            // Read off the same procedure the kind above names, so the fixture
            // stays a view the engine could actually have built.
            distribution: DraftKind::Sealed.procedure().distribution,
            commanders_required: 0,
            current_pack_number: 0,
            pick_number: 2,
            pass_direction: PassDirection::Left,
            current_pack: None,
            required_pick_count: 0,
            pick_selection_mode: PickSelectionMode::Direct,
            pool,
            submitted_companion: None,
            submitted_main_deck: None,
            submitted_main_printings: None,
            draft_effects: vec![first_pull.clone()],
            pool_groups,
            sealed_packs: Some(vec![vec![first_pull], vec![second_pull]]),
            seats: Vec::new(),
            cards_per_pack: 14,
            pack_sizes: vec![14, 14, 14],
            pack_set_codes: vec!["TST".to_string(); 3],
            pack_pick_steps: vec![14, 14, 14],
            // `cards_per_pack.div_ceil(cards_per_pick)` with Sealed's
            // `cards_per_pick: 1` -- a degenerate axis value under
            // `PackDistribution::AllAtOnce`, which has no pick step at all.
            pick_steps_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: Vec::new(),
            grantable_commander_fillers: Vec::new(),
            draft_set_codes: Vec::new(),
            timer_remaining_ms: Some(5000),
            standings: Vec::new(),
            current_round: 0,
            next_pairing_round: 1,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            pick_clock: Some(draft_core::types::PickClockClassification::Inapplicable),
            post_draft_play: DraftKind::Sealed.procedure().post_draft_play,
            deck_submission_open: false,
            pairings: Vec::new(),
            match_config: DraftKind::Sealed.match_config(),
            // Sealed has no shared stack and no Winston play/draw election, so
            // both are `None` -- which makes this round trip a free
            // byte-compatibility assertion: with `skip_serializing_if` on both
            // fields, this message's JSON is byte-identical to the pre-Winston
            // wire shape.
            shared_stack: None,
            play_first_chooser: None,
            draft_log: None,
        }
    }

    /// The native draft view carries every input the deck workspace's engine
    /// operations read (`draft_core::workspace`): the exact drafted copy with
    /// its printing, a cube's custom addable names and every CR 903.13e grant.
    #[test]
    fn server_message_draft_state_update_carries_the_workspace_authority() {
        use engine::game::deck_validation::GrantableCommanderFiller;

        let mut view = deckbuilding_draft_view();
        view.addable_cards = vec!["Island".to_string(), "Academy Ruins".to_string()];
        view.grantable_commander_fillers = vec![
            GrantableCommanderFiller {
                card_name: "The Prismatic Piper".to_string(),
                max_copies: 2,
            },
            GrantableCommanderFiller {
                card_name: "Faceless One".to_string(),
                max_copies: 2,
            },
        ];
        let json = serde_json::to_string(&ServerMessage::DraftStateUpdate {
            view: view.clone(),
            readings: None,
            server_now_ms: None,
        })
        .unwrap();
        let shape: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            shape["data"]["view"]["addable_cards"],
            serde_json::json!(["Island", "Academy Ruins"])
        );
        assert_eq!(
            shape["data"]["view"]["grantable_commander_fillers"],
            serde_json::json!([
                { "card_name": "The Prismatic Piper", "max_copies": 2 },
                { "card_name": "Faceless One", "max_copies": 2 }
            ])
        );
        match serde_json::from_str::<ServerMessage>(&json).unwrap() {
            ServerMessage::DraftStateUpdate { view: parsed, .. } => {
                assert_eq!(parsed.addable_cards, view.addable_cards);
                assert_eq!(
                    parsed.grantable_commander_fillers,
                    view.grantable_commander_fillers
                );
                assert_eq!(parsed.pool, view.pool);
            }
            other => panic!("expected DraftStateUpdate, got {other:?}"),
        }
    }

    #[test]
    fn server_message_draft_state_update_roundtrips() {
        use draft_core::types::*;
        use draft_core::view::DraftLaunchCapability;

        let view = deckbuilding_draft_view();
        let readings = crate::protocol::NativeDraftReadings {
            start: crate::protocol::StartReadiness {
                filled_seats: vec![0, 1],
                start: crate::protocol::StartAdmission::PastLobby,
            },
            host_offers: None,
        };
        let msg = ServerMessage::DraftStateUpdate {
            view: view.clone(),
            readings: Some(readings.clone()),
            server_now_ms: Some(42_000),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let shape: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            shape["data"]["readings"],
            serde_json::json!({"start": {"filled_seats": [0, 1], "start": "PastLobby"}})
        );
        assert_eq!(shape["data"]["server_now_ms"], serde_json::json!(42_000));
        // Absent readings and clock reading leave their keys out, and a frame
        // without them reads as none.
        let bare = serde_json::to_string(&ServerMessage::DraftStateUpdate {
            view: view.clone(),
            readings: None,
            server_now_ms: None,
        })
        .unwrap();
        assert!(!bare.contains("readings"), "{bare}");
        assert!(!bare.contains("server_now_ms"), "{bare}");
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&bare).unwrap(),
            ServerMessage::DraftStateUpdate {
                readings: None,
                server_now_ms: None,
                ..
            }
        ));
        assert!(shape["data"]["view"].get("flow").is_none());
        assert!(shape["data"]["view"].get("fifo").is_none());
        assert!(shape["data"]["view"]["pool"][0].get("printing").is_none());
        assert_eq!(
            shape["data"]["view"]["pool"][1]["printing"]["resolved_finish"],
            serde_json::json!({"foil":"retro"})
        );
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::DraftStateUpdate {
                view: v,
                readings: parsed_readings,
                server_now_ms,
            } => {
                assert_eq!(parsed_readings, Some(readings));
                assert_eq!(server_now_ms, Some(42_000));
                assert_eq!(v.status, DraftStatus::Deckbuilding);
                assert_eq!(v.pick_number, 2);
                assert_eq!(v.pick_selection_mode, PickSelectionMode::Direct);
                assert_eq!(v.launch_capability, DraftLaunchCapability::None);
                assert_eq!(v.post_draft_play, PostDraftPlay::TournamentPairings);
                assert_eq!(v.commanders_required, 0);
                assert_eq!(v.timer_remaining_ms, Some(5000));
                assert_eq!(v.pool_groups, view.pool_groups);
                assert_eq!(
                    v.pool_groups.workspace_capabilities.rarity_group_order,
                    Some(vec![
                        draft_core::view::DraftRarityGroupKind::Mythic,
                        draft_core::view::DraftRarityGroupKind::Rare,
                        draft_core::view::DraftRarityGroupKind::Uncommon,
                        draft_core::view::DraftRarityGroupKind::Common,
                        draft_core::view::DraftRarityGroupKind::RarityOther,
                    ])
                );
                assert_eq!(
                    v.pool_groups
                        .workspace_row_classification
                        .creature_instance_ids,
                    vec!["pack-1-card-1"]
                );
                assert_eq!(
                    v.pool_groups
                        .workspace_row_classification
                        .noncreature_instance_ids,
                    vec!["pack-2-card-1"]
                );
                assert_eq!(v.pool, view.pool);
                assert_eq!(v.draft_effects, view.draft_effects);
                assert_eq!(
                    v.sealed_packs
                        .as_ref()
                        .expect("sealed packs survive JSON transport")
                        .iter()
                        .map(|pack| {
                            pack.iter()
                                .map(|card| card.instance_id.as_str())
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>(),
                    vec![vec!["pack-1-card-1"], vec!["pack-2-card-1"]]
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn draft_pool_groups_nested_workspace_metadata_is_strict_and_legacy_compatible() {
        use draft_core::types::DraftSource;
        use draft_core::view::{
            DraftPoolGroups, DraftWorkspaceCapabilities, DraftWorkspaceRowClassification,
        };

        let source = DraftSource::single_set("TST");
        let value = serde_json::to_value(DraftPoolGroups::from_pool(&[], &source)).unwrap();

        let mut legacy = value.clone();
        let legacy_object = legacy.as_object_mut().unwrap();
        legacy_object.remove("workspace_capabilities");
        legacy_object.remove("workspace_row_classification");
        let legacy_groups: DraftPoolGroups = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            legacy_groups.workspace_capabilities,
            DraftWorkspaceCapabilities::default()
        );
        assert_eq!(
            legacy_groups.workspace_row_classification,
            DraftWorkspaceRowClassification::default()
        );

        let malformed = [
            (
                "empty capabilities",
                "workspace_capabilities",
                serde_json::json!({}),
            ),
            (
                "missing rarity order",
                "workspace_capabilities",
                serde_json::json!({"other": []}),
            ),
            (
                "invalid rarity kind",
                "workspace_capabilities",
                serde_json::json!({"rarity_group_order": ["legendary"]}),
            ),
            (
                "non-rarity group kind",
                "workspace_capabilities",
                serde_json::json!({"rarity_group_order": ["creature"]}),
            ),
            (
                "non-array rarity order",
                "workspace_capabilities",
                serde_json::json!({"rarity_group_order": "common"}),
            ),
            (
                "empty row classification",
                "workspace_row_classification",
                serde_json::json!({}),
            ),
            (
                "missing creature ids",
                "workspace_row_classification",
                serde_json::json!({"noncreature_instance_ids": []}),
            ),
            (
                "missing noncreature ids",
                "workspace_row_classification",
                serde_json::json!({"creature_instance_ids": []}),
            ),
            (
                "non-array row",
                "workspace_row_classification",
                serde_json::json!({
                    "creature_instance_ids": "card-1",
                    "noncreature_instance_ids": []
                }),
            ),
            (
                "non-string row id",
                "workspace_row_classification",
                serde_json::json!({
                    "creature_instance_ids": [],
                    "noncreature_instance_ids": [1]
                }),
            ),
        ];

        for (label, field, malformed_value) in malformed {
            let mut candidate = value.clone();
            candidate
                .as_object_mut()
                .unwrap()
                .insert(field.to_string(), malformed_value);
            assert!(
                serde_json::from_value::<DraftPoolGroups>(candidate).is_err(),
                "{label} must reject"
            );
        }
    }

    #[test]
    fn server_message_draft_match_start_roundtrips() {
        let msg = ServerMessage::DraftMatchStart {
            match_id: "r1-t0".to_string(),
            round: 1,
            game_code: "GAME01".to_string(),
            full_key: FullSessionKey {
                game_code: "GAME01".to_string(),
                generation: 7,
            },
            player_token: "tok456".to_string(),
            your_player: PlayerId(0),
            opponent_name: "Bob".to_string(),
            opponent_player: PlayerId(1),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let shape: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(shape["data"]["opponent_player"], serde_json::json!(1));
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::DraftMatchStart {
                match_id,
                round,
                game_code,
                full_key,
                player_token,
                your_player,
                opponent_name,
                opponent_player,
            } => {
                assert_eq!(match_id, "r1-t0");
                assert_eq!(round, 1);
                assert_eq!(game_code, "GAME01");
                assert_eq!(full_key.game_code, "GAME01");
                assert_eq!(full_key.generation, 7);
                assert_eq!(player_token, "tok456");
                assert_eq!(your_player, PlayerId(0));
                assert_eq!(opponent_name, "Bob");
                assert_eq!(opponent_player, PlayerId(1));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_draft_timer_sync_roundtrips() {
        let msg = ServerMessage::DraftTimerSync {
            remaining_ms: 12345,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::DraftTimerSync { remaining_ms } => {
                assert_eq!(remaining_ms, 12345);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_draft_over_roundtrips() {
        use draft_core::view::StandingEntry;

        let msg = ServerMessage::DraftOver {
            standings: vec![StandingEntry {
                seat_index: 0,
                display_name: "Alice".to_string(),
                match_wins: 3,
                match_losses: 0,
                game_wins: 6,
                game_losses: 1,
            }],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::DraftOver { standings } => {
                assert_eq!(standings.len(), 1);
                assert_eq!(standings[0].display_name, "Alice");
                assert_eq!(standings[0].match_wins, 3);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_spectate_draft_roundtrips() {
        let msg = ClientMessage::SpectateDraft {
            draft_code: "ABCD12".to_string(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::SpectateDraft { draft_code } => {
                assert_eq!(draft_code, "ABCD12");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_draft_spectator_view_roundtrips() {
        use draft_core::types::*;
        use draft_core::view::{DraftSourceView, SetLayoutView, SpectatorDraftView};

        let view = SpectatorDraftView {
            flow: DraftFlow::LegacyBarrier,
            fifo: None,
            status: DraftStatus::Drafting,
            kind: DraftKind::Premier,
            source: DraftSourceView::Set {
                layout: SetLayoutView::UniformByRound {
                    codes: vec!["TST".to_string()],
                },
            },
            current_pack_number: 1,
            pick_number: 5,
            pass_direction: PassDirection::Right,
            seats: Vec::new(),
            cards_per_pack: 14,
            pack_sizes: vec![14, 14, 14],
            pack_set_codes: vec!["TST".to_string(); 3],
            pack_pick_steps: vec![14, 14, 14],
            // CR 905.1a: Premier takes one card per step.
            pick_steps_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: Vec::new(),
            grantable_commander_fillers: Vec::new(),
            standings: Vec::new(),
            current_round: 0,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            pairings: Vec::new(),
            match_config: DraftKind::Premier.match_config(),
            pools: None,
            current_packs: None,
            // Premier has no shared stack; `skip_serializing_if` keeps this
            // frame byte-identical to the pre-Winston wire shape.
            shared_stack: None,
        };
        let msg = ServerMessage::DraftSpectatorView {
            view,
            server_now_ms: Some(7),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let shape: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(shape["data"]["view"].get("flow").is_none());
        assert!(shape["data"]["view"].get("fifo").is_none());
        assert_eq!(shape["data"]["server_now_ms"], serde_json::json!(7));
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::DraftSpectatorView {
                view: v,
                server_now_ms,
            } => {
                assert_eq!(server_now_ms, Some(7));
                assert_eq!(v.status, DraftStatus::Drafting);
                assert_eq!(v.pick_number, 5);
                assert!(v.pools.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    /// v159: coin-flip effects are one `Effect::FlipCoins { flips: CoinFlipRun, .. }`
    /// and the coin-flip resolution frame's kind becomes `Exactly`/`UntilLoss`.
    /// A v158 or older peer silently reads a multi-flip or until-loss run as one flip, so
    /// it must be refused before it receives v159 state.
    /// v157: `ChooseFromZoneConstraint::TotalManaValue` in paused zone choices
    /// and ability state requires a versioned full-game peer.
    ///
    /// v156: `StaticCondition`, `TriggerCondition` and `AbilityCondition` gain
    /// `QuantityQuality { quantity, quality }` with the new `NumberQuality`
    /// (CR 107.1, CR 603.4), carried in `GameState` ability definitions; a v155
    /// peer cannot decode the new tag, so it must be refused before it receives
    /// v156 state.
    /// The same bump adds the optional per-seat `created_tokens` channel (each
    /// seat's pinned creation result) to the private
    /// player-scope tail sidecar that `PendingContinuation` carries under its
    /// existing `player_scope_linked_exile` key (CR 608.2c + CR 608.2f: the
    /// tokens every seat created, for a paused "each player creates … The
    /// tokens …" tail); it is serde-defaulted, so a sidecar without it decodes
    /// as the linked-exile-only sidecar.
    ///
    /// v155: `PendingChangeZoneIteration.remaining` carries each member's
    /// pre-event entry modifications (`ChangeZoneMemberEntry`, CR 603.6a +
    /// CR 614.12) and drops the raw gate fields, and the persisted resolution
    /// state moves from version 6 to 7; a v154 peer cannot parse a parked
    /// ChangeZone frame, so it must be refused before it receives v155 state.
    ///
    /// v154: `PendingCostMoveResume` gains `CounterCostRemovalPayment` (a
    /// counter-removal cost paused on a CR 616.1 replacement choice, whose
    /// settled count the activation reads, CR 118.11) and
    /// `ManaAbilityCostCursor` gains `counter_removal`, both carried in
    /// `GameState::pending_cost_move_resume`; a v153 peer cannot parse the new
    /// tag, so it must be refused before it receives v154 state;
    /// `PausedCounterCostRemoval` carries its `replacement_subtree` boundary.
    ///
    /// v153: `GrantAllActivatedAbilitiesOf` gains the optional `kind` selector
    /// and the loyalty-grant sibling variant is removed. A v152 peer
    /// drops the defaulted field silently and over-grants, so it must be
    /// refused before it receives v153 state.
    ///
    /// v152: `ShortcutDecisionSchema` gains `suggested_declaration` and
    /// `leading_aims`, and `ShortcutProposal` gains `leading_aims`; a v151 peer
    /// drops them, so it must be refused before it receives v152 state.
    /// v151: populated Bestow form payloads require a versioned full-game peer.
    /// v150: the cast-this-way gains rider is reshaped —
    /// `CastingPermission::ExileWithAltCost.enters_with_modifications` becomes a
    /// `PendingEntersModifications` object and
    /// `Effect::AddPendingEntersModifications` carries its `rider`; a v149 peer
    /// cannot parse either new shape, so it must be refused before it receives
    /// v150 state.
    /// v149: `GameState::deferred_spell_delivery` is gone and
    /// `GameState::resolving_spell_final_part` marks the CR 608.2n final part a
    /// paused instant or sorcery still owes; a v148 peer drops the key and would
    /// move the spell before its paused instructions finish, so it must be refused
    /// before it receives v149 state.
    /// v148: Timesifter's top-card exile contest — `Effect::ExileTopCardContest`
    /// in serialized ability definitions and the parked
    /// `BatchCompletion::TopCardContestRoundComplete`; a v147 peer cannot parse
    /// either tag, so it must be refused before it receives v148 state.
    /// v147: online physical contests (Eye to Eye, Mouth to Mouth) —
    /// `WaitingFor::PhysicalContest`, `Effect::PhysicalContest`, the two
    /// `PhysicalContest*` `GameEvent`s, `ClientMessage::ContestClick` and
    /// `ServerMessage::ContestProgress`; a v146 peer cannot parse the new tags, so
    /// it must be refused before it receives v147 state.
    /// v146: `ConfirmedPeriod` gains `counted_by` (CR 733.2a counted loop offers) and `performance`,
    /// and a loop offer's `win_kind` becomes optional; a v145 peer drops the field
    /// or cannot parse the offer, so it must be refused before it receives v146 state.
    /// v145: `ParentTargetMissingReason` gains `SearchLibrary` (CR 701.23b),
    /// serialized on `ResolvedAbility.parent_target_missing_reason`; a v144
    /// peer cannot parse the tag. P2P moves in lockstep (wire 127); lobby
    /// messages unchanged.
    ///
    /// v144: one-time boons (#7495) add `Effect::CreateBoon`, `Effect::NoteNumber`,
    /// the `HasBoon` conditions, and `WaitingFor::ChooseTokenHost` tags, and
    /// retype the perpetual P/T edit's `power_delta`/`toughness_delta` to
    /// required `QuantityExpr` `power`/`toughness`. A v143 peer cannot parse
    /// the new shapes, so it must be refused before it receives v144 state.
    ///
    /// v143: `GameState::modal_modes_chosen_this_turn` / `_this_game` retype to
    /// `(ObjectIncarnationRef, usize)` (CR 400.7 incarnation-keyed modal
    /// history); a v142 peer cannot decode the object-shaped key, so it must be
    /// refused before it receives v143 state.
    ///
    /// v142: `LinkedExileSnapshot` gains `incarnation` (CR 400.7), carried in
    /// `GameState::linked_exile_lki` and the trigger and zone-change linked-exile
    /// snapshots; a v141 peer re-encoding state drops it, so it must be refused
    /// before it receives v142 state.
    ///
    /// v141: `ExileLinkKind` gains `CastCost` (CR 607.2q cast-cost exile links),
    /// carried in `GameState::exile_links`; a v140 peer cannot parse the tag, so
    /// it must be refused before it receives v141 state.
    ///
    /// v140: `AttackSubject` gains `EventAttackers` (the players a trigger's
    /// attack event's attackers attacked), carried in a resolving or pending
    /// ability's `player_scope` inside `GameState`; a v139 peer cannot parse the
    /// tag, so it must be refused before it receives v140 state.
    ///
    /// v139: CR 702.122c per-turn crew relation —
    /// `GameState::crew_history_this_turn` and `FilterProp::CrewedThisTurn`, both
    /// inside `GameState`; a v138 peer cannot parse the new filter tag, so it
    /// must be refused before it receives v139 state.
    ///
    /// v134: `GameEvent::AbilityActivated` gains
    /// `stack_entry`, the stack object a stack-using activation created, carried
    /// in `GameState`'s trigger events; an older peer drops it silently and
    /// resolves an activation trigger's "copy that ability" differently, so it
    /// must be refused before it receives v134 state.
    ///
    /// v133: CR 614.12a pre-entry as-enters choices —
    /// `NamedChoiceSourceBinding::PendingEntry`, `ProposedEvent::ZoneChange`'s
    /// `enter_with_choices` and `PendingReplacement::delivery_boundary`, all
    /// inside `GameState`; a v132 peer cannot parse the new binding tag, so it
    /// must be refused before it receives v133 state.
    ///
    /// v132: `GameObject::exile_from_stack_linked_source`
    /// carries the stamping incarnation (`ObjectIncarnationRef`, CR 400.7); a
    /// v131 peer cannot decode a set rider, so it must be refused before it
    /// receives v132 state.
    ///
    /// v131: `PlayerFilter` gains `AnyOf { filters }` and
    /// `TargetPlayer`, carried in a resolving or pending ability's `player_scope`
    /// inside `GameState`; a v130 peer cannot parse either tag, so it must be
    /// refused before it receives v131 state.
    ///
    /// v130: `GameState::linked_exile_lki` holds one incarnation-bounded
    /// `LinkedExileLki` per departure (CR 400.7); a v129 peer cannot decode a
    /// non-empty map, so it must be refused before it receives v130 state.
    ///
    /// v129: `WaitingFor::LoopShortcut` and
    /// `ShortcutProposal` gained a required `road: OfferRoad`. A v128 peer drops
    /// the key from every frame it re-encodes, so the handshake refuses the
    /// pairing rather than leave the road to the legacy-offer migration's
    /// inference.
    ///
    /// The resolved-rules journal admits a land-play `rebound_from` on a
    /// `ResolvedZoneChangeCommand` (Library/Graveyard/Exile -> Battlefield); a v123
    /// peer rejects that `GameState.resolved_rules_journal`, so it must be refused
    /// before it receives v124 state.
    /// `MulliganDecisionEntry` and `MulliganDeclaration` gain `free_reveals_taken`; a
    /// v124 peer drops the count, so it must be refused before it receives v125 state.
    /// `ZoneChangeRecord` gains `arrival`; a v125 peer rejects the journal when the
    /// departure owner differs from the command owner, so it must be refused before it
    /// receives v126 state.
    /// `TargetFilter::DeclaredPlayer` is new in serialized full-game state
    /// (CR 608.2c + CR 115.1a); a v127 peer cannot deserialize it, so it must be
    /// refused before it receives v128 state. `SpellContext` also gains
    /// `outer_declared_players` (CR 603.7a), the players a delayed ability's
    /// creating chain named by group, omitted when empty; amended in place, not
    /// bumped.
    /// `FilterProp::PrepareSpell` (CR 723.3d), the `scope` field on
    /// `Effect::BecomePrepared` / `BecomeUnprepared` (CR 723.3a + CR 115.10a),
    /// `SpellCastRecord::prepared_copy_source`, `CopiableValues::prepare_face`
    /// and `GameObject::copied_prepare_face` are new in serialized full-game
    /// state; a v122 peer cannot parse the new `FilterProp` tag and would read a
    /// mass prepare as a single-target one, so it must be refused before it
    /// receives v123 state.
    /// `PermissionGrantee` gains `TriggeringSourceController` (a cast grant bound to
    /// the triggering object's controller, CR 603.2 + CR 109.4), and damage events
    /// carry the source incarnation (CR 400.7); a v121 peer cannot deserialize
    /// the tag, so it must be refused before it receives v122 state.
    /// The successful-mana-history ledger now stores the actual receiving
    /// player with each trigger definition. A v120 peer cannot decode a
    /// nonempty pair ledger, so it must be refused before v121 state.
    /// `FilterProp`'s attachment-referent siblings are one parameterized
    /// `FilterProp::AttachedTo { to: AttachmentReferent }` (CR 701.3a + CR
    /// 303.4b); a v126 peer cannot parse the `"AttachedTo"` tag carried in
    /// `GameState` ability definitions, so it must be refused before it
    /// receives v127 state. v127 also carries the positional retarget wire
    /// (`RetargetSpell` `null` keeps, engine-derived copy-walk keep
    /// permissions), which a v126 peer cannot parse or render.
    /// (Reserved as 119 and then 121 while under review; it landed after 126, so 119 stays unused.)
    /// The CR 601.2a spell announcement adds `GameObject::spell_announcement`,
    /// `GameState::next_spell_announcement` and `GameEvent::BecomesTarget.targeter`;
    /// a v119 peer cannot decode v120 state, so it must be refused before state
    /// delivery. (v119 is reserved for the Legends of Jidoor PR.)
    /// `ManaColorSpent` on `AbilityCondition` and `TriggerCondition` retypes `color`
    /// to `SpentColor` (word versus symbol provenance, CR 612.2); a v117 peer cannot
    /// deserialize the tagged color, so it must be refused before it receives v118
    /// state.
    /// `DerivedViews` gains `shared_piles` (the seat storing a shared library and
    /// graveyard); a v116 peer drops the key and renders per-seat piles for a
    /// state whose other seat's containers are empty, so it must be refused before
    /// it receives v117 state.
    /// `DrawSequenceFrame` gains `dealer` (the in-game simultaneous-draw dealer),
    /// serialized in the resolution frames behind `RESOLUTION_STATE_WIRE_VERSION`
    /// 5; a v115 peer refuses that resolution state, so it must be refused before it
    /// receives v116 state.
    /// `MulliganChoice` gains `FreeReveal` and `MulliganDeclaration` gains `kind`
    /// (the Dandân free reveal mulligan); a v114 peer cannot deserialize the
    /// choice and would carry out a held free reveal as a regular mulligan, so it
    /// must be refused before it receives v115 state.
    /// `WaitingFor::MulliganDecision` gains `declared` (CR 103.5 declare round),
    /// serialized in `GameState.waiting_for`; a v113 peer would drop it silently,
    /// so it must be refused before it receives v114 state.
    /// `ResolvedZoneChangeCommand` gains `rebound_from` (CR 108.3 as modified by
    /// the Dandân hand-entry rebind), serialized inside
    /// `GameState.resolved_rules_journal`; a v112 peer would drop it silently,
    /// so it must be refused before it receives v113 state.
    /// `ContinuousModification` gains `SubstituteTextWord` (CR 612.1), serialized
    /// inside `GameState`'s transient continuous effects; a v111 peer cannot parse
    /// the tag, so it must be refused before it receives v112 state.
    /// `GameFormat` gains `Dandan`, which serializes as its `Display` string and
    /// deserializes through `FromStr`; a v110 peer cannot parse a `GameState`
    /// whose format names it, so it must be refused before it receives v111
    /// state.
    /// `GameState.deferred_spell_delivery` (CR 608.2n + CR 608.2g) is new in
    /// serialized state. A v109 peer would leave a spell paused on its own
    /// free-cast window on the stack in no zone, so the handshake must refuse
    /// the mismatch before it receives v110 state. The same version adds
    /// `WaitingFor::MemberOrderChoice` and
    /// `PendingRepeatIteration.order_fixed` (CR 405.3).
    /// The CR 201.5a granter binding adds `ObjectScope::GrantingObject` /
    /// `ObjectScope::SpecificObject`, `TargetFilter::GrantingObject { bound }`,
    /// `PlayerFilter::GrantingObjectCaster` and the `granting_object` stamp; v108 state
    /// cannot decode as v109 state, so it must be refused before state delivery.
    /// `IllegalTargetsDisposition::StillResolves` is serialized on the root
    /// ability. A v107 peer would silently apply ordinary non-resolution
    /// after target invalidation, so the handshake must refuse the mismatch
    /// before it receives v108 state.
    /// `UntilCondition::NextMatches.count` (CR 608.2c), the paused loop's `hits`,
    /// `ZoneChoiceCandidateSource::ParentTargets` and
    /// `SpellContext.exile_until_batch` are new in serialized
    /// full-game state; a v106 peer would run a counted loop as a one-card loop,
    /// so it must be refused before it receives v107 state.
    /// `PendingCast` gains `delved_cards` and the pending cost-move resume swaps
    /// `DelveManaPayment` for `FinalizeDelvedCast` (#9400); a v103 peer cannot
    /// parse the parked delve commit, so it must be refused before it receives
    /// v104 state.
    /// `GameEvent::AbilityActivated` now carries `kind: "Mana"` for mana-ability
    /// activations and an optional `departed_source_lki`; a v100 peer cannot
    /// parse the `Mana` kind, so it must be refused before it receives v101 state.
    /// `Effect::AdditionalPhase` now carries a `TurnSegment` in place of its
    /// `phase` field and an `ExtraPhaseRecipient` in place of its `target`
    /// field; a v99 peer cannot parse it, so it must be refused before it
    /// receives v100 state.
    /// `GraveyardCastPermission.pool` (CR 404.1 + CR 601.3) is new in serialized
    /// full-game state; a v98 peer would default it to the own graveyard and
    /// refuse a cast from any graveyard the permission allows, so it must be
    /// refused before it receives v99 state.
    /// `ZoneOpponentChooserPurpose::PerPlayerChoiceOrder` (CR 101.4c) and
    /// `SubstituteChooser` (CR 800.4g), the per-player frame's `current` and
    /// `nominee` fields, and `PerPlayerScope::Opponents` (CR 102.2 + CR 102.3)
    /// are serialized; a v97 peer cannot deserialize them, so it must be
    /// refused before it receives v98 state.
    /// `ResolvedAbility.target_reads` and `AbilityDefinition.target_reads`
    /// (`TargetReadOrigin`, CR 115.1 + CR 608.2c) are serialized; a v96 peer
    /// would default the field and rebuild a target slot the rules do not
    /// announce, so it must be refused before it receives v97 state.
    /// `FilterProp::Unblocked` is reshaped to `FilterProp::BlockStatus { status:
    /// AttackerBlockStatus }` (CR 509.1h); a v94 peer cannot parse the new
    /// `"BlockStatus"` tag carried in `GameState` ability definitions, so it must
    /// be refused before it receives v95 state.
    /// `SpellContext.creation_lookback_event` and `TriggerSourceContext.mana_cost`
    /// are new in serialized full-game state (CR 603.7 + CR 603.10a + CR 608.2h,
    /// CR 707.2); a v93 peer would drop both and resolve a phase-delayed
    /// departure look-back differently, so it must be refused before it
    /// receives v94 state.
    /// `ReductionProvenance` gains `SacrificedForCost`, the reduction an Emerge
    /// or Offering sacrifice earns before a deferred target declaration; v92
    /// state cannot decode a v93 provenance, so it must be refused before
    /// state delivery.
    /// `ResolvedAbility.parent_target_missing_reason` is serialized and gains
    /// `ParentTargetMissingReason::RevealUntil`, and `EffectOutcomeSignal` gains
    /// `RevealUntilMatched`, and the CR 701.20a reveal lease adds
    /// `ResolvedInformationLifetime::UntilStackObjectLeaves` plus
    /// `GameState.stack_bound_reveals` (CR 701.20a + CR 603.12), presented through
    /// `DerivedViews.stack_revealed_cards`; a v91 peer cannot parse
    /// the tags and would drop a paused reveal-until whiff's verdict, so it must
    /// be refused before it receives v92 state.
    /// `PendingManaAbility` now carries required `chosen_counter_counts`
    /// instead of `chosen_counter_count` (#9207); v90 state cannot decode as
    /// v91 state, so it must be refused before state delivery.
    /// `FormatConfig` gained `allow_experimental_dungeons`; a v89 peer fails
    /// the flag closed to `false` and runs the game without the experimental
    /// dungeon pool the host chose, so it must be refused before it receives
    /// v90 state.
    /// `GraveyardCastPermission.required_cast_keyword` (CR 118.9b) is new in
    /// serialized full-game state; a v88 peer would drop it silently and admit
    /// a printed-cost graveyard cast the permission forbids, so it must be
    /// refused before it receives v89 state. v89 also carries the announced
    /// graveyard permission (CR 601.2a + CR 601.2b: the casting-menu option's
    /// `authority`, the slot prompt's `permission`, the cast's latched terms).
    /// The preceding v88 bump gave `WaitingFor::DeclareBlockers` its
    /// `block_capacities` (CR 509.1a + CR 101.1).
    ///
    #[test]
    fn protocol_version_is_owned_by_broker() {
        assert_eq!(PROTOCOL_VERSION, lobby_broker::PROTOCOL_VERSION);
    }

    /// The bump alone is inert — a version number nobody enforces prevents no
    /// pairing. This is the assertion with teeth: full-game servers accept ONLY
    /// the current protocol, so an older peer cannot complete a handshake with
    /// a server that may answer an accepted action on a variant it does not
    /// understand.
    ///
    /// REVERT-PROBE: relax to `PROTOCOL_VERSION - 1` — the exact regression
    /// this guards — and this test reds while
    /// `protocol_version_is_owned_by_broker` stays
    /// green, which is why the two are separate assertions.
    #[test]
    fn full_game_floor_is_current_only_not_a_rollout_window() {
        assert_eq!(
            MIN_SUPPORTED_PROTOCOL, PROTOCOL_VERSION,
            "full-game servers must refuse every stale client; a rollout window here \
             re-admits the v23 pairing that drops the engine-owned family channel"
        );
        // The lobby floor is deliberately looser, and must NOT be tightened to
        // match: lobby traffic carries matchmaking metadata only.
        assert_eq!(LOBBY_MIN_SUPPORTED_PROTOCOL, PROTOCOL_VERSION - 1);
    }

    #[test]
    fn client_message_request_takeback_roundtrips() {
        let msg = ClientMessage::RequestTakeback(None);
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::RequestTakeback(None)));
    }

    #[cfg(any())]
    #[test]
    fn resolve_all_wire_frames_carry_only_server_safe_metadata() {
        let request = ClientMessage::ResolveAll {
            request_id: 7,
            max_resolutions: 5_000,
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"type":"ResolveAll","data":{"request_id":7,"max_resolutions":5000}}"#
        );

        let result = ServerMessage::ResolveAllResult {
            request_id: 7,
            items_resolved: 3,
            total: 52,
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            r#"{"type":"ResolveAllResult","data":{"request_id":7,"items_resolved":3,"total":52}}"#
        );
        assert!(!json.contains("waiting_for"));

        let rejected = ServerMessage::ResolveAllRejected {
            request_id: 7,
            rejection: ActionRejection::new(
                engine::types::action_rejection::ActionRejectionCode::ResolveAllNotReady,
            ),
        };
        assert_eq!(
            serde_json::to_string(&rejected).unwrap(),
            r#"{"type":"ResolveAllRejected","data":{"request_id":7,"rejection":{"code":"resolve_all_not_ready","disposition":"unavailable","message":"Resolve All is not ready to run.","related_object_ids":[]}}}"#
        );

        assert_eq!(
            serde_json::to_string(&ServerMessage::ActionFailed {
                message: "session storage failed".to_string(),
            })
            .unwrap(),
            r#"{"type":"ActionFailed","data":{"message":"session storage failed"}}"#
        );
        assert_eq!(
            serde_json::to_string(&ServerMessage::ResolveAllFailed {
                request_id: 7,
                message: "batch persistence failed".to_string(),
            })
            .unwrap(),
            r#"{"type":"ResolveAllFailed","data":{"request_id":7,"message":"batch persistence failed"}}"#
        );
        assert_eq!(
            serde_json::to_string(&ServerMessage::ManaPaymentPreviewFailed {
                request_id: 7,
                message: "preview lookup failed".to_string(),
            })
            .unwrap(),
            r#"{"type":"ManaPaymentPreviewFailed","data":{"request_id":7,"message":"preview lookup failed"}}"#
        );
    }

    /// R15. The last-action frame the client actually sends carries **no**
    /// `data` key at all, which is byte-identical to the frame every deployed
    /// client already sends. `ClientMessage` is adjacently tagged, and serde
    /// synthesizes a missing-content arm only for unit and newtype variants —
    /// and only an `Option<T>` payload recovers from it. A struct variant here
    /// would reject this frame with ``missing field `data` ``, so this
    /// assertion is what fails if the variant shape regresses.
    #[test]
    fn request_takeback_without_data_decodes_as_last_action() {
        let parsed: ClientMessage =
            serde_json::from_str(r#"{"type":"RequestTakeback"}"#).expect("absent data must decode");
        assert!(matches!(parsed, ClientMessage::RequestTakeback(None)));

        let null_data: ClientMessage =
            serde_json::from_str(r#"{"type":"RequestTakeback","data":null}"#)
                .expect("explicit null data must decode");
        assert!(matches!(null_data, ClientMessage::RequestTakeback(None)));

        // `None` is the wire spelling of "this client predates turn rewind",
        // and the transport normalizes it with `unwrap_or_default()`. Pin the
        // default so that normalization cannot silently change meaning.
        assert_eq!(RewindTarget::default(), RewindTarget::LastAction);
    }

    /// R15. The turn-rewind frame is the only `data`-bearing shape, and its
    /// exact bytes are the contract `ws-adapter.ts` is written against.
    #[test]
    fn request_takeback_turn_start_roundtrips_with_exact_wire_bytes() {
        let msg = ClientMessage::RequestTakeback(Some(RewindTarget::TurnStart { turn_number: 7 }));
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            json,
            r#"{"type":"RequestTakeback","data":{"kind":"turn_start","turn_number":7}}"#
        );
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            ClientMessage::RequestTakeback(Some(RewindTarget::TurnStart { turn_number: 7 }))
        ));

        let last_action = ClientMessage::RequestTakeback(Some(RewindTarget::LastAction));
        let json = serde_json::to_string(&last_action).unwrap();
        assert_eq!(
            json,
            r#"{"type":"RequestTakeback","data":{"kind":"last_action"}}"#
        );
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            ClientMessage::RequestTakeback(Some(RewindTarget::LastAction))
        ));
    }

    /// R15. `rewind_targets` must survive a `StateUpdate` round-trip, must be
    /// omitted from the wire entirely when empty (same shape as
    /// `server_hello_omits_public_url_when_none`), and must decode to an empty
    /// vec when a producer omits it.
    #[test]
    fn state_update_rewind_targets_roundtrip_and_omission() {
        let state = GameState::new_two_player(42);
        let viewer_interaction =
            engine::game::interaction::derive_viewer_interaction(&state, &state, PlayerId(0));
        let build = |rewind_targets: Vec<RewindOption>| ServerMessage::StateUpdate {
            full_key: None,
            state_revision: 4,
            state: ClientState::for_tests(engine::game::filter_state_for_viewer(
                &state,
                PlayerId(0),
            )),
            events: Default::default(),
            legal_actions: vec![],
            auto_pass_recommended: false,
            end_continuous_effect_offers: vec![],
            mana_payment_shortcut_actions: vec![],
            eliminated_players: vec![],
            log_entries: Default::default(),
            spell_costs: HashMap::new(),
            legal_actions_by_object: HashMap::new(),
            activation_block_reasons: HashMap::new(),
            derived: Default::default(),
            viewer_interaction: viewer_interaction.clone(),
            rewind_targets,
            saying: false,
        };

        let populated = build(vec![RewindOption {
            turn_number: 3,
            active_player: PlayerId(1),
        }]);
        let json = serde_json::to_string(&populated).unwrap();
        assert!(json.contains(r#""rewind_targets":[{"turn_number":3,"active_player":1}]"#));
        match serde_json::from_str::<ServerMessage>(&json).unwrap() {
            ServerMessage::StateUpdate { rewind_targets, .. } => {
                assert_eq!(
                    rewind_targets,
                    vec![RewindOption {
                        turn_number: 3,
                        active_player: PlayerId(1),
                    }]
                );
            }
            _ => panic!("wrong variant"),
        }

        let empty = serde_json::to_string(&build(vec![])).unwrap();
        assert!(
            !empty.contains("rewind_targets"),
            "an empty list must not appear on the wire at all"
        );
        match serde_json::from_str::<ServerMessage>(&empty).unwrap() {
            ServerMessage::StateUpdate { rewind_targets, .. } => {
                assert!(rewind_targets.is_empty(), "absent field decodes to empty");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_respond_takeback_roundtrips() {
        let msg = ClientMessage::RespondTakeback { approve: false };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ClientMessage::RespondTakeback { approve } => assert!(!approve),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn client_message_cancel_takeback_roundtrips() {
        let msg = ClientMessage::CancelTakeback;
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ClientMessage = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, ClientMessage::CancelTakeback));
    }

    #[test]
    fn server_message_action_no_op_roundtrips() {
        let json = serde_json::to_string(&ServerMessage::ActionNoOp).unwrap();
        assert_eq!(json, r#"{"type":"ActionNoOp"}"#);
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&json).unwrap(),
            ServerMessage::ActionNoOp
        ));
    }

    #[test]
    fn server_message_state_withheld_wire_shape_roundtrips() {
        let msg = ServerMessage::StateWithheld {
            full_key: None,
            state_revision: 6,
            withheld: WithheldFrame::StateUpdate,
            reason: "too large".to_string(),
            saying: false,
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "StateWithheld",
                "data": {
                    "state_revision": 6,
                    "withheld": { "type": "StateUpdate" },
                    "reason": "too large",
                },
            })
        );
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(json).unwrap(),
            ServerMessage::StateWithheld {
                full_key: None,
                state_revision: 6,
                withheld: WithheldFrame::StateUpdate,
                saying: false,
                ..
            }
        ));
        let saying_msg = ServerMessage::StateWithheld {
            full_key: None,
            state_revision: 7,
            withheld: WithheldFrame::StateUpdate,
            reason: "too large".to_string(),
            saying: true,
        };
        let saying_json = serde_json::to_value(&saying_msg).unwrap();
        assert_eq!(saying_json["data"]["saying"], true);
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(saying_json).unwrap(),
            ServerMessage::StateWithheld {
                state_revision: 7,
                saying: true,
                ..
            }
        ));
        let started = serde_json::to_value(ServerMessage::StateWithheld {
            full_key: None,
            state_revision: 2,
            withheld: WithheldFrame::GameStarted {
                your_player: PlayerId(1),
            },
            reason: String::new(),
            saying: false,
        })
        .unwrap();
        assert_eq!(
            started,
            serde_json::json!({
                "type": "StateWithheld",
                "data": {
                    "state_revision": 2,
                    "withheld": { "type": "GameStarted", "data": { "your_player": 1 } },
                    "reason": "",
                },
            })
        );
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(started).unwrap(),
            ServerMessage::StateWithheld {
                withheld: WithheldFrame::GameStarted {
                    your_player: PlayerId(1)
                },
                ..
            }
        ));
    }

    #[test]
    fn server_message_takeback_requested_roundtrips() {
        let msg = ServerMessage::TakebackRequested {
            requester: PlayerId(1),
            requester_name: "Alice".to_string(),
            voters: vec![PlayerId(0), PlayerId(2)],
        };
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            ServerMessage::TakebackRequested {
                requester,
                requester_name,
                voters,
            } => {
                assert_eq!(requester, PlayerId(1));
                assert_eq!(requester_name, "Alice");
                assert_eq!(voters, vec![PlayerId(0), PlayerId(2)]);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn server_message_takeback_resolved_roundtrips() {
        for resolution in [
            TakebackResolution::Approved,
            TakebackResolution::Declined,
            TakebackResolution::Cancelled,
            TakebackResolution::Withdrawn,
        ] {
            let msg = ServerMessage::TakebackResolved {
                resolution,
                resolved_by: Some(PlayerId(0)),
            };
            let json = serde_json::to_string(&msg).unwrap();
            let parsed: ServerMessage = serde_json::from_str(&json).unwrap();
            match parsed {
                ServerMessage::TakebackResolved {
                    resolution: parsed_resolution,
                    resolved_by,
                } => {
                    assert_eq!(parsed_resolution, resolution);
                    assert_eq!(resolved_by, Some(PlayerId(0)));
                }
                _ => panic!("wrong variant"),
            }
        }
    }

    #[test]
    fn server_message_takeback_resolved_wire_bytes_name_the_resolution() {
        let msg = ServerMessage::TakebackResolved {
            resolution: TakebackResolution::Withdrawn,
            resolved_by: Some(PlayerId(2)),
        };
        assert_eq!(
            serde_json::to_value(&msg).unwrap(),
            serde_json::json!({
                "type": "TakebackResolved",
                "data": { "resolution": "withdrawn", "resolved_by": 2 },
            })
        );
    }

    #[test]
    fn server_message_takeback_resolved_omits_resolved_by_when_none() {
        let msg = ServerMessage::TakebackResolved {
            resolution: TakebackResolution::Declined,
            resolved_by: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(
            !json.contains("resolved_by"),
            "None must be omitted: {json}"
        );
    }

    #[test]
    fn awaited_seats_wire_shape_writes_out_an_empty_list() {
        let list = |seats| ServerMessage::AwaitedSeats {
            full_key: Some(FullSessionKey {
                game_code: "GAME01".to_string(),
                generation: 1,
            }),
            seats,
        };
        let one = AwaitedSeat {
            player: PlayerId(2),
            grace_seconds: 119,
        };
        assert_eq!(
            serde_json::to_string(&list(vec![one])).unwrap(),
            r#"{"type":"AwaitedSeats","data":{"full_key":{"game_code":"GAME01","generation":1},"seats":[{"player":2,"grace_seconds":119}]}}"#
        );
        assert_eq!(
            serde_json::to_string(&list(Vec::new())).unwrap(),
            r#"{"type":"AwaitedSeats","data":{"full_key":{"game_code":"GAME01","generation":1},"seats":[]}}"#
        );
    }

    #[test]
    fn optional_command_correlation_hello_preserves_old_server_fallback() {
        let legacy = serde_json::json!({
            "type": "ServerHello",
            "data": {
                "server_version": "test",
                "build_commit": "test",
                "protocol_version": PROTOCOL_VERSION,
                "mode": "Full",
            },
        });
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(legacy.clone()).unwrap(),
            ServerMessage::ServerHello {
                command_correlation: None,
                ..
            }
        ));
        let mut negotiated = legacy;
        negotiated["data"]["command_correlation"] = serde_json::json!("CommandIdV1");
        let hello: ServerMessage = serde_json::from_value(negotiated.clone()).unwrap();
        assert!(matches!(
            &hello,
            ServerMessage::ServerHello {
                command_correlation: Some(CommandCorrelation::CommandIdV1),
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(hello).unwrap()["data"]["command_correlation"],
            "CommandIdV1"
        );
    }

    /// `ServerMessage` is moved by value through the phase-server handlers, and
    /// unoptimized builds give each temporary its own stack slot. An inline
    /// `GameState` (about 17 KB) overflowed thread stacks, so keep large
    /// payloads boxed.
    #[test]
    fn server_message_stays_small_on_the_stack() {
        let size = std::mem::size_of::<ServerMessage>();
        assert!(size <= 4096, "ServerMessage is {size} bytes");
    }
}
