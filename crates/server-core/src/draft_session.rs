use std::collections::{HashMap, HashSet, VecDeque};

use draft_core::pack_source::PackSource;
use draft_core::types::{
    DraftAction, DraftClockPolicy, DraftConfig, DraftDeckSubmission, DraftFlow, DraftKind,
    DraftPairing, DraftSeat, DraftSelectionPolicy, DraftStatus, PackDistribution, PairingStatus,
    PickClockClassification, PickClockPolicy, PodPolicy, NATIVE_DEFAULT_PICK_TIMER_SECONDS,
};
use draft_core::view::DraftPlayerView;
use engine::database::ComboTable;
use engine::types::format::FormatConfig;
use engine::types::player::PlayerId;
use rand::Rng;
use tracing::{info, warn};

use seat_reducer::types::DeckChoice;

use crate::deck_resolve;
use crate::deck_resolve::deck_data_from_payload;
use crate::persist::{
    CommandReceipt, MatchBinding, PersistedDraftSession, PersistedLobbyMeta, SeatCommandStatus,
    SeatCommandStream,
};
use crate::protocol::{
    answered_draft_prompt, DeckData, DraftCommandKey, DraftStreamGeneration, HostOffers,
    NativeDraftReadings, NativeFifoPolicyIntent, OverrideOffer, PendingCommandOutcome,
    StartAdmission, StartReadiness,
};
use crate::reconnect::ReconnectManager;
use crate::session::{generate_player_token, SessionManager, HOST_AWAY_REFUSAL};

/// Server-side draft session, mirroring `GameSession` for game play.
/// Wraps `draft_core::types::DraftSession` (the pure reducer state) with
/// server-specific concerns: player tokens, connection tracking, reconnect
/// management, timer state, and active match tracking.
pub struct DraftSession {
    pub draft_code: String,
    pub session: draft_core::types::DraftSession,
    /// Per-seat player tokens (seat_index -> token). Empty string = seat not claimed.
    pub player_tokens: Vec<String>,
    pub connected: Vec<bool>,
    pub display_names: Vec<String>,
    pub config: DraftConfig,
    /// Active game sessions spawned at GeneratePairings: match_id -> the
    /// Full lifetime its game was made for.
    pub active_matches: HashMap<String, MatchBinding>,
    /// Lobby metadata -- set at creation, cleared when draft starts.
    pub lobby_meta: Option<PersistedLobbyMeta>,
    /// What drives this session between operations. Chosen once, at
    /// construction, from [`native_flow`]; never serialized.
    pub schedule: DraftSchedule,
    /// The committed command stream of each seat, one per seat on every
    /// session. Moved only by the manager, together with the core result it
    /// describes.
    command_streams: Vec<SeatCommandStream>,
    /// The staged result not yet saved, on either flow: at most one per pod.
    /// Process-local; boxed, as it holds a whole core session.
    pending: Option<Box<PendingResult>>,
    /// Changes with no actor that arrived while a result was held, staged in
    /// arrival order right after that result commits. Process-local, never
    /// saved, like the result they wait behind; non-empty only while a result
    /// is held.
    owed: VecDeque<OwedChange>,
    /// The bindings the settlement found this process does not serve, by
    /// match id, each as it was found: no game here will end them, so the
    /// host's result and its seats' replacement do not wait for one.
    /// Process-local and never saved: each process derives it from its own
    /// settlement. A record counts only while it is the pairing's committed
    /// binding, and a commit that drops or replaces that binding drops it.
    unserved_bindings: HashMap<String, MatchBinding>,
}

/// What drives a native draft session between operations. Process-local: a
/// restore builds a fresh schedule, so nothing here outlives its process.
pub enum DraftSchedule {
    /// The pod-wide pick timer of a legacy pick-and-pass or shared-stack pod.
    Legacy(LegacySchedule),
    /// A private FIFO session: its owner identity and its registered wake.
    Fifo(FifoSchedule),
}

/// The legacy pick timer's process-local state.
#[derive(Default)]
pub struct LegacySchedule {
    /// Server-side remaining pick timer in ms. Injected into DraftPlayerView before send.
    pub timer_remaining_ms: Option<u32>,
    /// The pick timer's own record.
    pub pick_timer: PickTimer,
}

/// The legacy pick timer's record. Only the timer's arming writes `Running`,
/// and only a countdown that reached its deadline writes `Expired`.
#[derive(Debug, Default)]
pub enum PickTimer {
    /// No countdown owns the pod: none was armed since it was built or
    /// restored, or its countdown ended because the pod left `Drafting`.
    #[default]
    Unarmed,
    /// A countdown owns the pod; only the task this handle names may write,
    /// send or expire.
    Running(tokio::task::JoinHandle<()>),
    /// A countdown reached its deadline and took itself out; the pod's next
    /// commit in `Drafting` arms a fresh window.
    Expired,
}

/// A FIFO session's process-local schedule. Its fields are private: only the
/// manager moves them.
pub struct FifoSchedule {
    owner: DraftOwnerId,
    wake: Option<FifoWake>,
}

impl FifoSchedule {
    /// A fresh owner with no registration.
    fn new(owner: DraftOwnerId) -> Self {
        Self { owner, wake: None }
    }

    /// Clears the registration and aborts its task, if any.
    fn abort_wake(&mut self) {
        if let Some(task) = self.wake.take().and_then(|wake| wake.task) {
            task.abort();
        }
    }
}

/// The identity of one installed FIFO session. A later owner of the same code
/// gets a different identity, so nothing bound to this one moves to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftOwnerId(u64);

/// The authority a FIFO wake carries: which owner registered it, which
/// registration of that owner it is, and the core deadline it waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FifoWakeRegistration {
    owner: DraftOwnerId,
    serial: u64,
    due_ms: u64,
}

impl FifoWakeRegistration {
    /// The core deadline, in epoch milliseconds, this wake waits for.
    pub fn due_ms(&self) -> u64 {
        self.due_ms
    }
}

struct FifoWake {
    registration: FifoWakeRegistration,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// A staged result and the row it is saved as, held until the save lands,
/// with the follow-ups its commit runs.
struct PendingResult {
    candidate: draft_core::types::DraftSession,
    /// The candidate lobby metadata, committed together with `candidate`.
    lobby_meta: Option<PersistedLobbyMeta>,
    /// The candidate command streams, committed together with `candidate`.
    streams: Vec<SeatCommandStream>,
    /// The candidate record of spawned games, committed together with
    /// `candidate`: the row that records a game's result drops its entry.
    active_matches: HashMap<String, MatchBinding>,
    /// The seat command whose result this is; `None` for a result with no
    /// keyed actor.
    held: Option<HeldSeatCommand>,
    pick_timer: PickTimerFollowUp,
    row: String,
}

/// What a legacy pod's pick timer does when a result commits, latched when
/// the result is staged. Always `Keep` on a FIFO pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickTimerFollowUp {
    /// A new pick window began: arm a fresh full window.
    Rearm,
    Keep,
}

/// How a server change's pick-timer follow-up is decided from the committed
/// and candidate cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickTimerRule {
    /// `Rearm` when a new pick window begins ([`should_rearm_pick_timer`]).
    OnNewWindow,
    /// `Rearm` whenever the candidate is still drafting.
    WhileDrafting,
    Never,
}

/// The seats a server auto-pick acts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoPickSeats {
    /// Every seat that still owes a decision, read on the stage's own clone
    /// of the committed core.
    Owing,
    Seat(u8),
}

/// A change the server makes to a legacy pod with no keyed actor.
#[derive(Debug, Clone)]
pub enum ServerChange {
    /// A trusted server action.
    Action(DraftAction),
    /// Auto-picks for `seats`, each through draft-core's reducer.
    AutoPick {
        seats: AutoPickSeats,
        pick_timer: PickTimerRule,
    },
}

/// A committed result's follow-ups, returned by
/// [`DraftSessionManager::commit_pending_result`]. Every committed result is
/// published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommittedResult {
    pub held: Option<HeldSeatCommand>,
    pub pick_timer: PickTimerFollowUp,
}

/// A change with no actor and no other retry, kept while an earlier result is
/// held and staged right after it commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwedChange {
    /// A match game's result, recorded for the binding it was settled from:
    /// its commit drops that binding only while it still stands.
    MatchResult {
        match_id: String,
        winner_seat: Option<u8>,
        binding: MatchBinding,
    },
    ConnectionMark {
        seat: usize,
        connected: bool,
    },
    /// A binding whose lifetime ended with no result: its pairing is served
    /// again.
    ReleaseBinding {
        match_id: String,
        binding: MatchBinding,
    },
}

/// A legacy pick window: `(status, current_pack_number, pick_number)`.
pub type DraftPickWindow = (DraftStatus, u8, u8);

/// Whether a legacy commit from `before` to `after` begins a new pick window:
/// the draft's start, or a completed round that advanced the pack or pick.
pub fn should_rearm_pick_timer(
    before: Option<DraftPickWindow>,
    after: Option<DraftPickWindow>,
) -> bool {
    let Some(after) = after else {
        return false;
    };
    if after.0 != DraftStatus::Drafting {
        return false;
    }
    match before {
        Some((DraftStatus::Lobby, _, _)) => true,
        Some((DraftStatus::Drafting, pack, pick)) => after.1 != pack || after.2 != pick,
        _ => false,
    }
}

/// The pick window of a core session.
fn pick_window(core: &draft_core::types::DraftSession) -> DraftPickWindow {
    (core.status, core.current_pack_number, core.pick_number)
}

/// The seat command whose staged result is held until its save lands: the
/// seat that sent it and the key it was sent under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldSeatCommand {
    pub seat: usize,
    pub key: DraftCommandKey,
}

/// A seat command's answer from its seat's committed stream, for every key
/// that is not staged.
#[derive(Debug, Clone)]
pub enum SeatCommandAnswer {
    /// The key's original result (the view boxed, so the answer stays small
    /// beside its unit variants).
    Committed {
        prompt_id: Option<draft_core::types::DraftPromptId>,
        view: Box<DraftPlayerView>,
        /// The readings its receipt keeps; `None` on a receipt an earlier
        /// build saved.
        readings: Option<NativeDraftReadings>,
    },
    /// The key is at or below the fence.
    ReceiptExpired,
    /// The key names a closed or never-granted generation.
    StreamClosed,
    /// The key is not above the newest receipt of the open generation.
    Stale,
}

/// What staging a seat command produced. There is no unchanged arm: a staged
/// keyed command always records its receipt.
#[derive(Debug, Clone)]
pub enum SeatCommandStage {
    /// The key was not new: its answer, with nothing staged.
    Answered(SeatCommandAnswer),
    /// A result is staged and must be saved before it is committed.
    Staged,
}

/// A seat's next stream generation and the row that saves it. Built by
/// [`DraftSessionManager::stage_stream_grant`] and consumed by
/// [`DraftSessionManager::commit_stream_grant`]; never stored in the session.
#[derive(Debug)]
pub struct StreamGrant {
    seat: usize,
    generation: DraftStreamGeneration,
    /// The seat this grant claims for a joining player; `None` for a grant to
    /// a seat its player already holds.
    claim: Option<SeatClaim>,
    /// The core the row saves, installed by the commit, so the saved core and
    /// the installed core are one value.
    core: draft_core::types::DraftSession,
    /// Whether `core` differs from the committed core it was built from.
    changed: bool,
    row: String,
}

impl StreamGrant {
    /// The row to save before the grant is committed.
    pub fn row(&self) -> &str {
        &self.row
    }

    /// Whether the grant changes what the pod's views show: a claim (its
    /// name and mark), or a return that moves the seat's mark. A grant to a
    /// seat already marked connected changes nothing.
    pub fn changes_core(&self) -> bool {
        self.changed
    }

    /// The seat this grant is for.
    pub fn seat(&self) -> usize {
        self.seat
    }

    /// The token a joining player is issued, when the grant claims its seat.
    pub fn claimed_token(&self) -> Option<&str> {
        self.claim.as_ref().map(|claim| claim.token.as_str())
    }
}

/// A seat claimed by a joining player: the token it is issued and the name it
/// joined under. Installed only by [`DraftSessionManager::commit_stream_grant`],
/// after the row that records it is saved.
#[derive(Debug)]
pub struct SeatClaim {
    token: String,
    display_name: String,
}

/// A lapsed lobby guest's seat released, and the row that saves the release.
/// Built by [`DraftSessionManager::stage_seat_release`] and consumed by
/// [`DraftSessionManager::commit_seat_release`].
#[derive(Debug)]
pub struct SeatRelease {
    seat: usize,
    token: String,
    /// The core the row saves (the seat unnamed and marked not connected),
    /// installed by the commit, so the saved core and the installed core are
    /// one value.
    core: draft_core::types::DraftSession,
    row: String,
}

impl SeatRelease {
    /// The row to save before the release is committed.
    pub fn row(&self) -> &str {
        &self.row
    }
}

/// Which native runtime flow a core session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeRowFlow {
    Legacy,
    Fifo,
}

/// The one classification of a core session: a core the legacy admission
/// accepts runs the legacy flow; every other core (a FIFO core, or a
/// legacy-flow core carrying FIFO state) is FIFO.
pub fn native_flow(core: &draft_core::types::DraftSession) -> NativeRowFlow {
    match core.validate_legacy_admission() {
        Ok(()) => NativeRowFlow::Legacy,
        Err(_) => NativeRowFlow::Fifo,
    }
}

/// A pick-and-pass draft is the only kind a FIFO policy intent applies to.
pub const FIFO_POLICY_NOT_PICK_AND_PASS: &str = "only a pick-and-pass draft takes a FIFO policy";

/// The flow and effective policies a native create runs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeCreatePolicy {
    pub flow: DraftFlow,
    pub selection_policy: DraftSelectionPolicy,
    pub clock_policy: DraftClockPolicy,
}

/// The one authority for a native create's flow and effective policies,
/// chosen from the kind's pack distribution, refusing before anything is
/// staged or installed. A procedure whose launch the native server does not
/// serve is refused first. A pick-and-pass kind runs the FIFO flow, its
/// selection policy from the intent (default when absent) and its clock from
/// the create's timer and the intent's Review: an omitted timer is the native
/// default, a positive one is fixed, zero is off; an intent that burns cards
/// with each pick is refused, since a native seat submits no burns. Every
/// other distribution keeps the legacy flow with default policies and refuses
/// an intent.
pub fn native_create_policy(
    kind: DraftKind,
    timer_seconds: Option<u32>,
    intent: Option<&NativeFifoPolicyIntent>,
) -> Result<NativeCreatePolicy, String> {
    let procedure = kind.procedure();
    native_launch_admission(procedure).map_err(String::from)?;
    match procedure.distribution {
        PackDistribution::PickAndPass => {
            if let Some(intent) = intent {
                native_selection_admission(&intent.selection).map_err(String::from)?;
            }
            Ok(NativeCreatePolicy {
                flow: DraftFlow::FifoAsync,
                selection_policy: intent.map(|intent| intent.selection).unwrap_or_default(),
                clock_policy: DraftClockPolicy::native(
                    timer_seconds,
                    intent.map_or(0, |intent| intent.review_seconds),
                )
                .map_err(|error| format!("Draft error: {error}"))?,
            })
        }
        PackDistribution::AllAtOnce | PackDistribution::SharedStackPiles { .. } => match intent {
            Some(_) => Err(FIFO_POLICY_NOT_PICK_AND_PASS.to_string()),
            None => Ok(NativeCreatePolicy {
                flow: DraftFlow::LegacyBarrier,
                selection_policy: DraftSelectionPolicy::default(),
                clock_policy: DraftClockPolicy::default(),
            }),
        },
    }
}

/// The one launch check of a native pod, read from core's typed launch
/// capability: a procedure whose post-draft launch the native server does not
/// serve is refused. The create and the native restore both call it, so a
/// saved row of such a procedure, whoever wrote it, is refused as its create
/// is.
pub fn native_launch_admission(
    procedure: draft_core::types::DraftProcedure,
) -> Result<(), &'static str> {
    match procedure.launch_capability() {
        draft_core::types::DraftLaunchCapability::None => Ok(()),
        draft_core::types::DraftLaunchCapability::CommanderMultiplayer => {
            Err(NATIVE_LAUNCH_UNSERVED)
        }
    }
}

/// The one selection check of a native FIFO pod: a policy that burns cards
/// with each pick is refused, since a native seat submits no burns. The create
/// and the native restore of a FIFO row both call it.
pub fn native_selection_admission(selection: &DraftSelectionPolicy) -> Result<(), &'static str> {
    if selection.burns_per_pick > 0 {
        return Err(NATIVE_BURNS_UNSUBMITTABLE);
    }
    Ok(())
}

/// Who submits a FIFO operation: a seat, resolved from its token, or the
/// server itself (start, control, clock expiry).
#[derive(Debug, Clone, Copy)]
pub enum DraftActor<'a> {
    Seat { token: &'a str },
    Server,
}

/// What staging a FIFO operation produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FifoStaged {
    /// The operation left the committed core as it was; nothing to save.
    Unchanged,
    /// A result is staged and must be saved before it is committed.
    Pending,
}

/// A validated native session and the row it will be saved as, not yet
/// installed in the manager.
pub struct StagedFifoSession {
    session: DraftSession,
    row: String,
}

impl StagedFifoSession {
    pub fn draft_code(&self) -> &str {
        &self.session.draft_code
    }

    pub fn row(&self) -> &str {
        &self.row
    }

    pub fn player_tokens(&self) -> &[String] {
        &self.session.player_tokens
    }
}

/// An operation is refused while an earlier result is unsaved.
pub const FIFO_RESULT_UNSAVED: &str = "the previous draft result has not been saved";
/// A FIFO operation names a session that runs the legacy flow.
pub const NOT_A_FIFO_SESSION: &str = "this draft session does not run the FIFO flow";
/// A legacy server change names a session that runs the FIFO flow.
pub const NOT_A_LEGACY_SESSION: &str = "this draft session does not run the legacy flow";
/// The internal FIFO restore was handed a legacy row.
pub const LEGACY_ROW_NOT_PRIVATE_FIFO: &str =
    "a legacy draft row restores only through the native restore";
/// A FIFO install names a code a session already holds.
pub const DRAFT_CODE_RESIDENT: &str = "a draft session already holds this code";
/// A restore was handed streams that are not one per seat.
pub const STREAM_COUNT_MISMATCH: &str = "persisted command streams do not match core seats";
/// A client start on a pod with a seat that is neither a bot nor a connected
/// player.
pub const START_NEEDS_EVERY_SEAT_FILLED: &str =
    "every seat must hold a bot or a connected player before the draft starts";
/// The host's replacement of a seat whose current match game has not
/// reported its result.
pub const REPLACE_WAITS_FOR_THE_SEATS_GAME: &str =
    "this seat's match game has not reported its result yet";
/// The host's replacement of its own seat.
pub const HOST_SEAT_STAYS_HUMAN: &str = "the host's own seat is never replaced with a bot";
/// The host's result for a Competitive pod's pairing of two human seats,
/// whose games report their own results.
pub const HOST_RESULT_NEEDS_A_BOT_SEAT: &str =
    "on a competitive pod the host records results only for pairings with a bot seat";
/// The host's result for a pairing whose match game is still running.
pub const HOST_RESULT_WAITS_FOR_THE_GAME: &str =
    "this pairing's match game has not reported its result yet";
/// The host's replacement of a seat that is already a bot.
pub const REPLACE_ONLY_A_HUMAN_SEAT: &str = "only a player's seat can be replaced with a bot";
/// The host's replacement of a seat once the pod is over.
pub const REPLACE_POD_IS_OVER: &str = "seats are no longer replaced once the draft is over";
/// A native create of a procedure whose launch the native server does not serve.
pub const NATIVE_LAUNCH_UNSERVED: &str = "this draft kind cannot be hosted on this server";
/// A native create whose selection policy burns cards with every pick.
pub const NATIVE_BURNS_UNSUBMITTABLE: &str = "a hosted draft cannot burn cards with each pick";

/// A claimed human seat's connection, as core's connection mark records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanPresence {
    Connected,
    Disconnected,
}

/// What a native seat holds, as every seat's view publishes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatOccupancy {
    /// An unclaimed human seat: published with no name.
    Open,
    /// A claimed human seat and its connection.
    Human(HumanPresence),
    /// A bot seat: filled for the rest of the pod.
    Bot,
}

impl SeatOccupancy {
    /// Filled: a bot seat, or a claimed human seat that is connected.
    pub fn filled(self) -> bool {
        match self {
            Self::Bot | Self::Human(HumanPresence::Connected) => true,
            Self::Open | Self::Human(HumanPresence::Disconnected) => false,
        }
    }
}

/// A seat's view with the readings published beside it, read together.
#[derive(Debug, Clone)]
pub struct SeatPublication {
    pub view: DraftPlayerView,
    pub readings: NativeDraftReadings,
}

/// One native pod's table as the server judges and publishes it: a core
/// (committed, or a staged candidate), the wrapper's seat claims (a non-empty
/// token is a claim), the record of spawned games, and the bindings recorded
/// unserved. The one authority for a host command's admission and for every
/// reading the host is shown of it.
struct NativeTable<'a> {
    core: &'a draft_core::types::DraftSession,
    claims: &'a [String],
    bindings: &'a HashMap<String, MatchBinding>,
    unserved: &'a HashMap<String, MatchBinding>,
}

impl NativeTable<'_> {
    /// Every seat's occupancy: core's seat kind, the wrapper's claim, and
    /// core's connection mark (with the default the view projects).
    fn occupancy(&self) -> Vec<SeatOccupancy> {
        self.core
            .seats
            .iter()
            .enumerate()
            .map(|(seat, kind)| match kind {
                DraftSeat::Bot { .. } => SeatOccupancy::Bot,
                DraftSeat::Human { .. } => {
                    if self.claims.get(seat).is_none_or(String::is_empty) {
                        SeatOccupancy::Open
                    } else if self
                        .core
                        .connected_seats
                        .get_or(u8::try_from(seat).unwrap_or(u8::MAX), true)
                    {
                        SeatOccupancy::Human(HumanPresence::Connected)
                    } else {
                        SeatOccupancy::Human(HumanPresence::Disconnected)
                    }
                }
            })
            .collect()
    }

    /// The lobby's start readiness: the seats filled now, and the answer a
    /// start gets. Core's start check is asked first, so a pod past its lobby
    /// reads `PastLobby` whoever is seated; the start check refuses exactly
    /// where this answers `WaitsForSeats`.
    fn start_readiness(&self) -> StartReadiness {
        let occupancy = self.occupancy();
        let filled_seats = occupancy
            .iter()
            .enumerate()
            .filter(|(_, occupancy)| occupancy.filled())
            .filter_map(|(seat, _)| u8::try_from(seat).ok())
            .collect();
        let start = match self.core.start_draft_admission() {
            Err(_) => StartAdmission::PastLobby,
            Ok(()) if occupancy.iter().copied().all(SeatOccupancy::filled) => {
                StartAdmission::Admitted
            }
            Ok(()) => StartAdmission::WaitsForSeats,
        };
        StartReadiness {
            filled_seats,
            start,
        }
    }

    /// Whether a pairing of the current round that holds `seat` has a spawned
    /// game whose binding still stands: the game has not reported its result,
    /// since the row that records a game's result drops its binding. A
    /// binding recorded unserved has no game here to report.
    fn seat_has_unreported_game(&self, seat: usize) -> bool {
        seat_has_unreported_game_in(self.core, self.bindings, self.unserved, seat)
    }

    /// The one check of a host's table command against this table, after the
    /// client authority: core's own check of the command first, then the
    /// native rules. A refusal changes nothing. Every other action passes.
    fn admit_host_command(&self, action: &DraftAction) -> Result<(), String> {
        let core_refusal = |error: draft_core::types::DraftError| format!("Draft error: {error}");
        match action {
            DraftAction::StartDraft => match self.start_readiness().start {
                StartAdmission::PastLobby => {
                    self.core.start_draft_admission().map_err(core_refusal)
                }
                StartAdmission::WaitsForSeats => Err(START_NEEDS_EVERY_SEAT_FILLED.to_string()),
                StartAdmission::Admitted => Ok(()),
            },
            DraftAction::ReplaceSeatWithBot { seat, .. } => {
                self.core
                    .replace_seat_admission(*seat)
                    .map_err(core_refusal)?;
                let seat = usize::from(*seat);
                if self.seat_has_unreported_game(seat) {
                    Err(REPLACE_WAITS_FOR_THE_SEATS_GAME.to_string())
                } else if matches!(self.core.seats.get(seat), Some(DraftSeat::Bot { .. })) {
                    Err(REPLACE_ONLY_A_HUMAN_SEAT.to_string())
                } else if !replacement_offered_in(self.core.status) {
                    Err(REPLACE_POD_IS_OVER.to_string())
                } else {
                    Ok(())
                }
            }
            DraftAction::ReportMatchResult {
                match_id,
                winner_seat,
            } => {
                let pairing = self
                    .core
                    .match_result_admission(match_id, *winner_seat)
                    .map_err(core_refusal)?;
                self.host_result_restriction(pairing)
            }
            DraftAction::AdvanceRound => self
                .core
                .advance_round_admission()
                .map(|_| ())
                .map_err(core_refusal),
            DraftAction::Select { .. }
            | DraftAction::AdvanceClock
            | DraftAction::Pick { .. }
            | DraftAction::PickWithDraftEffect { .. }
            | DraftAction::SubmitDeck { .. }
            | DraftAction::SharedStackDecision { .. }
            | DraftAction::Control { .. }
            | DraftAction::GeneratePairings
            | DraftAction::SetSeatConnected { .. } => Ok(()),
        }
    }

    /// The native rules on a host's result for the pairing at `pairing`: a
    /// Competitive pod takes one only for a pairing that holds a bot seat (its
    /// human pairings' games report their own), and no pod takes one while
    /// the pairing's game still runs: its binding stands and this process has
    /// not found it unserved.
    fn host_result_restriction(&self, pairing: usize) -> Result<(), String> {
        let Some(pairing) = self.core.pairings.get(pairing) else {
            return Ok(());
        };
        match self.core.config.pod_policy {
            PodPolicy::Competitive if !pairing_holds_bot_seat(self.core, pairing) => {
                return Err(HOST_RESULT_NEEDS_A_BOT_SEAT.to_string());
            }
            PodPolicy::Competitive | PodPolicy::Casual => {}
        }
        if binding_awaits_its_game(self.bindings, self.unserved, &pairing.match_id) {
            return Err(HOST_RESULT_WAITS_FOR_THE_GAME.to_string());
        }
        Ok(())
    }

    /// Whether the host's seat may send `action` now: the client authority,
    /// then this table's admission.
    fn host_may(&self, action: DraftAction) -> bool {
        authorize_client_draft_action(DRAFT_HOST_SEAT, action)
            .and_then(|action| self.admit_host_command(&action))
            .is_ok()
    }

    /// What the host may do now: exactly the candidate host commands the
    /// client authority and [`Self::admit_host_command`] both accept. The
    /// candidates are every seat's replacement, each current-round pairing's
    /// result for either of its seats or a draw, and `AdvanceRound`.
    fn host_offers(&self) -> HostOffers {
        let replace_seats = (0..self.core.seats.len())
            .filter_map(|seat| u8::try_from(seat).ok())
            .filter(|seat| {
                self.host_may(DraftAction::ReplaceSeatWithBot {
                    seat: *seat,
                    name: None,
                })
            })
            .collect();
        let override_results: Vec<OverrideOffer> = self
            .core
            .pairings
            .iter()
            .filter(|pairing| pairing.round == self.core.current_round)
            .filter_map(|pairing| {
                let winner_seats: Vec<Option<u8>> =
                    [Some(pairing.players[0].0), Some(pairing.players[1].0), None]
                        .into_iter()
                        .filter(|winner_seat| {
                            self.host_may(DraftAction::ReportMatchResult {
                                match_id: pairing.match_id.clone(),
                                winner_seat: *winner_seat,
                            })
                        })
                        .collect();
                (!winner_seats.is_empty()).then(|| OverrideOffer {
                    match_id: pairing.match_id.clone(),
                    winner_seats,
                })
            })
            .collect();
        let advance_round = self
            .host_may(DraftAction::AdvanceRound)
            .then(|| self.core.advance_round_admission().ok())
            .flatten();
        HostOffers {
            replace_seats,
            override_matches: override_results
                .iter()
                .map(|offer| offer.match_id.clone())
                .collect(),
            override_results,
            advance_round,
        }
    }

    /// The readings published beside `seat`'s view: the start readiness for
    /// every seat, and the host's offers for the host's seat alone.
    fn readings(&self, seat: usize) -> NativeDraftReadings {
        NativeDraftReadings {
            start: self.start_readiness(),
            host_offers: (seat == DRAFT_HOST_SEAT).then(|| self.host_offers()),
        }
    }

    /// The committed binding `action` releases in its own row: a host's
    /// result for a pairing whose binding is the one recorded unserved, so
    /// no game here will end it. `None` for every other action.
    fn binding_released_by(&self, action: &DraftAction) -> Option<(&str, &MatchBinding)> {
        match action {
            DraftAction::ReportMatchResult { match_id, .. } => self
                .bindings
                .get_key_value(match_id)
                .filter(|(match_id, binding)| self.unserved.get(*match_id) == Some(*binding))
                .map(|(match_id, binding)| (match_id.as_str(), binding)),
            DraftAction::StartDraft
            | DraftAction::ReplaceSeatWithBot { .. }
            | DraftAction::AdvanceRound
            | DraftAction::Select { .. }
            | DraftAction::AdvanceClock
            | DraftAction::Pick { .. }
            | DraftAction::PickWithDraftEffect { .. }
            | DraftAction::SubmitDeck { .. }
            | DraftAction::SharedStackDecision { .. }
            | DraftAction::Control { .. }
            | DraftAction::GeneratePairings
            | DraftAction::SetSeatConnected { .. } => None,
        }
    }
}

/// Whether the binding of `match_id` still awaits its game: it stands in
/// `bindings` and is not the one recorded unserved, which no game here will
/// end.
fn binding_awaits_its_game(
    bindings: &HashMap<String, MatchBinding>,
    unserved: &HashMap<String, MatchBinding>,
    match_id: &str,
) -> bool {
    bindings
        .get(match_id)
        .is_some_and(|binding| unserved.get(match_id) != Some(binding))
}

/// Whether a pairing of `core`'s current round that holds `seat` has a
/// spawned game whose binding still stands in `active_matches`: the game has
/// not reported its result, since the row that records a game's result drops
/// its binding. Whatever the pod's status: the binding alone decides, and a
/// binding recorded in `unserved` has no game here to report.
fn seat_has_unreported_game_in(
    core: &draft_core::types::DraftSession,
    active_matches: &HashMap<String, MatchBinding>,
    unserved: &HashMap<String, MatchBinding>,
    seat: usize,
) -> bool {
    let Ok(seat) = u8::try_from(seat) else {
        return false;
    };
    let player = PlayerId(seat);
    core.pairings.iter().any(|pairing| {
        pairing.round == core.current_round
            && pairing.players.contains(&player)
            && binding_awaits_its_game(active_matches, unserved, &pairing.match_id)
    })
}

/// Whether `pairing` holds a native bot seat. Such a pairing plays no game
/// (a bot seat plays none, even when it holds the deck its replaced human
/// submitted), and the host's result ends it.
fn pairing_holds_bot_seat(core: &draft_core::types::DraftSession, pairing: &DraftPairing) -> bool {
    pairing.players.iter().any(|player| {
        matches!(
            core.seats.get(usize::from(player.0)),
            Some(DraftSeat::Bot { .. })
        )
    })
}

/// Whether the host may replace a seat in `status`: in every status the
/// server serves it, and not once the pod is over.
fn replacement_offered_in(status: DraftStatus) -> bool {
    match status {
        DraftStatus::Lobby
        | DraftStatus::Drafting
        | DraftStatus::Review
        | DraftStatus::Paused
        | DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete => true,
        DraftStatus::Complete | DraftStatus::Abandoned => false,
    }
}

/// What a draft seat's lapsed reconnect grace triggers: the server action
/// that acts on it, or nothing. The one classification the expiry sweep acts
/// on and a late return is judged by, so the two never disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LapseConsequence {
    /// An unstarted pod whose host lapsed: its delete-first reap.
    ReapPod,
    /// An unstarted pod's lapsed guest: its seat's saved release.
    ReleaseSeat,
    /// A legacy drafting seat: its auto-pick through the fence.
    AutoPick,
    /// The server performs no transition on this lapse.
    Nothing,
}

/// `seat`'s lapse consequence on `session` now. A `Lobby` host seat is reaped
/// even when it is a bot (only a row an earlier build wrote holds one, and its
/// pod has no human host who can return or start it); every other bot seat's
/// lapse triggers nothing, since no credential reaches a bot seat. Core's
/// clock owns a FIFO pod's drafting expiry, and no status after drafting acts
/// on a lapse.
pub fn lapse_consequence(session: &DraftSession, seat: usize) -> LapseConsequence {
    let bot = matches!(session.session.seats.get(seat), Some(DraftSeat::Bot { .. }));
    match session.session.status {
        DraftStatus::Lobby if seat == DRAFT_HOST_SEAT => LapseConsequence::ReapPod,
        DraftStatus::Lobby if bot => LapseConsequence::Nothing,
        DraftStatus::Lobby => LapseConsequence::ReleaseSeat,
        DraftStatus::Drafting => match (&session.schedule, bot) {
            (DraftSchedule::Legacy(_), false) => LapseConsequence::AutoPick,
            (DraftSchedule::Legacy(_), true) | (DraftSchedule::Fifo(_), _) => {
                LapseConsequence::Nothing
            }
        },
        DraftStatus::Review
        | DraftStatus::Paused
        | DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete
        | DraftStatus::Complete
        | DraftStatus::Abandoned => LapseConsequence::Nothing,
    }
}

/// The next bot seat that owes a selection, with core's selection for it.
#[derive(Debug, Clone, PartialEq)]
pub enum BotSelection {
    /// A FIFO bot head: core's `legal_auto_selection` for its current prompt.
    Fifo { seat: u8, action: DraftAction },
    /// A legacy bot seat owing the pick timer's auto-pick: a random pick of
    /// the kind's step, or a shared-stack turn's forced decision.
    Legacy { seat: u8 },
}

/// Refuses a FIFO core with the shared runtime text.
fn refuse_fifo_core(core: &draft_core::types::DraftSession) -> Result<(), String> {
    match native_flow(core) {
        NativeRowFlow::Legacy => Ok(()),
        NativeRowFlow::Fifo => Err(draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string()),
    }
}

/// Refuses a resident FIFO session on a public entry, before any other check.
fn refuse_fifo_resident(session: &DraftSession) -> Result<(), String> {
    refuse_fifo_core(&session.session)
}

impl DraftSession {
    /// Returns the seat index for the given token, if valid: only a seat the
    /// committed core holds as human answers to its token.
    pub fn seat_for_token(&self, token: &str) -> Option<usize> {
        // CR 905.1c: during the draft a player can look only at the pack they are drafting from, the cards they have drafted, and revealed or face-up drafted cards; a replaced player's credential no longer reaches the seat's pack or picks.
        self.player_tokens
            .iter()
            .enumerate()
            .find(|(seat, t)| {
                !t.is_empty()
                    && *t == token
                    && !matches!(self.session.seats.get(*seat), Some(DraftSeat::Bot { .. }))
            })
            .map(|(seat, _)| seat)
    }

    /// The committed pod's table: its core, claims, record of games and the
    /// bindings recorded unserved.
    fn table(&self) -> NativeTable<'_> {
        NativeTable {
            core: &self.session,
            claims: &self.player_tokens,
            bindings: &self.active_matches,
            unserved: &self.unserved_bindings,
        }
    }

    /// Every seat's occupancy in the committed pod: core's seat kind, the
    /// seat's claim, and core's connection mark.
    pub fn seat_occupancy(&self) -> Vec<SeatOccupancy> {
        self.table().occupancy()
    }

    /// How many seats are claimed or bots: every seat whose occupancy is not
    /// `Open`. The pod's listing count.
    pub fn occupied_seat_count(&self) -> usize {
        self.seat_occupancy()
            .into_iter()
            .filter(|occupancy| *occupancy != SeatOccupancy::Open)
            .count()
    }

    /// Returns the first seat a join may claim: published open, with no
    /// token. A bot seat is never open.
    pub fn first_open_seat(&self) -> Option<usize> {
        self.seat_occupancy()
            .into_iter()
            .enumerate()
            .find(|(seat, occupancy)| {
                *occupancy == SeatOccupancy::Open
                    && self.player_tokens.get(*seat).is_some_and(String::is_empty)
            })
            .map(|(seat, _)| seat)
    }

    /// Returns true if no seat is open to a join.
    pub fn is_full(&self) -> bool {
        self.first_open_seat().is_none()
    }

    /// Whether a pairing of core's current round that holds `seat` has a
    /// spawned game whose entry still stands in the record: the game has not
    /// reported its result, since the row that records a game's result drops
    /// its entry. Whatever the pod's status: the entry alone decides, and an
    /// entry recorded unserved has no game here to report.
    pub fn seat_has_unreported_game(&self, seat: usize) -> bool {
        seat_has_unreported_game_in(
            &self.session,
            &self.active_matches,
            &self.unserved_bindings,
            seat,
        )
    }

    /// The next bot seat that owes a selection at `now_ms`, with core's own
    /// selection for it; `None` unless the committed core is drafting, and
    /// when only human seats owe. Reads and applies nothing.
    pub fn next_bot_selection(&self, now_ms: u64) -> Option<BotSelection> {
        if self.session.status != DraftStatus::Drafting {
            return None;
        }
        // CR 905.2a: during a draft, there is no active player or system of priority.
        // Visiting eligible bot seats in seat order is the server's scheduling choice.
        let mut bot_seats = self
            .session
            .seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| matches!(seat, DraftSeat::Bot { .. }))
            .filter_map(|(seat, _)| u8::try_from(seat).ok());
        match &self.schedule {
            DraftSchedule::Fifo(_) => {
                // The time core's next operation would observe: core's own
                // clamp, never a server copy of it.
                let now_ms = self.session.clock_reading(now_ms).ok().flatten()?;
                // A head at or past its deadline is core's expiry's to take,
                // and a frozen one waits: core's one admission rule.
                bot_seats.find_map(|seat| {
                    draft_core::pick_pass::legal_auto_selection_at(&self.session, seat, now_ms)
                        .map(|action| BotSelection::Fifo { seat, action })
                })
            }
            DraftSchedule::Legacy(_) => {
                let owing = seats_owing_auto_pick(&self.session, self.player_tokens.len());
                bot_seats
                    .find(|seat| owing.contains(&usize::from(*seat)))
                    .map(|seat| BotSelection::Legacy { seat })
            }
        }
    }

    /// Resolve a draft seat to its current spawned game's binding and
    /// corresponding player seat in that two-player game.
    pub fn active_match_for_seat(
        &self,
        seat: usize,
    ) -> Option<(&DraftPairing, &MatchBinding, PlayerId)> {
        if self.session.status != DraftStatus::MatchInProgress {
            return None;
        }

        let draft_player = PlayerId(u8::try_from(seat).ok()?);
        let pairing = self.session.pairings.iter().find(|pairing| {
            pairing.round == self.session.current_round
                && pairing.status != PairingStatus::Complete
                && pairing.players.contains(&draft_player)
        })?;
        let game_player = pairing
            .players
            .iter()
            .position(|player| *player == draft_player)?;
        let binding = self.active_matches.get(&pairing.match_id)?;

        Some((pairing, binding, PlayerId(game_player as u8)))
    }

    /// The draft seat that plays as `player` in the match `match_id`: the
    /// pairing's `players[player]`, the inverse of the spawn's own mapping
    /// (game player 0 is `players[0]`, game player 1 is `players[1]`). `None`
    /// when no pairing has the match or the player is not one of its two.
    pub fn draft_seat_for_game_player(&self, match_id: &str, player: PlayerId) -> Option<u8> {
        let pairing = self
            .session
            .pairings
            .iter()
            .find(|pairing| pairing.match_id == match_id)?;
        pairing
            .players
            .get(usize::from(player.0))
            .map(|seat| seat.0)
    }

    /// Create a serializable snapshot for disk persistence.
    pub fn to_persisted(&self) -> PersistedDraftSession {
        self.persisted_with_core(&self.session, &self.command_streams)
    }

    /// The committed command stream of each seat.
    pub fn command_streams(&self) -> &[SeatCommandStream] {
        &self.command_streams
    }

    /// This wrapper's row with `core` as its core session and `streams` as
    /// its command streams (the committed ones, or a pending result's
    /// candidate ones). A FIFO session carries no legacy timer, so its row
    /// writes none.
    fn persisted_with_core(
        &self,
        core: &draft_core::types::DraftSession,
        streams: &[SeatCommandStream],
    ) -> PersistedDraftSession {
        self.persisted_with(
            core,
            self.lobby_meta.as_ref(),
            &self.active_matches,
            streams,
        )
    }

    /// [`Self::persisted_with_core`] with `lobby_meta` as its lobby metadata
    /// and `active_matches` as its record of spawned games, so a row always
    /// carries the record its result commits.
    fn persisted_with(
        &self,
        core: &draft_core::types::DraftSession,
        lobby_meta: Option<&PersistedLobbyMeta>,
        active_matches: &HashMap<String, MatchBinding>,
        streams: &[SeatCommandStream],
    ) -> PersistedDraftSession {
        PersistedDraftSession {
            draft_code: self.draft_code.clone(),
            session: core.clone(),
            player_tokens: self.player_tokens.clone(),
            display_names: self.display_names.clone(),
            config: self.config.clone(),
            active_matches: active_matches.clone(),
            lobby_meta: lobby_meta.cloned(),
            timer_remaining_ms: self
                .legacy_schedule()
                .and_then(|legacy| legacy.timer_remaining_ms),
            command_streams: Some(streams.to_vec()),
        }
    }

    /// Whether the host's lobby listing shows the host present, read from
    /// what only a saved commit moves. A human host seat answers with its
    /// connection mark as every seat's view publishes it; core keeps no mark
    /// for a bot seat (and publishes one as connected), so a bot host seat
    /// answers with the wrapper's flag.
    pub fn host_marked_present(&self) -> bool {
        match self.session.seats.get(DRAFT_HOST_SEAT) {
            Some(DraftSeat::Human { .. }) => self
                .view_for_seat(DRAFT_HOST_SEAT)
                .seats
                .get(DRAFT_HOST_SEAT)
                .is_some_and(|seat| seat.connected),
            Some(DraftSeat::Bot { .. }) | None => self
                .connected
                .get(DRAFT_HOST_SEAT)
                .copied()
                .unwrap_or(false),
        }
    }

    /// The legacy pick timer, or `None` for a FIFO session.
    pub fn legacy_schedule(&self) -> Option<&LegacySchedule> {
        match &self.schedule {
            DraftSchedule::Legacy(legacy) => Some(legacy),
            DraftSchedule::Fifo(_) => None,
        }
    }

    /// The legacy pick timer, or `None` for a FIFO session.
    pub fn legacy_schedule_mut(&mut self) -> Option<&mut LegacySchedule> {
        match &mut self.schedule {
            DraftSchedule::Legacy(legacy) => Some(legacy),
            DraftSchedule::Fifo(_) => None,
        }
    }

    fn fifo_schedule(&self) -> Option<&FifoSchedule> {
        match &self.schedule {
            DraftSchedule::Legacy(_) => None,
            DraftSchedule::Fifo(fifo) => Some(fifo),
        }
    }

    fn fifo_schedule_mut(&mut self) -> Option<&mut FifoSchedule> {
        match &mut self.schedule {
            DraftSchedule::Legacy(_) => None,
            DraftSchedule::Fifo(fifo) => Some(fifo),
        }
    }

    /// Restore a draft session from a persisted snapshot.
    ///
    /// All players start disconnected. The legacy schedule has no timer task;
    /// the startup restore arms a full pick window for a pod restored mid-draft.
    pub fn from_persisted(ps: PersistedDraftSession) -> Result<Self, String> {
        Self::try_from_persisted(ps)
    }

    fn from_validated_persisted(
        ps: PersistedDraftSession,
        schedule: DraftSchedule,
        command_streams: Vec<SeatCommandStream>,
    ) -> Self {
        let pod_size = ps.player_tokens.len();
        Self {
            draft_code: ps.draft_code,
            session: ps.session,
            player_tokens: ps.player_tokens,
            connected: vec![false; pod_size],
            display_names: ps.display_names,
            config: ps.config,
            active_matches: ps.active_matches,
            lobby_meta: ps.lobby_meta,
            schedule,
            command_streams,
            pending: None,
            owed: VecDeque::new(),
            unserved_bindings: HashMap::new(),
        }
    }

    /// Validate a disk snapshot before it becomes a live server session.
    ///
    /// The public restore: a FIFO row is refused with the shared runtime text
    /// before its snapshot is validated, and the snapshot is validated before
    /// the streams it carries.
    fn try_from_persisted(mut ps: PersistedDraftSession) -> Result<Self, String> {
        Self::check_persisted_wrapper(&ps)?;
        match native_flow(&ps.session) {
            NativeRowFlow::Fifo => Err(draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string()),
            NativeRowFlow::Legacy => {
                ps.session
                    .validate_persisted_snapshot()
                    .map_err(|error| format!("invalid persisted draft snapshot: {error}"))?;
                let streams = admit_restored_streams(&mut ps)?;
                let schedule = DraftSchedule::Legacy(LegacySchedule {
                    timer_remaining_ms: ps.timer_remaining_ms,
                    pick_timer: PickTimer::Unarmed,
                });
                Ok(Self::from_validated_persisted(ps, schedule, streams))
            }
        }
    }

    /// The wrapper checks every restore shares: the row's code, configuration
    /// and seat vectors agree with its core session, and its tokens are unique.
    fn check_persisted_wrapper(ps: &PersistedDraftSession) -> Result<(), String> {
        let core = &ps.session;
        let seat_count = core.seats.len();
        if ps.draft_code != core.draft_code {
            return Err("persisted draft code does not match core session".to_string());
        }
        if ps.config != core.config {
            return Err("persisted draft configuration does not match core session".to_string());
        }
        if ps.config.pod_size as usize != seat_count
            || ps.player_tokens.len() != seat_count
            || ps.display_names.len() != seat_count
        {
            return Err("persisted draft seat vectors do not match core seats".to_string());
        }
        let mut tokens = std::collections::HashSet::new();
        if ps
            .player_tokens
            .iter()
            .filter(|token| !token.is_empty())
            .any(|token| !tokens.insert(token))
        {
            return Err("persisted draft player tokens must be unique".to_string());
        }
        Ok(())
    }

    /// Inject server-side timer into the filtered view before serializing. A
    /// FIFO session has no legacy timer to inject.
    pub fn view_for_seat(&self, seat: usize) -> DraftPlayerView {
        self.view_of(&self.session, seat)
    }

    /// The committed pod's view for `seat` and the readings published with
    /// it, read together so no send carries one without the other.
    pub fn publication_for_seat(&self, seat: usize) -> SeatPublication {
        self.publication_of(&self.session, &self.active_matches, seat)
    }

    /// `core`'s view for `seat` and its readings over `active_matches`, with
    /// the committed claims, built as [`Self::publication_for_seat`] builds
    /// the committed one.
    fn publication_of(
        &self,
        core: &draft_core::types::DraftSession,
        active_matches: &HashMap<String, MatchBinding>,
        seat: usize,
    ) -> SeatPublication {
        let table = NativeTable {
            core,
            claims: &self.player_tokens,
            bindings: active_matches,
            unserved: &self.unserved_bindings,
        };
        SeatPublication {
            view: self.view_of(core, seat),
            readings: table.readings(seat),
        }
    }

    /// The pod's clock reading at `now_ms` for a frame sent now, through its
    /// core's clamp: `None` on a legacy pod, and (logged) on a core whose
    /// clock cannot be read, so no frame carries a fabricated reading.
    pub fn clock_reading_now(&self, now_ms: u64) -> Option<u64> {
        match self.session.clock_reading(now_ms) {
            Ok(reading) => reading,
            Err(error) => {
                tracing::error!(draft = %self.draft_code, %error, "draft clock reading unavailable");
                None
            }
        }
    }

    /// `core`'s view for `seat`, built as [`Self::view_for_seat`] builds the
    /// committed one.
    fn view_of(&self, core: &draft_core::types::DraftSession, seat: usize) -> DraftPlayerView {
        let mut view = draft_core::view::filter_for_player(core, seat as u8);
        if let Some(legacy) = self.legacy_schedule() {
            view.timer_remaining_ms = legacy.timer_remaining_ms;
            if view.pick_clock.is_none() {
                view.pick_clock = Some(PickClockClassification::from_distribution_and_policy(
                    view.distribution,
                    PickClockPolicy::Fixed {
                        duration_ms: NATIVE_DEFAULT_PICK_TIMER_SECONDS * 1000,
                    },
                ));
            }
        }
        view
    }
}

/// The streams a restored row carries, admitted after its classification:
/// a row an earlier build wrote (none) restores with every seat ungranted; a
/// row with streams keeps them only when there is one per seat and each is
/// valid. Shared by both restores.
fn admit_restored_streams(
    ps: &mut PersistedDraftSession,
) -> Result<Vec<SeatCommandStream>, String> {
    let seats = ps.session.seats.len();
    match ps.command_streams.take() {
        None => Ok(vec![SeatCommandStream::default(); seats]),
        Some(streams) => {
            if streams.len() != seats {
                return Err(STREAM_COUNT_MISMATCH.to_string());
            }
            for (seat, stream) in streams.iter().enumerate() {
                stream.validate(seat)?;
            }
            Ok(streams)
        }
    }
}

/// Seats that still owe a pick this round and have not yet submitted one.
/// Skips seats already recorded in `seats_picked_this_round` so auto-pick
/// sweeps do not hit `SeatAlreadyPickedThisRound` (issue #1193).
pub fn draft_seats_needing_auto_pick(
    session: &mut draft_core::types::DraftSession,
    pod_size: usize,
) -> Vec<usize> {
    let pod_size_u8 = pod_size as u8;
    session
        .seats_picked_this_round
        .ensure_len(pod_size_u8, false);
    seats_owing_auto_pick(session, pod_size)
}

/// [`draft_seats_needing_auto_pick`]'s reading over a shared reference: a
/// seat beyond the picked-this-round flags reads as not yet picked.
fn seats_owing_auto_pick(session: &draft_core::types::DraftSession, pod_size: usize) -> Vec<usize> {
    // Dispatched on the distribution rather than filtered by a pick-and-pass
    // conjunct. The `current_pack` filter below DOMINATES: a shared-stack
    // session leaves `current_pack` all-`None`, so it returns an empty sweep
    // for every such session and any arm placed below it would be dead code.
    match session.kind.procedure().distribution {
        PackDistribution::PickAndPass => (0..pod_size)
            .filter(|&seat_idx| {
                if session.seats_picked_this_round.get(seat_idx as u8) {
                    return false;
                }
                session.current_pack[seat_idx]
                    .as_ref()
                    .is_some_and(|pack| !pack.0.is_empty())
            })
            .collect(),
        // Exactly one seat owes a decision at a time, and it is the engine's
        // `active_seat`. No stack means no session-owed decision at all.
        PackDistribution::SharedStackPiles { .. } => session
            .shared_stack
            .as_ref()
            .map(|state| usize::from(state.active_seat))
            .filter(|seat| *seat < pod_size)
            .into_iter()
            .collect(),
        // An all-at-once kind opens directly in deckbuilding: it has no
        // decision window for a timer to expire on.
        PackDistribution::AllAtOnce => Vec::new(),
    }
}

pub struct DraftSessionManager {
    pub sessions: HashMap<String, DraftSession>,
    pub reconnect: ReconnectManager,
    /// Maps player_token -> draft_code for O(1) token-based lookups.
    token_to_draft: HashMap<String, String>,
    /// The card data this server hosts the engine with. A deck submission's
    /// companion designation is checked against it (CR 702.139a/b); without it
    /// a designation fails closed.
    card_db: Option<std::sync::Arc<engine::database::CardDatabase>>,
    /// The last identity issued to a FIFO owner or wake registration. Never
    /// persisted: nothing that holds an identity outlives its process.
    next_serial: u64,
    /// Codes of saved rows the startup restore retained without installing
    /// (refused or unreadable): their row is the recovery source, so no new
    /// pod is given their code.
    retained_codes: HashSet<String>,
    /// Saved rows the native restore refused because the native server does
    /// not serve their procedure's launch or their selection, by code: what
    /// each of the row's seats is answered when it returns. Process-local and
    /// never saved: each startup restore and each retried restore derives it
    /// again from the row.
    refused_restores: HashMap<String, RefusedRestore>,
}

/// A saved row the native restore refused for what the native server does not
/// serve: the create's own refusal text and the row's seat tokens.
#[derive(Debug, Clone)]
struct RefusedRestore {
    reason: &'static str,
    seat_tokens: HashSet<String>,
}

impl DraftSessionManager {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            reconnect: ReconnectManager::default(),
            token_to_draft: HashMap::new(),
            card_db: None,
            next_serial: 0,
            retained_codes: HashSet::new(),
            refused_restores: HashMap::new(),
        }
    }

    /// Reserves the code of a saved row the startup restore retained, so no
    /// new pod is created under it.
    pub fn retain_code(&mut self, code: &str) {
        self.retained_codes.insert(code.to_string());
    }

    /// The refusal a seat of a row the native restore refused is answered
    /// with when it returns: the create's own text for that row, for one of
    /// the row's seat tokens only.
    pub fn refused_restore_answer(&self, draft_code: &str, token: &str) -> Option<&'static str> {
        self.refused_restores
            .get(draft_code)
            .filter(|refused| refused.seat_tokens.contains(token))
            .map(|refused| refused.reason)
    }

    /// Records a row the native restore refused for what the native server
    /// does not serve, and reserves its code.
    fn refuse_restore(&mut self, draft_code: &str, player_tokens: &[String], reason: &'static str) {
        self.retain_code(draft_code);
        self.refused_restores.insert(
            draft_code.to_string(),
            RefusedRestore {
                reason,
                seat_tokens: player_tokens
                    .iter()
                    .filter(|token| !token.is_empty())
                    .cloned()
                    .collect(),
            },
        );
    }

    /// Whether a resident pod or a retained row holds `code`.
    pub fn holds_code(&self, code: &str) -> bool {
        self.sessions.contains_key(code) || self.retained_codes.contains(code)
    }

    /// The one draw of a new pod's code: the first code from `next` that no
    /// resident pod and no retained row holds.
    pub fn fresh_draft_code_from(&self, mut next: impl FnMut() -> String) -> String {
        loop {
            let code = next();
            if !self.holds_code(&code) {
                return code;
            }
        }
    }

    /// A fresh code from the production generator.
    fn fresh_draft_code(&self) -> String {
        self.fresh_draft_code_from(generate_draft_code)
    }

    /// Issues a fresh identity for a FIFO owner or a wake registration.
    fn mint(&mut self) -> u64 {
        self.next_serial += 1;
        self.next_serial
    }

    /// Supply the server's card database so deck submissions can be checked
    /// against the engine's companion eligibility authority.
    pub fn with_card_db(mut self, db: std::sync::Arc<engine::database::CardDatabase>) -> Self {
        self.card_db = Some(db);
        self
    }

    /// Create a new draft session. Returns (draft_code, player_token, seat_index).
    ///
    /// The creator occupies seat 0. Remaining seats are empty (awaiting joins).
    /// An in-memory constructor: it writes no row. A production create goes
    /// through [`Self::stage_public_legacy`] and the shell's saved install.
    pub fn create_draft(
        &mut self,
        config: DraftConfig,
        display_name: String,
    ) -> (String, String, u8) {
        self.create_draft_from(config, display_name, generate_draft_code)
    }

    /// [`Self::create_draft`] drawing its code from `next`.
    fn create_draft_from(
        &mut self,
        config: DraftConfig,
        display_name: String,
        next: impl FnMut() -> String,
    ) -> (String, String, u8) {
        let draft_code = self.fresh_draft_code_from(next);
        let player_token = generate_player_token();
        let pod_size = config.pod_size as usize;

        let mut player_tokens = vec![String::new(); pod_size];
        player_tokens[0] = player_token.clone();

        let mut connected = vec![false; pod_size];
        connected[0] = true;

        let mut display_names = vec![String::new(); pod_size];
        display_names[0] = display_name.clone();

        // Build draft-core seats -- creator is seat 0, rest are empty humans.
        // Runtime connection state lives in `inner.connected_seats` (post-init
        // mutation below); the wrapper `connected: Vec<bool>` retains its
        // legacy operational role as the local truth.
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i as u8),
                display_name: if i == 0 {
                    display_name.clone()
                } else {
                    String::new()
                },
            })
            .collect();

        let mut inner =
            draft_core::types::DraftSession::new(config.clone(), seats, draft_code.clone());
        // Mirror the initial "only the creator is connected" state into the
        // engine bitmap so `DraftPlayerView.seats[*].connected` reflects it.
        for i in 0..pod_size {
            let _ = draft_core::session::apply(
                &mut inner,
                draft_core::types::DraftAction::SetSeatConnected {
                    seat: i as u8,
                    connected: i == 0,
                },
                None,
            );
        }

        let mut command_streams = vec![SeatCommandStream::default(); pod_size];
        if let Some(host) = command_streams.get_mut(DRAFT_HOST_SEAT) {
            // A fresh default stream always opens its first generation.
            let _ = host.open_next();
        }
        let session = DraftSession {
            draft_code: draft_code.clone(),
            session: inner,
            player_tokens,
            connected,
            display_names,
            config,
            active_matches: HashMap::new(),
            lobby_meta: None,
            schedule: DraftSchedule::Legacy(LegacySchedule::default()),
            command_streams,
            pending: None,
            owed: VecDeque::new(),
            unserved_bindings: HashMap::new(),
        };

        self.token_to_draft
            .insert(player_token.clone(), draft_code.clone());
        self.sessions.insert(draft_code.clone(), session);

        info!(draft = %draft_code, "draft session created");

        (draft_code, player_token, 0)
    }

    /// Join an existing draft. Returns (player_token, seat_index, initial_view).
    /// An in-memory constructor: it writes no row. A production join goes
    /// through [`Self::stage_seat_claim`] and the shell's saved grant.
    pub fn join_draft(
        &mut self,
        draft_code: &str,
        display_name: String,
        password: Option<&str>,
    ) -> Result<(String, u8, DraftPlayerView), String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {}", draft_code))?;
        refuse_fifo_resident(session)?;
        let seat = admit_join(session, password)?;

        let player_token = generate_player_token();
        session.player_tokens[seat] = player_token.clone();
        session.connected[seat] = true;
        session.display_names[seat] = display_name.clone();

        // Update the draft-core seat
        session.session.seats[seat] = DraftSeat::Human {
            player_id: PlayerId(seat as u8),
            display_name,
        };
        // Mirror the connection state into the engine bitmap so the view
        // layer reflects it. Best-effort; the wrapper `connected` is the
        // local operational source.
        let _ = draft_core::session::apply(
            &mut session.session,
            draft_core::types::DraftAction::SetSeatConnected {
                seat: seat as u8,
                connected: true,
            },
            None,
        );

        self.token_to_draft
            .insert(player_token.clone(), draft_code.to_string());

        info!(draft = %draft_code, seat, "player joined draft");

        let view = session.view_for_seat(seat);
        Ok((player_token, seat as u8, view))
    }

    /// Handle a draft action from a player. Validates token -> seat mapping
    /// before delegating to draft-core. Returns views for all seats.
    /// In-memory: it writes no row. A production action goes through
    /// [`Self::stage_seat_command`] and the shell's save-then-publish fence.
    pub fn handle_draft_action(
        &mut self,
        draft_code: &str,
        token: &str,
        action: DraftAction,
        pack_source: Option<&dyn PackSource>,
    ) -> Result<Vec<DraftPlayerView>, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {}", draft_code))?;

        let seat = session
            .seat_for_token(token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        // The WebSocket wire surface is untrusted: the client supplies the
        // action's `seat` field, but the only authority for "who is acting" is
        // the token → seat mapping resolved above. Bind seat-scoped actions to
        // that seat and gate table-authority actions to the host (seat 0).
        // `apply_system_action` deliberately bypasses this for trusted
        // server-internal actions (auto-pick on timer expiry, GameOver
        // auto-report), so bot/auto picks are unaffected.
        let action = authorize_client_draft_action(seat, action)?;
        admit_dormant_action(&session.session, &action)?;
        admit_client_table_action(session, &action)?;
        check_submit_companion(&session.session, self.card_db.as_deref(), &action)?;

        let clears_lobby = matches!(action, DraftAction::StartDraft);

        let _deltas = draft_core::session::apply(&mut session.session, action, pack_source)
            .map_err(|e| {
                warn!(draft = %draft_code, error = %e, "draft action rejected");
                format!("Draft error: {}", e)
            })?;

        if clears_lobby {
            session.lobby_meta = None;
        }

        // Broadcast updated view to all connected seats
        let views: Vec<_> = (0..session.player_tokens.len())
            .map(|i| session.view_for_seat(i))
            .collect();
        Ok(views)
    }

    /// Apply an action without token validation (for server-internal use,
    /// e.g. GameOver auto-report). Lock ordering: always acquire draft_sessions
    /// before sessions (game sessions) to prevent deadlock.
    /// In-memory: it writes no row. A production server change goes through
    /// [`Self::stage_server_change`] and the shell's fence.
    pub fn apply_system_action(
        &mut self,
        draft_code: &str,
        action: DraftAction,
        pack_source: Option<&dyn PackSource>,
    ) -> Result<Vec<DraftPlayerView>, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {}", draft_code))?;
        admit_dormant_action(&session.session, &action)?;
        check_submit_companion(&session.session, self.card_db.as_deref(), &action)?;

        let clears_lobby = matches!(action, DraftAction::StartDraft);

        let _deltas = draft_core::session::apply(&mut session.session, action, pack_source)
            .map_err(|e| {
                warn!(draft = %draft_code, error = %e, "system draft action rejected");
                format!("Draft error: {}", e)
            })?;

        if clears_lobby {
            session.lobby_meta = None;
        }

        let views: Vec<_> = (0..session.player_tokens.len())
            .map(|i| session.view_for_seat(i))
            .collect();
        Ok(views)
    }

    /// Mark a player as disconnected. On a legacy pod it also marks core in
    /// memory and writes no row; a production disconnect records the
    /// departure with [`Self::mark_seat_departed`] and stages the core mark
    /// through the shell's fence.
    pub fn handle_disconnect(
        &mut self,
        draft_code: &str,
        seat: usize,
        disconnected_at: std::time::Instant,
    ) {
        if !self.mark_seat_departed(draft_code, seat, disconnected_at) {
            return;
        }
        let Some(session) = self.sessions.get_mut(draft_code) else {
            return;
        };
        match session.schedule {
            // Mirror into the engine bitmap so the view reflects it.
            DraftSchedule::Legacy(_) => {
                let _ = draft_core::session::apply(
                    &mut session.session,
                    draft_core::types::DraftAction::SetSeatConnected {
                        seat: seat as u8,
                        connected: false,
                    },
                    None,
                );
            }
            // A FIFO seat's connection is the wrapper's flag and its grace
            // record; core's connection marks are not written here.
            DraftSchedule::Fifo(_) => {}
        }
    }

    /// The process-local half of a seat's departure, on either flow: the
    /// wrapper's flag cleared and the reconnect grace recorded at once. Writes
    /// no row and no core mark. `false` when no pod holds the code.
    pub fn mark_seat_departed(
        &mut self,
        draft_code: &str,
        seat: usize,
        disconnected_at: std::time::Instant,
    ) -> bool {
        let Some(session) = self.sessions.get_mut(draft_code) else {
            return false;
        };
        if let Some(connected) = session.connected.get_mut(seat) {
            *connected = false;
        }
        let default_grace = self.reconnect.grace_period;
        self.reconnect.record_disconnect(
            draft_code,
            PlayerId(seat as u8),
            default_grace,
            disconnected_at,
        );
        info!(draft = %draft_code, seat, "player disconnected");
        true
    }

    /// Attempt to reconnect a player. Returns their filtered view on success.
    /// In-memory: it writes no row. A production return goes through
    /// [`Self::admit_return`], the shell's saved grant and
    /// [`Self::mark_seat_attached`].
    pub fn handle_reconnect(
        &mut self,
        draft_code: &str,
        token: &str,
        received_at: std::time::Instant,
    ) -> Result<DraftPlayerView, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {}", draft_code))?;
        refuse_fifo_resident(session)?;

        let seat = session
            .seat_for_token(token)
            .ok_or_else(|| "Invalid player token".to_string())?;

        self.return_verdict(draft_code, seat, received_at)?;
        self.reconnect.consume(draft_code, PlayerId(seat as u8));
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {}", draft_code))?;
        session.connected[seat] = true;
        // Mirror into the engine bitmap so the view reflects it.
        let _ = draft_core::session::apply(
            &mut session.session,
            draft_core::types::DraftAction::SetSeatConnected {
                seat: seat as u8,
                connected: true,
            },
            None,
        );
        Ok(session.view_for_seat(seat))
    }

    /// A seat's return judged against its reconnect grace at `received_at`
    /// (ingress time), consuming nothing: inside grace, or with no record, it
    /// is admitted. A lapsed seat is refused only where its lapse triggers a
    /// server action ([`lapse_consequence`]); where the server performs no
    /// transition on it, the return is admitted, before and after the sweep
    /// alike.
    pub fn return_verdict(
        &self,
        draft_code: &str,
        seat: usize,
        received_at: std::time::Instant,
    ) -> Result<(), String> {
        match self
            .reconnect
            .reconnect_verdict(draft_code, PlayerId(seat as u8), received_at)
        {
            crate::reconnect::ReconnectResult::Ok { .. }
            | crate::reconnect::ReconnectResult::NotFound => Ok(()),
            crate::reconnect::ReconnectResult::Expired => match self
                .sessions
                .get(draft_code)
                .map(|session| lapse_consequence(session, seat))
            {
                Some(LapseConsequence::Nothing) => Ok(()),
                Some(
                    LapseConsequence::ReapPod
                    | LapseConsequence::ReleaseSeat
                    | LapseConsequence::AutoPick,
                )
                | None => Err("Reconnect grace period expired".to_string()),
            },
        }
    }

    /// Marks a seat attached once its grant has landed, on either flow: the
    /// return is judged as [`Self::admit_return`] judged it
    /// ([`Self::return_verdict`]), the grace record consumed, and the
    /// wrapper's flag set. Returns the token's seat.
    pub fn mark_seat_attached(
        &mut self,
        draft_code: &str,
        token: &str,
        received_at: std::time::Instant,
    ) -> Result<usize, String> {
        let seat = self.seat_for_draft_token(draft_code, token)?;
        self.return_verdict(draft_code, seat, received_at)?;
        self.reconnect.consume(draft_code, PlayerId(seat as u8));
        if let Some(session) = self.sessions.get_mut(draft_code) {
            session.connected[seat] = true;
        }
        Ok(seat)
    }

    /// A seat's return on either flow, admitted before anything is staged:
    /// the token's seat, then [`Self::return_verdict`], which consumes
    /// nothing. A refused return keeps its record; the record is consumed
    /// only by [`Self::mark_seat_attached`], after the return's grant
    /// commits.
    pub fn admit_return(
        &self,
        draft_code: &str,
        token: &str,
        received_at: std::time::Instant,
    ) -> Result<usize, String> {
        let session = self
            .sessions
            .get(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        let seat = session
            .seat_for_token(token)
            .ok_or_else(|| "Invalid player token".to_string())?;
        self.return_verdict(draft_code, seat, received_at)?;
        Ok(seat)
    }

    /// O(1) lookup: player_token -> draft_code.
    pub fn draft_for_token(&self, token: &str) -> Option<&str> {
        self.token_to_draft.get(token).map(|s| s.as_str())
    }

    /// Restore a previously persisted draft session, rebuilding the token_to_draft index.
    pub fn restore_session(&mut self, ps: PersistedDraftSession) -> Result<(), String> {
        self.restore_persisted_session(ps)
    }

    /// Restore an untrusted persisted snapshot only after its wrapper and core
    /// session agree. The manager remains unchanged when validation fails.
    pub fn restore_persisted_session(&mut self, ps: PersistedDraftSession) -> Result<(), String> {
        let session = DraftSession::try_from_persisted(ps)?;
        let draft_code = session.draft_code.clone();
        let mut claimed = Vec::new();
        for (seat, token) in session.player_tokens.iter().enumerate() {
            if !token.is_empty() {
                self.token_to_draft
                    .insert(token.clone(), draft_code.clone());
                claimed.push(PlayerId(seat as u8));
            }
        }
        self.sessions.insert(draft_code.clone(), session);
        // A restored seat starts disconnected, so its grace starts now.
        let grace = self.reconnect.grace_period;
        for player in claimed {
            self.reconnect
                .record_disconnect(&draft_code, player, grace, std::time::Instant::now());
        }
        Ok(())
    }

    /// Whether an unstarted pod's host is connected or inside reconnect grace.
    pub fn is_live_lobby_pod(&self, draft_code: &str) -> bool {
        self.sessions.get(draft_code).is_some_and(|session| {
            session.session.status == DraftStatus::Lobby
                && (session.connected[DRAFT_HOST_SEAT]
                    || self
                        .reconnect
                        .is_disconnected(draft_code, PlayerId(DRAFT_HOST_SEAT as u8)))
        })
    }

    /// Reports every lapsed seat whose lapse still owes its transition, by
    /// its [`lapse_consequence`], and acts on none: a `Lobby` host's pod is
    /// owed the shell's delete-first reap, a `Lobby` guest's seat its saved
    /// release, and a legacy `Drafting` seat its auto-pick through the fence.
    /// Those records are kept, with their original deadlines: the reap's
    /// `remove_draft`, the release's commit and the auto-pick's settle end
    /// them, and a transition that fails is reported again by the next sweep.
    /// Every other lapse (one that triggers nothing, a seat already attached,
    /// or a code no pod holds) is consumed here: it triggers nothing, and a
    /// late return is admitted before and after this sweep alike.
    pub fn sweep_expired_seats(&mut self, as_of: std::time::Instant) -> DraftSeatSweep {
        let mut sweep = DraftSeatSweep::default();
        for (draft_code, player) in self.reconnect.expired_players(as_of) {
            let seat = usize::from(player.0);
            let consequence = match self.sessions.get(&draft_code) {
                Some(session) if !session.connected.get(seat).copied().unwrap_or(false) => {
                    lapse_consequence(session, seat)
                }
                Some(_) | None => LapseConsequence::Nothing,
            };
            match consequence {
                LapseConsequence::ReapPod => {
                    if !sweep.host_lapsed.contains(&draft_code) {
                        sweep.host_lapsed.push(draft_code);
                    }
                }
                LapseConsequence::ReleaseSeat => sweep.lapsed_lobby_guests.push((draft_code, seat)),
                LapseConsequence::AutoPick => sweep.lapsed_drafting.push((draft_code, player.0)),
                LapseConsequence::Nothing => self.reconnect.consume(&draft_code, player),
            }
        }
        sweep
    }

    /// Auto-pick a random card for a disconnected seat whose grace period expired.
    ///
    /// Returns `Ok(())` if a pick was made. Only fires during the Drafting phase (D-02).
    /// In-memory, on the committed core: it writes no row. A production
    /// auto-pick is staged as [`ServerChange::AutoPick`] through the fence.
    pub fn pick_random_for_seat(
        &mut self,
        draft_code: &str,
        seat: u8,
        pack_source: Option<&dyn PackSource>,
    ) -> Result<(), String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("draft {draft_code} not found"))?;
        auto_pick_seat_in(&mut session.session, draft_code, seat, pack_source)
    }

    /// Server-internal: generate Swiss/SE pairings when the pod reaches `Pairing`.
    /// In-memory: it writes no row. A production pod generates its pairings
    /// through the fence's match step.
    pub fn ensure_pairings_generated(&mut self, draft_code: &str) -> Result<(), String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if session.session.status != DraftStatus::Pairing {
            return Ok(());
        }
        // The reducer derives the round (`DraftSession::next_pairing_round`);
        // deriving it here is what made round 2 unreachable.
        draft_core::session::apply(&mut session.session, DraftAction::GeneratePairings, None)
            .map_err(|e| format!("GeneratePairings failed: {e}"))?;
        Ok(())
    }

    /// Spawn 2-player game sessions for pending pairings in `round` using
    /// submitted decks. Each game, once created in the registry, has its Full
    /// lifetime durably allocated by `mint` before its pairing is bound to it,
    /// so a binding never names a lifetime that was not allocated; a game
    /// whose allocation fails is removed and its pairing skipped.
    pub fn spawn_match_games_for_round(
        &mut self,
        draft_code: &str,
        game_mgr: &mut SessionManager,
        db: &std::sync::Arc<engine::database::CardDatabase>,
        combos: &ComboTable,
        round: u8,
        mint: &mut dyn FnMut(&str) -> Result<crate::session::FullSessionKey, String>,
    ) -> Result<Vec<DraftMatchSpawn>, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;

        let match_config = session.config.kind.match_config();
        let format_config = FormatConfig::limited();
        let mut spawns = Vec::new();

        let pairings: Vec<DraftPairing> = session
            .session
            .pairings
            .iter()
            .filter(|p| p.round == round && p.status == PairingStatus::Pending)
            .cloned()
            .collect();

        for pairing in pairings {
            if session.active_matches.contains_key(&pairing.match_id) {
                continue;
            }
            // A native bot seat plays no game, even when it holds the deck
            // its replaced human submitted: the host's result ends its
            // pairing.
            if pairing_holds_bot_seat(&session.session, &pairing) {
                continue;
            }

            let deck_payloads: Result<Vec<_>, String> = pairing
                .players
                .iter()
                .map(|pid| {
                    let seat = pid.0 as usize;
                    let submission = session.session.submitted_decks.get(pid).ok_or_else(|| {
                        format!(
                            "seat {} has not submitted a deck for match {}",
                            seat, pairing.match_id
                        )
                    })?;
                    deck_payload_from_submission(db, combos, submission, &format_config)
                })
                .collect();
            let decks = match deck_payloads {
                Ok(decks) => decks,
                Err(error) => {
                    warn!(
                        draft = %draft_code,
                        match_id = %pairing.match_id,
                        error = %error,
                        "draft match spawn skipped for pairing"
                    );
                    continue;
                }
            };

            let seat0 = pairing.players[0].0 as usize;
            let seat1 = pairing.players[1].0 as usize;
            let name0 = session
                .display_names
                .get(seat0)
                .cloned()
                .unwrap_or_else(|| format!("Player {}", seat0));
            let name1 = session
                .display_names
                .get(seat1)
                .cloned()
                .unwrap_or_else(|| format!("Player {}", seat1));

            // A draft deck arrives already resolved, so each seat's provenance
            // is recovered from its payload against the same database.
            let choice0 = DeckChoice::DeckList(Box::new(deck_data_from_payload(db, &decks[0])));
            let choice1 = DeckChoice::DeckList(Box::new(deck_data_from_payload(db, &decks[1])));
            let (game_code, _token0) = game_mgr.create_game_n_players(
                decks[0].clone(),
                Some(choice0),
                name0,
                None,
                2,
                match_config,
                Some(format_config.clone()),
            )?;
            // The manager created this game two statements ago and nothing has
            // handed out a handle, so the synchronous exclusive accessor is the
            // right one — `server-core` stays free of `async`.
            let token1 = {
                let session = game_mgr
                    .session_exclusive(&game_code)
                    .ok_or_else(|| format!("spawned game missing: {game_code}"))?;
                let (token, _) =
                    session.join_with_reservation(decks[1].clone(), Some(choice1), name1, None)?;
                session
                    .start_game(db)
                    .map_err(|e| format!("start_game failed for {game_code}: {e:?}"))?;
                token
            };
            game_mgr.index_token(token1, &game_code);

            let full_key = match mint(&game_code) {
                Ok(full_key) => full_key,
                Err(error) => {
                    warn!(
                        draft = %draft_code,
                        match_id = %pairing.match_id,
                        game = %game_code,
                        %error,
                        "draft match lifetime not allocated; game removed"
                    );
                    game_mgr.remove_game(&game_code);
                    continue;
                }
            };
            session.active_matches.insert(
                pairing.match_id.clone(),
                MatchBinding::Lifetime(full_key.clone()),
            );

            spawns.push(DraftMatchSpawn {
                match_id: pairing.match_id,
                round,
                game_code,
                full_key,
                player_a: DraftMatchPlayer {
                    draft_seat: pairing.players[0].0,
                    game_player: PlayerId(0),
                },
                player_b: DraftMatchPlayer {
                    draft_seat: pairing.players[1].0,
                    game_player: PlayerId(1),
                },
                opponent_names: [
                    session
                        .display_names
                        .get(seat1)
                        .cloned()
                        .unwrap_or_default(),
                    session
                        .display_names
                        .get(seat0)
                        .cloned()
                        .unwrap_or_default(),
                ],
            });
        }

        Ok(spawns)
    }

    /// The pod and pairing whose binding is for `key`'s lifetime
    /// ([`MatchBinding::names`]), as `(draft_code, match_id)`.
    pub fn binding_for_lifetime(
        &self,
        key: &crate::session::FullSessionKey,
    ) -> Option<(String, String)> {
        self.sessions.values().find_map(|session| {
            session
                .active_matches
                .iter()
                .find(|(_, binding)| binding.names(key))
                .map(|(match_id, _)| (session.draft_code.clone(), match_id.clone()))
        })
    }

    /// The pod and pairing whose binding names the game `game_code`, of any
    /// lifetime, as `(draft_code, match_id)`.
    pub fn binding_for_game_code(&self, game_code: &str) -> Option<(String, String)> {
        self.sessions.values().find_map(|session| {
            session
                .active_matches
                .iter()
                .find(|(_, binding)| binding.game_code() == game_code)
                .map(|(match_id, _)| (session.draft_code.clone(), match_id.clone()))
        })
    }

    /// Whether a change for `match_id` is already owed, or held unsaved, on
    /// the pod: its result or release must not be owed twice.
    pub fn owes_match(&self, draft_code: &str, match_id: &str) -> bool {
        let Some(session) = self.sessions.get(draft_code) else {
            return false;
        };
        let owed = session.owed.iter().any(|change| match change {
            OwedChange::MatchResult { match_id: owed, .. }
            | OwedChange::ReleaseBinding { match_id: owed, .. } => owed == match_id,
            OwedChange::ConnectionMark { .. } => false,
        });
        let held = session.pending.as_deref().is_some_and(|pending| {
            pending.active_matches.get(match_id) != session.active_matches.get(match_id)
        });
        owed || held
    }

    /// Records that this process does not serve `binding`, the pairing
    /// `match_id`'s binding as the settlement found it, so the host's result
    /// and its seats' replacement no longer wait for its game. Records only
    /// while `binding` is the pairing's committed binding. Whether the record
    /// changed: `false` for no pod, a binding that is not the committed one,
    /// or the same record.
    pub fn record_unserved_binding(
        &mut self,
        draft_code: &str,
        match_id: &str,
        binding: &MatchBinding,
    ) -> bool {
        let Some(session) = self.sessions.get_mut(draft_code) else {
            return false;
        };
        if session.active_matches.get(match_id) != Some(binding)
            || session.unserved_bindings.get(match_id) == Some(binding)
        {
            return false;
        }
        session
            .unserved_bindings
            .insert(match_id.to_string(), binding.clone());
        true
    }

    /// Clears the record of `match_id`'s binding as unserved: the settlement
    /// found its lifetime served by this process. Whether the record changed.
    pub fn clear_unserved_binding(&mut self, draft_code: &str, match_id: &str) -> bool {
        self.sessions
            .get_mut(draft_code)
            .is_some_and(|session| session.unserved_bindings.remove(match_id).is_some())
    }

    /// The one spawnable predicate of the match step: nothing is held, and
    /// the pod is in `Pairing`, or in `MatchInProgress` with a current-round
    /// pending pairing that has no binding and holds no bot seat.
    pub fn owes_match_step(&self, draft_code: &str) -> bool {
        let Some(session) = self.sessions.get(draft_code) else {
            return false;
        };
        if session.pending.is_some() {
            return false;
        }
        let core = &session.session;
        match core.status {
            DraftStatus::Pairing => true,
            DraftStatus::MatchInProgress => core.pairings.iter().any(|pairing| {
                pairing.round == core.current_round
                    && pairing.status == PairingStatus::Pending
                    && !session.active_matches.contains_key(&pairing.match_id)
                    && !pairing_holds_bot_seat(core, pairing)
            }),
            DraftStatus::Lobby
            | DraftStatus::Drafting
            | DraftStatus::Review
            | DraftStatus::Paused
            | DraftStatus::Deckbuilding
            | DraftStatus::RoundComplete
            | DraftStatus::Complete
            | DraftStatus::Abandoned => false,
        }
    }

    /// Remove a draft session entirely, cleaning up the token_to_draft index.
    /// Returns the removed session if it existed.
    /// A removed FIFO owner's wake task is aborted.
    pub fn remove_draft(&mut self, draft_code: &str) -> Option<DraftSession> {
        let mut session = self.sessions.remove(draft_code)?;
        if let Some(fifo) = session.fifo_schedule_mut() {
            fifo.abort_wake();
        }
        for token in &session.player_tokens {
            if !token.is_empty() {
                self.token_to_draft.remove(token);
            }
        }
        self.reconnect.remove_game(draft_code);
        Some(session)
    }

    /// A FIFO schedule for a fresh owner.
    fn new_fifo_schedule(&mut self) -> DraftSchedule {
        DraftSchedule::Fifo(FifoSchedule::new(DraftOwnerId(self.mint())))
    }

    /// Pairs a validated session with the row it will be saved as.
    fn staged(session: DraftSession) -> Result<StagedFifoSession, String> {
        let row = serde_json::to_string(&session.to_persisted())
            .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        Ok(StagedFifoSession { session, row })
    }

    /// The internal FIFO restore. Shares the public restore's wrapper step,
    /// then admits only a valid FIFO row: the classification runs before the
    /// snapshot validation, as in the public restore. Builds a fresh owner with
    /// no registration and no unsaved result; the manager's maps are untouched.
    pub fn stage_restored_fifo(
        &mut self,
        mut ps: PersistedDraftSession,
    ) -> Result<StagedFifoSession, String> {
        DraftSession::check_persisted_wrapper(&ps)?;
        match native_flow(&ps.session) {
            NativeRowFlow::Legacy => return Err(LEGACY_ROW_NOT_PRIVATE_FIFO.to_string()),
            NativeRowFlow::Fifo => {}
        }
        ps.session
            .validate_persisted_snapshot()
            .map_err(|error| format!("invalid persisted FIFO snapshot: {error}"))?;
        if ps.timer_remaining_ms.is_some() {
            return Err("a FIFO draft row carries no legacy pick timer".to_string());
        }
        let streams = admit_restored_streams(&mut ps)?;
        let schedule = self.new_fifo_schedule();
        Self::staged(DraftSession::from_validated_persisted(
            ps, schedule, streams,
        ))
    }

    /// The one native startup restore, of either flow: a legacy row through
    /// the public restore's steps (wrapper check, classification, snapshot
    /// validation, streams), a FIFO row through the internal FIFO restore's
    /// (wrapper check, classification, snapshot, timer and stream checks, a
    /// fresh owner). Only then is every human seat marked not connected at
    /// the core's own clock (no socket is attached after a restart; a bot
    /// seat keeps no mark), and the row is serialized with its marks, so they
    /// are saved before any view or listing reads them. The manager's maps
    /// are untouched.
    ///
    /// A row whose procedure's launch the native server does not serve is
    /// refused first, on either flow and in any status, as its create is; a
    /// FIFO row whose selection burns cards with each pick is refused once
    /// the FIFO restore admits it, as its create is. Either refusal keeps the
    /// row's code reserved and records the create's text for the row's seats.
    pub fn stage_native_restore(
        &mut self,
        ps: PersistedDraftSession,
    ) -> Result<StagedFifoSession, String> {
        if let Err(reason) = native_launch_admission(ps.session.config.kind.procedure()) {
            self.refuse_restore(&ps.draft_code, &ps.player_tokens, reason);
            return Err(reason.to_string());
        }
        let mut session = match native_flow(&ps.session) {
            NativeRowFlow::Legacy => DraftSession::try_from_persisted(ps)?,
            NativeRowFlow::Fifo => {
                let session = self.stage_restored_fifo(ps)?.session;
                if let Err(reason) =
                    native_selection_admission(&session.session.config.selection_policy)
                {
                    self.refuse_restore(&session.draft_code, &session.player_tokens, reason);
                    return Err(reason.to_string());
                }
                session
            }
        };
        for seat in 0..session.session.seats.len() {
            mark_seat_connected(&mut session.session, seat, false);
        }
        Self::staged(session)
    }

    /// A private FIFO pod with one human seat per name, under a code no
    /// resident holds. Core validates the FIFO configuration and snapshot.
    pub fn stage_private_fifo(
        &mut self,
        config: DraftConfig,
        display_names: Vec<String>,
    ) -> Result<StagedFifoSession, String> {
        if display_names.len() != usize::from(config.pod_size) {
            return Err("a private FIFO pod names one player per seat".to_string());
        }
        let draft_code = self.fresh_draft_code();
        let seats = display_names
            .iter()
            .enumerate()
            .map(|(seat, name)| {
                Ok(DraftSeat::Human {
                    player_id: PlayerId(
                        u8::try_from(seat).map_err(|_| "Invalid seat index".to_string())?,
                    ),
                    display_name: name.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let core = draft_core::types::DraftSession::new_fifo(
            config.clone(),
            seats,
            draft_code.clone(),
            draft_core::types::DraftSessionId(generate_player_token()),
        )
        .map_err(|error| format!("Draft error: {error}"))?;
        let pod_size = display_names.len();
        let session = DraftSession {
            draft_code,
            session: core,
            player_tokens: (0..pod_size).map(|_| generate_player_token()).collect(),
            connected: vec![false; pod_size],
            display_names,
            config,
            active_matches: HashMap::new(),
            lobby_meta: None,
            schedule: self.new_fifo_schedule(),
            command_streams: vec![SeatCommandStream::default(); pod_size],
            pending: None,
            owed: VecDeque::new(),
            unserved_bindings: HashMap::new(),
        };
        Self::staged(session)
    }

    /// A public FIFO pod under a fresh code: seat 0 claimed by its host with a
    /// fresh token and connected, every other seat an unnamed human, and seat
    /// 0's command stream granted its first generation, so the install's one
    /// save grants the creator. Core validates the FIFO configuration.
    pub fn stage_public_fifo(
        &mut self,
        config: DraftConfig,
        host_name: String,
        lobby_meta: PersistedLobbyMeta,
    ) -> Result<StagedFifoSession, String> {
        self.stage_public_fifo_from(config, host_name, lobby_meta, generate_draft_code)
    }

    /// [`Self::stage_public_fifo`] drawing its code from `next`.
    fn stage_public_fifo_from(
        &mut self,
        config: DraftConfig,
        host_name: String,
        lobby_meta: PersistedLobbyMeta,
        next: impl FnMut() -> String,
    ) -> Result<StagedFifoSession, String> {
        let draft_code = self.fresh_draft_code_from(next);
        let pod_size = usize::from(config.pod_size);
        let seats = HostClaimedSeats::new(pod_size, host_name)?;
        let mut core = draft_core::types::DraftSession::new_fifo(
            config.clone(),
            seats.core_seats.clone(),
            draft_code.clone(),
            draft_core::types::DraftSessionId(generate_player_token()),
        )
        .map_err(|error| format!("Draft error: {error}"))?;
        for seat in 0..pod_size {
            mark_seat_connected(&mut core, seat, seat == DRAFT_HOST_SEAT);
        }
        let schedule = self.new_fifo_schedule();
        Self::staged(seats.into_session(draft_code, core, config, lobby_meta, schedule))
    }

    /// A public legacy pod (a shared-stack or all-at-once kind) under a fresh
    /// code, built as [`Self::create_draft`] builds one, with its creator's
    /// seat claimed as [`Self::stage_public_fifo`] claims it: seat 0's token,
    /// name and connection, core's connection marks for the creator only, and
    /// seat 0's command stream granted its first generation. Installed only
    /// once its row is saved.
    pub fn stage_public_legacy(
        &mut self,
        config: DraftConfig,
        host_name: String,
        lobby_meta: PersistedLobbyMeta,
    ) -> Result<StagedFifoSession, String> {
        let draft_code = self.fresh_draft_code();
        let pod_size = usize::from(config.pod_size);
        let seats = HostClaimedSeats::new(pod_size, host_name)?;
        let mut core = draft_core::types::DraftSession::new(
            config.clone(),
            seats.core_seats.clone(),
            draft_code.clone(),
        );
        for seat in 0..pod_size {
            mark_seat_connected(&mut core, seat, seat == DRAFT_HOST_SEAT);
        }
        let schedule = DraftSchedule::Legacy(LegacySchedule::default());
        Self::staged(seats.into_session(draft_code, core, config, lobby_meta, schedule))
    }

    /// Records the reconnect grace of every claimed seat of a restored pod,
    /// of either flow: a restored seat starts disconnected, so its grace
    /// starts at `at`, as the in-memory legacy restore records it.
    pub fn record_restored_seats_disconnected(&mut self, draft_code: &str, at: std::time::Instant) {
        let Some(session) = self.sessions.get(draft_code) else {
            return;
        };
        let claimed: Vec<PlayerId> = session
            .player_tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| !token.is_empty())
            .map(|(seat, _)| PlayerId(seat as u8))
            .collect();
        let grace = self.reconnect.grace_period;
        for player in claimed {
            self.reconnect
                .record_disconnect(draft_code, player, grace, at);
        }
    }

    /// Installs a staged session of either flow. Never replaces a resident: a
    /// code any session holds is refused. A legacy pod's tokens are indexed,
    /// as [`Self::create_draft`] indexes them; a FIFO pod's are not (no
    /// production reader looks a FIFO seat up by token alone; every FIFO
    /// entry resolves the token on its pod). A seat's lapses are recorded by
    /// [`Self::mark_seat_departed`] and, after a restore, by
    /// [`Self::record_restored_seats_disconnected`].
    pub fn install_staged(&mut self, staged: StagedFifoSession) -> Result<(), String> {
        let code = staged.session.draft_code.clone();
        if self.sessions.contains_key(&code) {
            return Err(DRAFT_CODE_RESIDENT.to_string());
        }
        match staged.session.schedule {
            DraftSchedule::Legacy(_) => {
                for token in staged.session.player_tokens.iter() {
                    if !token.is_empty() {
                        self.token_to_draft.insert(token.clone(), code.clone());
                    }
                }
            }
            DraftSchedule::Fifo(_) => {}
        }
        self.sessions.insert(code, staged.session);
        Ok(())
    }

    /// Installs a staged FIFO session: [`Self::install_staged`].
    pub fn install_fifo(&mut self, staged: StagedFifoSession) -> Result<(), String> {
        self.install_staged(staged)
    }

    /// The earliest running core deadline of a FIFO session, as draft-core's
    /// clock reports it. `None` when the code holds no FIFO session, a result
    /// is unsaved, or no clock runs. Decides nothing about expiry: core's
    /// `AdvanceClock` is the one expiry transaction.
    pub fn fifo_next_due(&self, draft_code: &str) -> Option<u64> {
        let session = self.sessions.get(draft_code)?;
        session.fifo_schedule()?;
        if session.pending.is_some() {
            return None;
        }
        draft_core::clock::next_running_deadline(&session.session)
    }

    /// Registers a new wake for a FIFO session's owner, replacing (and
    /// aborting) its previous one. The task is attached separately.
    pub fn register_fifo_wake(
        &mut self,
        draft_code: &str,
        due_ms: u64,
    ) -> Option<FifoWakeRegistration> {
        self.sessions
            .get(draft_code)
            .and_then(DraftSession::fifo_schedule)?;
        let serial = self.mint();
        let fifo = self
            .sessions
            .get_mut(draft_code)
            .and_then(DraftSession::fifo_schedule_mut)?;
        fifo.abort_wake();
        let registration = FifoWakeRegistration {
            owner: fifo.owner,
            serial,
            due_ms,
        };
        fifo.wake = Some(FifoWake {
            registration: registration.clone(),
            task: None,
        });
        Some(registration)
    }

    /// Stores a wake's task while its registration is current and has none;
    /// otherwise aborts the task.
    pub fn attach_fifo_wake_task(
        &mut self,
        draft_code: &str,
        registration: &FifoWakeRegistration,
        task: tokio::task::JoinHandle<()>,
    ) {
        let wake = self
            .sessions
            .get_mut(draft_code)
            .and_then(DraftSession::fifo_schedule_mut)
            .and_then(|fifo| fifo.wake.as_mut())
            .filter(|wake| wake.registration == *registration && wake.task.is_none());
        match wake {
            Some(wake) => wake.task = Some(task),
            None => task.abort(),
        }
    }

    /// Clears a FIFO session's wake and aborts its task.
    pub fn cancel_fifo_wake(&mut self, draft_code: &str) {
        if let Some(fifo) = self
            .sessions
            .get_mut(draft_code)
            .and_then(DraftSession::fifo_schedule_mut)
        {
            fifo.abort_wake();
        }
    }

    /// The FIFO session's current wake registration, if any.
    pub fn current_fifo_wake(&self, draft_code: &str) -> Option<FifoWakeRegistration> {
        self.sessions
            .get(draft_code)
            .and_then(DraftSession::fifo_schedule)?
            .wake
            .as_ref()
            .map(|wake| wake.registration.clone())
    }

    /// The wake's recheck under the manager lock. True only when the resident
    /// under `draft_code` is a FIFO session, its owner is the registration's,
    /// its current registration is the one the wake carries, and no result is
    /// unsaved. A claimed wake is cleared and its task handle dropped, not
    /// aborted: the caller is that task, and aborting it would cancel it at its
    /// next await, mid-operation.
    pub fn claim_fifo_wake(
        &mut self,
        draft_code: &str,
        registration: &FifoWakeRegistration,
    ) -> bool {
        let Some(session) = self.sessions.get_mut(draft_code) else {
            return false;
        };
        let nothing_pending = session.pending.is_none();
        let Some(fifo) = session.fifo_schedule_mut() else {
            return false;
        };
        let current = fifo.owner == registration.owner
            && nothing_pending
            && fifo
                .wake
                .as_ref()
                .is_some_and(|wake| wake.registration == *registration);
        if current {
            // Dropping the handle detaches the task; it keeps running.
            fifo.wake = None;
        }
        current
    }

    /// Stages one FIFO operation on a clone of the committed core. Refuses a
    /// legacy session and refuses while a result is unsaved. A seat's action is
    /// bound to its token's seat through the client authority. Core's own
    /// staged transaction validates and bumps the revision; a result that
    /// changes the core is held unsaved with its row, and the owner's wake is
    /// cleared, until [`Self::commit_pending_result`]. Records no receipt: its
    /// candidate streams are the committed ones and its result holds no seat
    /// command.
    pub fn stage_fifo_operation(
        &mut self,
        draft_code: &str,
        actor: DraftActor<'_>,
        action: DraftAction,
        pack_source: Option<&dyn PackSource>,
        now_ms: u64,
    ) -> Result<FifoStaged, String> {
        self.stage_fifo_operation_retiring(draft_code, actor, action, pack_source, now_ms, None)
    }

    /// [`Self::stage_fifo_operation`]'s body. `retiring` names the spawned
    /// game whose own result the operation records: its entry is dropped
    /// from the candidate record, so the row that records the result is the
    /// row that retires the entry. The result is `Unchanged` only when the
    /// core and the record both equal the committed ones, so a report that
    /// leaves the core as it was still stages its retirement.
    fn stage_fifo_operation_retiring(
        &mut self,
        draft_code: &str,
        actor: DraftActor<'_>,
        action: DraftAction,
        pack_source: Option<&dyn PackSource>,
        now_ms: u64,
        retiring: Option<(&str, &MatchBinding)>,
    ) -> Result<FifoStaged, String> {
        let card_db = self.card_db.clone();
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        session
            .fifo_schedule()
            .ok_or_else(|| NOT_A_FIFO_SESSION.to_string())?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        let seat = match actor {
            DraftActor::Seat { token } => Some(
                session
                    .seat_for_token(token)
                    .ok_or_else(|| "Invalid player token".to_string())?,
            ),
            DraftActor::Server => None,
        };
        let (_, candidate) = stage_fifo_candidate(
            session,
            card_db.as_deref(),
            seat,
            action,
            pack_source,
            now_ms,
        )?;
        let lobby_meta = session.lobby_meta.clone();
        let active_matches = retiring_record(&session.active_matches, retiring);
        if leaves_pod_unchanged(session, &candidate, lobby_meta.as_ref(), &active_matches) {
            return Ok(FifoStaged::Unchanged);
        }
        let streams = session.command_streams.clone();
        let row = serde_json::to_string(&session.persisted_with(
            &candidate,
            lobby_meta.as_ref(),
            &active_matches,
            &streams,
        ))
        .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        session.pending = Some(Box::new(PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held: None,
            pick_timer: PickTimerFollowUp::Keep,
            row,
        }));
        if let Some(fifo) = session.fifo_schedule_mut() {
            fifo.abort_wake();
        }
        Ok(FifoStaged::Pending)
    }

    /// Stages one server change on a legacy pod, on a clone of the committed
    /// core. Refuses a FIFO session (its server operations stage through
    /// [`Self::stage_fifo_operation`]) and refuses while a result is unsaved.
    /// An action passes the legacy admission and reducer; an auto-pick
    /// resolves its seats on the clone and picks for each through draft-core,
    /// skipping a seat whose pick is refused. A result that changes nothing
    /// is `Unchanged` and stages nothing; otherwise it is held, unpublished,
    /// with its latched follow-ups, until [`Self::commit_pending_result`].
    pub fn stage_server_change(
        &mut self,
        draft_code: &str,
        change: ServerChange,
        pack_source: Option<&dyn PackSource>,
    ) -> Result<FifoStaged, String> {
        self.stage_server_change_retiring(draft_code, change, pack_source, None)
    }

    /// [`Self::stage_server_change`]'s body. `retiring` names the spawned
    /// game whose own result the change records: its entry is dropped from
    /// the candidate record, so the row that records the result is the row
    /// that retires the entry. The result is `Unchanged` only when the core,
    /// the lobby metadata and the record all equal the committed ones, so a
    /// report that leaves the core as it was still stages its retirement.
    fn stage_server_change_retiring(
        &mut self,
        draft_code: &str,
        change: ServerChange,
        pack_source: Option<&dyn PackSource>,
        retiring: Option<(&str, &MatchBinding)>,
    ) -> Result<FifoStaged, String> {
        let card_db = self.card_db.clone();
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        session
            .legacy_schedule()
            .ok_or_else(|| NOT_A_LEGACY_SESSION.to_string())?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        let (candidate, lobby_meta, rule) = match change {
            ServerChange::Action(action) => {
                let (_, candidate, lobby_meta) =
                    stage_legacy_candidate(session, card_db.as_deref(), None, action, pack_source)?;
                (candidate, lobby_meta, PickTimerRule::Never)
            }
            ServerChange::AutoPick { seats, pick_timer } => {
                let mut candidate = session.session.clone();
                let seats: Vec<u8> = match seats {
                    AutoPickSeats::Owing => {
                        draft_seats_needing_auto_pick(&mut candidate, session.player_tokens.len())
                            .into_iter()
                            .filter_map(|seat| u8::try_from(seat).ok())
                            .collect()
                    }
                    AutoPickSeats::Seat(seat) => vec![seat],
                };
                for seat in seats {
                    match auto_pick_seat_in(&mut candidate, draft_code, seat, pack_source) {
                        Ok(()) => {}
                        Err(error) => {
                            warn!(draft = %draft_code, seat, %error, "auto-pick refused");
                        }
                    }
                }
                (candidate, session.lobby_meta.clone(), pick_timer)
            }
        };
        let active_matches = retiring_record(&session.active_matches, retiring);
        if leaves_pod_unchanged(session, &candidate, lobby_meta.as_ref(), &active_matches) {
            return Ok(FifoStaged::Unchanged);
        }
        let pick_timer = pick_timer_follow_up(rule, &session.session, &candidate);
        let streams = session.command_streams.clone();
        let row = serde_json::to_string(&session.persisted_with(
            &candidate,
            lobby_meta.as_ref(),
            &active_matches,
            &streams,
        ))
        .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        session.pending = Some(Box::new(PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held: None,
            pick_timer,
            row,
        }));
        Ok(FifoStaged::Pending)
    }

    /// Stages a change to the pod's record of games alone, on
    /// either flow: the candidate core is the committed core. A record equal
    /// to the committed one is `Unchanged` and stages nothing; otherwise it is
    /// held, with the committed streams and no seat command, until
    /// [`Self::commit_pending_result`]. Refused while a result is unsaved.
    fn stage_record_change(
        &mut self,
        draft_code: &str,
        active_matches: HashMap<String, MatchBinding>,
    ) -> Result<FifoStaged, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        if active_matches == session.active_matches {
            return Ok(FifoStaged::Unchanged);
        }
        let candidate = session.session.clone();
        let lobby_meta = session.lobby_meta.clone();
        let streams = session.command_streams.clone();
        let row = serde_json::to_string(&session.persisted_with(
            &candidate,
            lobby_meta.as_ref(),
            &active_matches,
            &streams,
        ))
        .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        session.pending = Some(Box::new(PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held: None,
            pick_timer: PickTimerFollowUp::Keep,
            row,
        }));
        Ok(FifoStaged::Pending)
    }

    /// Stages the release of `match_id`'s binding, whose lifetime ended with
    /// no result: the committed record less that binding while the binding is
    /// still `binding`; otherwise `Unchanged`. Its commit
    /// is published: the readings change.
    pub fn stage_binding_release(
        &mut self,
        draft_code: &str,
        match_id: &str,
        binding: &MatchBinding,
    ) -> Result<FifoStaged, String> {
        let session = self
            .sessions
            .get(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        let active_matches = retiring_record(&session.active_matches, Some((match_id, binding)));
        self.stage_record_change(draft_code, active_matches)
    }

    /// Appends a change with no actor to the pod's owed queue. `false` when
    /// no pod holds the code.
    pub fn owe_change(&mut self, draft_code: &str, change: OwedChange) -> bool {
        match self.sessions.get_mut(draft_code) {
            Some(session) => {
                session.owed.push_back(change);
                true
            }
            None => false,
        }
    }

    /// Whether the pod owes a change.
    pub fn has_owed(&self, draft_code: &str) -> bool {
        self.sessions
            .get(draft_code)
            .is_some_and(|session| !session.owed.is_empty())
    }

    /// Takes the pod's oldest owed change and stages it by the pod's flow: a
    /// match result as the legacy server action or the FIFO server operation,
    /// each retiring the reported game's entry with its result; a connection
    /// mark through [`Self::stage_connection_mark`] on either flow.
    /// `Ok(None)` when nothing is owed, or a result is held (nothing is taken
    /// then). A refused stage is returned with its change already taken.
    pub fn stage_next_owed(
        &mut self,
        draft_code: &str,
        now_ms: u64,
    ) -> Result<Option<FifoStaged>, String> {
        let Some(session) = self.sessions.get_mut(draft_code) else {
            return Ok(None);
        };
        if session.pending.is_some() {
            return Ok(None);
        }
        let Some(change) = session.owed.pop_front() else {
            return Ok(None);
        };
        let staged = match (&session.schedule, change) {
            (
                DraftSchedule::Legacy(_),
                OwedChange::MatchResult {
                    match_id,
                    winner_seat,
                    binding,
                },
            ) => self.stage_server_change_retiring(
                draft_code,
                ServerChange::Action(DraftAction::ReportMatchResult {
                    match_id: match_id.clone(),
                    winner_seat,
                }),
                None,
                Some((&match_id, &binding)),
            ),
            (
                DraftSchedule::Fifo(_),
                OwedChange::MatchResult {
                    match_id,
                    winner_seat,
                    binding,
                },
            ) => self.stage_fifo_operation_retiring(
                draft_code,
                DraftActor::Server,
                DraftAction::ReportMatchResult {
                    match_id: match_id.clone(),
                    winner_seat,
                },
                None,
                now_ms,
                Some((&match_id, &binding)),
            ),
            (
                DraftSchedule::Legacy(_) | DraftSchedule::Fifo(_),
                OwedChange::ConnectionMark { seat, connected },
            ) => self.stage_connection_mark(draft_code, seat, connected),
            (
                DraftSchedule::Legacy(_) | DraftSchedule::Fifo(_),
                OwedChange::ReleaseBinding { match_id, binding },
            ) => self.stage_binding_release(draft_code, &match_id, &binding),
        };
        staged.map(Some)
    }

    /// Stages a seat's connection mark on a pod of either flow, on a copy of
    /// the committed core, marked at the core's own clock. Refused while a
    /// result is unsaved. A mark that leaves the copy equal to the committed
    /// core (it already holds, or core refuses it on a bot seat) is
    /// `Unchanged` and stages nothing; otherwise it is held, with the
    /// committed streams and no seat command, until
    /// [`Self::commit_pending_result`], and a FIFO owner's wake is cleared.
    pub fn stage_connection_mark(
        &mut self,
        draft_code: &str,
        seat: usize,
        connected: bool,
    ) -> Result<FifoStaged, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        let mut candidate = session.session.clone();
        mark_seat_connected(&mut candidate, seat, connected);
        if candidate == session.session {
            return Ok(FifoStaged::Unchanged);
        }
        let lobby_meta = session.lobby_meta.clone();
        let active_matches = session.active_matches.clone();
        let streams = session.command_streams.clone();
        let row = serde_json::to_string(&session.persisted_with(
            &candidate,
            lobby_meta.as_ref(),
            &active_matches,
            &streams,
        ))
        .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        session.pending = Some(Box::new(PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held: None,
            pick_timer: PickTimerFollowUp::Keep,
            row,
        }));
        if let Some(fifo) = session.fifo_schedule_mut() {
            fifo.abort_wake();
        }
        Ok(FifoStaged::Pending)
    }

    /// The seat a token names on the pod under `draft_code`, of either flow.
    pub fn seat_for_draft_token(&self, draft_code: &str, token: &str) -> Result<usize, String> {
        self.sessions
            .get(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?
            .seat_for_token(token)
            .ok_or_else(|| "Invalid player token".to_string())
    }

    /// The token's seat and its committed command stream.
    fn committed_seat_stream(
        &self,
        draft_code: &str,
        token: &str,
    ) -> Result<(usize, &SeatCommandStream), String> {
        let seat = self.seat_for_draft_token(draft_code, token)?;
        let stream = self.sessions[draft_code]
            .command_streams
            .get(seat)
            .ok_or_else(|| "the draft session holds no command stream for this seat".to_string())?;
        Ok((seat, stream))
    }

    /// The answer of a seat command whose key is not new, read from the
    /// committed stream of the token's own seat (CR 905.1c: a seat's results
    /// are its own); `None` when the key is new. A held result has not changed
    /// the committed stream, so this reads nothing it holds.
    pub fn seat_command_answer(
        &self,
        draft_code: &str,
        token: &str,
        key: DraftCommandKey,
    ) -> Result<Option<SeatCommandAnswer>, String> {
        let (_, stream) = self.committed_seat_stream(draft_code, token)?;
        Ok(seat_command_answer_from(stream.status(key)))
    }

    /// What became of `key` on the token's own seat (CR 905.1c), read from its
    /// committed stream: its original result, no longer kept, or not committed
    /// (every other status; read after a grant, the key's generation is closed
    /// and nothing will stage it).
    pub fn committed_command_outcome(
        &self,
        draft_code: &str,
        token: &str,
        key: DraftCommandKey,
    ) -> Result<PendingCommandOutcome, String> {
        let (_, stream) = self.committed_seat_stream(draft_code, token)?;
        Ok(match stream.status(key) {
            SeatCommandStatus::Committed(receipt) => PendingCommandOutcome::Committed {
                prompt_id: receipt.prompt_id.clone(),
                view: Box::new(receipt.view.clone()),
                readings: receipt.readings.clone(),
            },
            SeatCommandStatus::ReceiptExpired => PendingCommandOutcome::ReceiptExpired,
            SeatCommandStatus::NotCommitted | SeatCommandStatus::Stale | SeatCommandStatus::New => {
                PendingCommandOutcome::NotCommitted
            }
        })
    }

    /// Stages one seat command, on either flow. Refuses while a result is
    /// unsaved. The command re-reads its key's status in the committed
    /// stream and answers any key that is not new without staging. A new
    /// command's action passes its flow's staging rules on a clone (FIFO: the
    /// client authority, the companion check and core's staged transaction;
    /// legacy: the client authority, the legacy admission, the companion check
    /// and the reducer); its receipt is recorded in the candidate
    /// streams only, and the result is held as that seat command's, with a
    /// FIFO owner's wake cleared, until [`Self::commit_pending_result`].
    /// A host's result for a pairing whose binding is recorded unserved
    /// releases that binding in the same row, as an owed result drops the
    /// binding it settles.
    ///
    /// The candidate streams always differ from the
    /// committed ones (they hold the new receipt), so an accepted command is
    /// always `Staged`, even when core's own state is unchanged.
    #[allow(clippy::too_many_arguments)]
    pub fn stage_seat_command(
        &mut self,
        draft_code: &str,
        token: &str,
        key: DraftCommandKey,
        action: DraftAction,
        pack_source: Option<&dyn PackSource>,
        now_ms: u64,
    ) -> Result<SeatCommandStage, String> {
        let card_db = self.card_db.clone();
        let (seat, stream) = self.committed_seat_stream(draft_code, token)?;
        if self.pending_row(draft_code).is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        if let Some(answer) = seat_command_answer_from(stream.status(key)) {
            return Ok(SeatCommandStage::Answered(answer));
        }
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        let (action, candidate, lobby_meta, pick_timer) = match &session.schedule {
            DraftSchedule::Fifo(_) => {
                let (action, candidate) = stage_fifo_candidate(
                    session,
                    card_db.as_deref(),
                    Some(seat),
                    action,
                    pack_source,
                    now_ms,
                )?;
                (
                    action,
                    candidate,
                    session.lobby_meta.clone(),
                    PickTimerFollowUp::Keep,
                )
            }
            DraftSchedule::Legacy(_) => {
                let (action, candidate, lobby_meta) = stage_legacy_candidate(
                    session,
                    card_db.as_deref(),
                    Some(seat),
                    action,
                    pack_source,
                )?;
                let pick_timer =
                    pick_timer_follow_up(PickTimerRule::OnNewWindow, &session.session, &candidate);
                (action, candidate, lobby_meta, pick_timer)
            }
        };
        let mut streams = session.command_streams.clone();
        let retiring = session
            .table()
            .binding_released_by(&action)
            .map(|(match_id, binding)| (match_id.to_string(), binding.clone()));
        let active_matches = retiring_record(
            &session.active_matches,
            retiring
                .as_ref()
                .map(|(match_id, binding)| (match_id.as_str(), binding)),
        );
        let publication = session.publication_of(&candidate, &active_matches, seat);
        let receipt = CommandReceipt {
            key,
            prompt_id: answered_draft_prompt(&action),
            view: publication.view,
            readings: Some(publication.readings),
            action,
        };
        streams
            .get_mut(seat)
            .ok_or_else(|| "the draft session holds no command stream for this seat".to_string())?
            .record(receipt);
        let held = Some(HeldSeatCommand { seat, key });
        let row = serde_json::to_string(&session.persisted_with(
            &candidate,
            lobby_meta.as_ref(),
            &active_matches,
            &streams,
        ))
        .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        session.pending = Some(Box::new(PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held,
            pick_timer,
            row,
        }));
        if let Some(fifo) = session.fifo_schedule_mut() {
            fifo.abort_wake();
        }
        Ok(SeatCommandStage::Staged)
    }

    /// Builds the row that grants the token's seat its next stream
    /// generation, from the committed core and streams; on either flow the
    /// row's core also marks the seat connected (a mark that already holds
    /// leaves the core as it was). Stores nothing and touches no wake: the
    /// grant is installed only by [`Self::commit_stream_grant`], after its row
    /// is saved. Refused while a result is unsaved.
    pub fn stage_stream_grant(&self, draft_code: &str, token: &str) -> Result<StreamGrant, String> {
        let seat = self.seat_for_draft_token(draft_code, token)?;
        let session = &self.sessions[draft_code];
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        let mut streams = session.command_streams.clone();
        let generation = streams
            .get_mut(seat)
            .ok_or_else(|| "the draft session holds no command stream for this seat".to_string())?
            .open_next()?;
        let mut core = session.session.clone();
        mark_seat_connected(&mut core, seat, true);
        let changed = core != session.session;
        let row = serde_json::to_string(&session.persisted_with_core(&core, &streams))
            .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        Ok(StreamGrant {
            seat,
            generation,
            claim: None,
            core,
            changed,
            row,
        })
    }

    /// Builds the row that claims a pod's first open seat for a joining
    /// player and grants it its next stream generation, after the join
    /// admission every join applies: a fresh token, the player's name on the
    /// wrapper and on core's seat, and, on either flow, core's connection
    /// mark for the seat. Stores nothing: the claim is installed only by
    /// [`Self::commit_stream_grant`], after its row is saved. Refused while a
    /// result is unsaved.
    pub fn stage_seat_claim(
        &self,
        draft_code: &str,
        display_name: String,
        password: Option<&str>,
    ) -> Result<StreamGrant, String> {
        let session = self
            .sessions
            .get(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        let seat = admit_join(session, password)?;
        let seat_u8 = u8::try_from(seat).map_err(|_| "Invalid seat index".to_string())?;
        let mut streams = session.command_streams.clone();
        let generation = streams
            .get_mut(seat)
            .ok_or_else(|| "the draft session holds no command stream for this seat".to_string())?
            .open_next()?;
        let claim = SeatClaim {
            token: generate_player_token(),
            display_name,
        };
        let mut core = session.session.clone();
        core.seats[seat] = DraftSeat::Human {
            player_id: PlayerId(seat_u8),
            display_name: claim.display_name.clone(),
        };
        mark_seat_connected(&mut core, seat, true);
        let changed = core != session.session;
        let mut persisted = session.persisted_with_core(&core, &streams);
        persisted.player_tokens[seat] = claim.token.clone();
        persisted.display_names[seat] = claim.display_name.clone();
        let row = serde_json::to_string(&persisted)
            .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        Ok(StreamGrant {
            seat,
            generation,
            claim: Some(claim),
            core,
            changed,
            row,
        })
    }

    /// Installs a saved grant: its generation in its seat's committed stream
    /// and the core its row saved; a grant that claims its seat also installs
    /// the claim's token and name, marks the seat connected and, on a legacy
    /// pod, indexes the token. Returns the generation. Refuses a grant that is
    /// no longer the seat's next one, and a claim of a seat no longer open.
    pub fn commit_stream_grant(
        &mut self,
        draft_code: &str,
        grant: StreamGrant,
    ) -> Result<DraftStreamGeneration, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if grant.claim.is_some() && !session.player_tokens[grant.seat].is_empty() {
            return Err("the claimed draft seat is no longer open".to_string());
        }
        let stream = session
            .command_streams
            .get_mut(grant.seat)
            .ok_or_else(|| "the draft session holds no command stream for this seat".to_string())?;
        let mut next = stream.clone();
        if next.open_next()? != grant.generation {
            return Err("the stream grant is no longer the seat's next generation".to_string());
        }
        *stream = next;
        session.session = grant.core;
        let mut indexed = None;
        if let Some(claim) = grant.claim {
            let seat = grant.seat;
            if let DraftSchedule::Legacy(_) = session.schedule {
                indexed = Some(claim.token.clone());
            }
            session.player_tokens[seat] = claim.token;
            session.display_names[seat] = claim.display_name;
            session.connected[seat] = true;
            info!(draft = %draft_code, seat, "player joined draft");
        }
        if let Some(token) = indexed {
            self.token_to_draft.insert(token, draft_code.to_string());
        }
        Ok(grant.generation)
    }

    /// Builds the row that releases a lapsed lobby guest's seat, on either
    /// flow: its token and name cleared and its core seat an unnamed human,
    /// marked not connected. Its command stream is kept, so the next joiner's
    /// grant closes every
    /// earlier generation. Refused while a result is unsaved, and unless the
    /// pod is in `Lobby` and the seat is a claimed, disconnected guest seat.
    /// Stores nothing.
    pub fn stage_seat_release(&self, draft_code: &str, seat: usize) -> Result<SeatRelease, String> {
        let session = self
            .sessions
            .get(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        if session.pending.is_some() {
            return Err(FIFO_RESULT_UNSAVED.to_string());
        }
        if session.session.status != DraftStatus::Lobby {
            return Err("only an unstarted pod releases a seat".to_string());
        }
        if seat == DRAFT_HOST_SEAT {
            return Err("the host's seat is never released".to_string());
        }
        let token = session
            .player_tokens
            .get(seat)
            .filter(|token| !token.is_empty())
            .cloned()
            .ok_or_else(|| "the draft seat is not claimed".to_string())?;
        if session.connected[seat] {
            return Err("the draft seat is connected".to_string());
        }
        let mut core = session.session.clone();
        core.seats[seat] = DraftSeat::Human {
            player_id: PlayerId(seat as u8),
            display_name: String::new(),
        };
        mark_seat_connected(&mut core, seat, false);
        let mut persisted = session.persisted_with_core(&core, &session.command_streams);
        persisted.player_tokens[seat].clear();
        persisted.display_names[seat].clear();
        let row = serde_json::to_string(&persisted)
            .map_err(|error| format!("failed to serialize draft session: {error}"))?;
        Ok(SeatRelease {
            seat,
            token,
            core,
            row,
        })
    }

    /// Installs a saved release: the seat's token and name cleared, the core
    /// its row saved (the seat an unnamed human, marked not connected), and
    /// its token no longer indexed. Refuses a release whose token is no
    /// longer the seat's.
    pub fn commit_seat_release(
        &mut self,
        draft_code: &str,
        release: SeatRelease,
    ) -> Result<(), String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        let seat = release.seat;
        if session.player_tokens.get(seat) != Some(&release.token) {
            return Err("the released seat's token is no longer the seat's".to_string());
        }
        session.player_tokens[seat].clear();
        session.display_names[seat].clear();
        session.session = release.core;
        self.token_to_draft.remove(&release.token);
        // The release is the transition the lapse triggered: it ends the lapse.
        self.reconnect.consume(draft_code, PlayerId(seat as u8));
        info!(draft = %draft_code, seat, "released a lobby seat whose grace expired");
        Ok(())
    }

    /// The seat command whose result is held unsaved, if the held result is
    /// one.
    pub fn held_command(&self, draft_code: &str) -> Option<HeldSeatCommand> {
        self.sessions.get(draft_code)?.pending.as_deref()?.held
    }

    /// The row of the pod's unsaved result, if any.
    pub fn pending_row(&self, draft_code: &str) -> Option<&str> {
        self.sessions
            .get(draft_code)?
            .pending
            .as_deref()
            .map(|pending| pending.row.as_str())
    }

    /// Makes the saved result the committed core, with its lobby metadata,
    /// record of spawned games and command streams, and returns the
    /// follow-ups its commit runs. A seat the candidate turns into a bot is
    /// no longer attached: its wrapper flag is cleared. Drops each unserved
    /// record whose binding the commit dropped or replaced.
    pub fn commit_pending_result(&mut self, draft_code: &str) -> Result<CommittedResult, String> {
        let session = self
            .sessions
            .get_mut(draft_code)
            .ok_or_else(|| format!("Draft not found: {draft_code}"))?;
        let pending = session
            .pending
            .take()
            .ok_or_else(|| "no draft result is staged".to_string())?;
        let PendingResult {
            candidate,
            lobby_meta,
            active_matches,
            streams,
            held,
            pick_timer,
            row: _,
        } = *pending;
        for (seat, (committed, next)) in session
            .session
            .seats
            .iter()
            .zip(candidate.seats.iter())
            .enumerate()
        {
            if matches!(next, DraftSeat::Bot { .. }) && !matches!(committed, DraftSeat::Bot { .. })
            {
                if let Some(connected) = session.connected.get_mut(seat) {
                    *connected = false;
                }
            }
        }
        session.session = candidate;
        session.lobby_meta = lobby_meta;
        session.active_matches = active_matches;
        session.command_streams = streams;
        session
            .unserved_bindings
            .retain(|match_id, binding| session.active_matches.get(match_id) == Some(binding));
        Ok(CommittedResult { held, pick_timer })
    }
}

/// The record of spawned games a staged result commits: the committed one,
/// less the binding of the game whose own result (or release) it records, but
/// only while the binding is still the one the result was settled from: a
/// newer lifetime bound to the same pairing is never dropped by an older
/// lifetime's result.
fn retiring_record(
    committed: &HashMap<String, MatchBinding>,
    retiring: Option<(&str, &MatchBinding)>,
) -> HashMap<String, MatchBinding> {
    let mut record = committed.clone();
    if let Some((match_id, binding)) = retiring {
        if record.get(match_id) == Some(binding) {
            record.remove(match_id);
        }
    }
    record
}

/// Whether a staged candidate leaves the committed pod as it was: its core,
/// its lobby metadata (only a start clears it) and its record of spawned
/// games all equal the committed ones.
fn leaves_pod_unchanged(
    session: &DraftSession,
    candidate: &draft_core::types::DraftSession,
    lobby_meta: Option<&PersistedLobbyMeta>,
    active_matches: &HashMap<String, MatchBinding>,
) -> bool {
    *candidate == session.session
        && lobby_meta.is_some() == session.lobby_meta.is_some()
        && *active_matches == session.active_matches
}

/// One server auto-pick for `seat` on `core`, through draft-core's reducer:
/// a shared-stack pod's forced decision for its active seat, or a random
/// pick of the seat's pick-step count. Refused, changing nothing, outside
/// `Drafting` and for a seat that owes nothing.
fn auto_pick_seat_in(
    core: &mut draft_core::types::DraftSession,
    draft_code: &str,
    seat: u8,
    pack_source: Option<&dyn PackSource>,
) -> Result<(), String> {
    if core.status != DraftStatus::Drafting {
        return Err("draft not in Drafting status".into());
    }

    // THE DISPATCH SITS ABOVE the `view.current_pack` read below, which is
    // this function's own dominating conjunct: a shared-stack session
    // leaves `current_pack` all-`None`, so an arm placed BELOW it would be
    // dead and would silently return "no pending pack" instead of driving
    // the turn.
    match core.kind.procedure().distribution {
        PackDistribution::SharedStackPiles { .. } => {
            // `forced_decision` is asked of the ONE legality authority; it
            // is not an AI and not a pile evaluation. `None` here is the
            // REACHABLE case, not an impossibility: the disconnect-expiry
            // caller passes the DISCONNECTED seat, which for a shared-stack
            // pod need not be the active one. Refusing is the only right
            // answer -- driving the ACTIVE seat's turn because a DIFFERENT
            // seat disconnected would be a rules violation dressed as
            // robustness -- and it must mutate nothing.
            let (decision, pile) = {
                let state = core
                    .shared_stack
                    .as_ref()
                    .ok_or_else(|| format!("draft {draft_code} has no shared stack"))?;
                let decision = draft_core::shared_stack::forced_decision(state, seat)
                    .ok_or_else(|| format!("seat {seat} is not the active shared-stack seat"))?;
                // The cursor is read from the SAME state `forced_decision`
                // was asked about. Any other value is refused
                // `SharedStackRefusal::PileNotActive` -- correct behaviour,
                // but a silently no-op timeout path -- so the cursor is the
                // contract here and not an implementation detail.
                (decision, state.cursor)
            };
            let action = DraftAction::SharedStackDecision {
                seat,
                pile,
                decision,
            };
            draft_core::session::apply(core, action, pack_source)
                .map_err(|e| format!("auto-pick failed: {e}"))?;
            info!(draft = %draft_code, seat, ?decision, "drove a shared-stack turn for a stalled seat");
            return Ok(());
        }
        // `PickAndPass` keeps today's body verbatim below. `AllAtOnce`
        // reaches the same body and lands on its existing "no pending pack"
        // refusal, which is the right answer: it has no pick step.
        PackDistribution::PickAndPass | PackDistribution::AllAtOnce => {}
    }

    let view = draft_core::view::filter_for_player(core, seat);
    let pack = view
        .current_pack
        .ok_or_else(|| format!("seat {seat} has no pending pack"))?;

    if pack.is_empty() {
        return Err(format!("seat {seat} pack is empty"));
    }

    // CR 903.13b: a seat's pick step takes its kind's whole card count —
    // one for the four CR 905.1a kinds, two for CommanderDraft — dropping
    // to the remainder on an odd final pick. `Winston` reports `1` on that
    // axis but takes no pick step at all and never reaches this line: the
    // `SharedStackPiles` arm above returned before it. Reading the count
    // from the
    // procedure is what keeps the disconnected-seat auto-pick and the
    // reducer's `expected` in agreement by construction rather than by
    // coincidence. Was a hardcoded single id, which stalled a Commander pod
    // at `WrongPickCardCount`.
    //
    // The other half of the discharged marker, decided here so it is not
    // re-asked: `guard_create_draft_with_settings` does NOT gain a kind
    // allowlist. `DraftKind`'s deserialization already refuses every
    // non-variant, so an allowlist would re-express the type system as a
    // runtime string check; the guard's job is bounding client-supplied
    // strings and sizes before clone-heavy work, not policy; every kind is
    // now genuinely creatable server-side, so there is nothing to deny; and
    // an allowlist would become a second authority over which kinds exist,
    // competing with `DraftKind::ALL`.
    let cards_per_pick = usize::from(core.config.kind.procedure().cards_per_pick).min(pack.len());
    let mut rng = rand::rng();
    // `swap_remove` off a scratch Vec draws DISTINCT ids; drawing twice by
    // index into the pack could pick the same card twice, which the reducer
    // rejects.
    let mut remaining: Vec<String> = pack.iter().map(|c| c.instance_id.clone()).collect();
    let card_instance_ids: Vec<String> = (0..cards_per_pick)
        .map(|_| remaining.swap_remove(rng.random_range(0..remaining.len())))
        .collect();

    let action = DraftAction::Pick {
        seat,
        card_instance_ids,
    };
    draft_core::session::apply(core, action, pack_source)
        .map_err(|e| format!("auto-pick failed: {e}"))?;

    info!(draft = %draft_code, seat, "auto-picked random card for disconnected seat");
    Ok(())
}

/// The one staging body of a legacy operation, on a clone of the committed
/// core: the client authority when a seat acts, the legacy admission (a
/// FIFO-only action is refused), the companion check, and the legacy reducer.
/// Returns the authorized action, the candidate core and the candidate lobby
/// metadata (a start clears it).
fn stage_legacy_candidate(
    session: &DraftSession,
    card_db: Option<&engine::database::CardDatabase>,
    seat: Option<usize>,
    action: DraftAction,
    pack_source: Option<&dyn PackSource>,
) -> Result<
    (
        DraftAction,
        draft_core::types::DraftSession,
        Option<PersistedLobbyMeta>,
    ),
    String,
> {
    let action = match seat {
        Some(seat) => authorize_client_draft_action(seat, action)?,
        None => action,
    };
    admit_dormant_action(&session.session, &action)?;
    check_submit_companion(&session.session, card_db, &action)?;
    if seat.is_some() {
        admit_client_table_action(session, &action)?;
    }
    let clears_lobby = matches!(action, DraftAction::StartDraft);
    let mut candidate = session.session.clone();
    draft_core::session::apply(&mut candidate, action.clone(), pack_source).map_err(|error| {
        warn!(draft = %session.draft_code, %error, "draft action rejected");
        format!("Draft error: {error}")
    })?;
    let lobby_meta = if clears_lobby {
        None
    } else {
        session.lobby_meta.clone()
    };
    Ok((action, candidate, lobby_meta))
}

/// A legacy result's pick-timer follow-up, latched from the committed and
/// candidate cores by `rule`.
fn pick_timer_follow_up(
    rule: PickTimerRule,
    committed: &draft_core::types::DraftSession,
    candidate: &draft_core::types::DraftSession,
) -> PickTimerFollowUp {
    let rearm = match rule {
        PickTimerRule::OnNewWindow => {
            should_rearm_pick_timer(Some(pick_window(committed)), Some(pick_window(candidate)))
        }
        PickTimerRule::WhileDrafting => candidate.status == DraftStatus::Drafting,
        PickTimerRule::Never => false,
    };
    if rearm {
        PickTimerFollowUp::Rearm
    } else {
        PickTimerFollowUp::Keep
    }
}

/// Marks `seat` connected or not in `core`'s connection marks, on either
/// flow, at the core's own clock: a connection is not a timed draft event, so
/// the mark moves no clock, and a mark that already holds leaves `core` equal
/// to its input. A mark core refuses (a bot seat keeps no mark) leaves `core`
/// as it is.
fn mark_seat_connected(core: &mut draft_core::types::DraftSession, seat: usize, connected: bool) {
    let Ok(seat) = u8::try_from(seat) else {
        return;
    };
    // The core's own time, read through its clamp (the earliest instant
    // clamps to the last time it observed); a legacy core has no clock.
    let now_ms = core.clock_reading(0).ok().flatten().unwrap_or(0);
    let mut marked = core.clone();
    if draft_core::session::apply_at(
        &mut marked,
        DraftAction::SetSeatConnected { seat, connected },
        None,
        now_ms,
    )
    .is_ok()
    {
        *core = marked;
    }
}

/// A new public pod's seats: seat 0 claimed by its host with a fresh token,
/// named and connected, every other seat an unnamed human, and seat 0's
/// command stream granted its first generation. Shared by both public
/// creates.
struct HostClaimedSeats {
    core_seats: Vec<DraftSeat>,
    player_tokens: Vec<String>,
    connected: Vec<bool>,
    display_names: Vec<String>,
    command_streams: Vec<SeatCommandStream>,
}

impl HostClaimedSeats {
    fn new(pod_size: usize, host_name: String) -> Result<Self, String> {
        let mut display_names = vec![String::new(); pod_size];
        *display_names
            .get_mut(DRAFT_HOST_SEAT)
            .ok_or_else(|| "a pod has a host seat".to_string())? = host_name;
        let core_seats = display_names
            .iter()
            .enumerate()
            .map(|(seat, name)| {
                Ok(DraftSeat::Human {
                    player_id: PlayerId(
                        u8::try_from(seat).map_err(|_| "Invalid seat index".to_string())?,
                    ),
                    display_name: name.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut player_tokens = vec![String::new(); pod_size];
        player_tokens[DRAFT_HOST_SEAT] = generate_player_token();
        let mut connected = vec![false; pod_size];
        connected[DRAFT_HOST_SEAT] = true;
        let mut command_streams = vec![SeatCommandStream::default(); pod_size];
        command_streams[DRAFT_HOST_SEAT].open_next()?;
        Ok(Self {
            core_seats,
            player_tokens,
            connected,
            display_names,
            command_streams,
        })
    }

    fn into_session(
        self,
        draft_code: String,
        core: draft_core::types::DraftSession,
        config: DraftConfig,
        lobby_meta: PersistedLobbyMeta,
        schedule: DraftSchedule,
    ) -> DraftSession {
        DraftSession {
            draft_code,
            session: core,
            player_tokens: self.player_tokens,
            connected: self.connected,
            display_names: self.display_names,
            config,
            active_matches: HashMap::new(),
            lobby_meta: Some(lobby_meta),
            schedule,
            command_streams: self.command_streams,
            pending: None,
            owed: VecDeque::new(),
            unserved_bindings: HashMap::new(),
        }
    }
}

/// The one staging body of a FIFO operation: the client authority for a
/// seat's action, the companion check, and core's staged transaction on a
/// clone of the committed core. Returns the authorized action and the
/// candidate core.
fn stage_fifo_candidate(
    session: &DraftSession,
    card_db: Option<&engine::database::CardDatabase>,
    seat: Option<usize>,
    action: DraftAction,
    pack_source: Option<&dyn PackSource>,
    now_ms: u64,
) -> Result<(DraftAction, draft_core::types::DraftSession), String> {
    let action = match seat {
        Some(seat) => {
            let action = authorize_client_draft_action(seat, action)?;
            admit_client_table_action(session, &action)?;
            action
        }
        None => action,
    };
    check_submit_companion(&session.session, card_db, &action)?;
    let mut candidate = session.session.clone();
    draft_core::session::apply_at(&mut candidate, action.clone(), pack_source, now_ms).map_err(
        |error| {
            warn!(draft = %session.draft_code, %error, "FIFO draft operation rejected");
            format!("Draft error: {error}")
        },
    )?;
    Ok((action, candidate))
}

/// A seat command's answer for its key's status; `None` for a new key.
fn seat_command_answer_from(status: SeatCommandStatus<'_>) -> Option<SeatCommandAnswer> {
    match status {
        SeatCommandStatus::Committed(receipt) => Some(SeatCommandAnswer::Committed {
            prompt_id: receipt.prompt_id.clone(),
            view: Box::new(receipt.view.clone()),
            readings: receipt.readings.clone(),
        }),
        SeatCommandStatus::ReceiptExpired => Some(SeatCommandAnswer::ReceiptExpired),
        SeatCommandStatus::NotCommitted => Some(SeatCommandAnswer::StreamClosed),
        SeatCommandStatus::Stale => Some(SeatCommandAnswer::Stale),
        SeatCommandStatus::New => None,
    }
}

/// The lapses one [`DraftSessionManager::sweep_expired_seats`] call found,
/// each consumed and owed the shell's act.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DraftSeatSweep {
    /// Unstarted pods whose host lapsed, owed the delete-first reap.
    pub host_lapsed: Vec<String>,
    /// Drafting seats of legacy pods, owed an auto-pick through the fence.
    pub lapsed_drafting: Vec<(String, u8)>,
    /// Lapsed lobby guest seats, owed the saved release.
    pub lapsed_lobby_guests: Vec<(String, usize)>,
}

/// A spawned draft match game session.
#[derive(Debug, Clone)]
pub struct DraftMatchSpawn {
    pub match_id: String,
    pub round: u8,
    pub game_code: String,
    /// The Full lifetime allocated for the game, which its pairing's binding names.
    pub full_key: crate::session::FullSessionKey,
    pub player_a: DraftMatchPlayer,
    pub player_b: DraftMatchPlayer,
    /// Opponent display name indexed by draft seat (0 = player_a.seat, 1 = player_b.seat).
    pub opponent_names: [String; 2],
}

#[derive(Debug, Clone)]
pub struct DraftMatchPlayer {
    pub draft_seat: u8,
    pub game_player: PlayerId,
}

fn deck_payload_from_submission(
    db: &engine::database::CardDatabase,
    combos: &ComboTable,
    submission: &DraftDeckSubmission,
    format_config: &FormatConfig,
) -> Result<engine::game::deck_loading::PlayerDeckPayload, String> {
    let deck = DeckData {
        main_deck: submission.main_deck.clone(),
        // DEFERRED(out of scope -- the server-hosted draft launches 1v1
        // pairings only). Two independent reasons this slot stays empty rather
        // than being filled from `submission.commanders`.
        //
        // (1) No Commander session reaches this code:
        // `PostDraftPlay::CompleteImmediately` maps CommanderDraft to
        // `DraftStatus::Complete`, `apply_generate_pairings` is the only writer
        // of `session.pairings`, and `ensure_pairings_generated` refuses to run
        // outside `DraftStatus::Pairing` -- so the pairing loop that calls this
        // function never has a pairing to iterate.
        //
        // (2) Filling it unconditionally would change the four existing kinds:
        // `apply_submit_deck` has no per-kind gate on the designation list and
        // `load_and_hydrate_decks` places commanders unconditionally, so a
        // Premier/Traditional/Sealed submission carrying designations would
        // start a `FormatConfig::limited()` game with cards in the command
        // zone.
        //
        // A Commander pod launches client-side; see the pod launch path.
        commander: Vec::new(),
        companion: submission.companion.clone().into_iter().collect(),
        attraction_deck: Vec::new(),
        signature_spell: Vec::new(),
        printings: submission.printings.clone(),
        ..Default::default()
    };
    if let Some(partition) = &submission.accepted_copy_partition {
        deck_resolve::resolve_deck_with_trusted_printings(
            db,
            combos,
            &deck,
            &partition.main_slots,
            &partition.sideboard,
            partition.companion_index,
            format_config,
        )
    } else {
        deck_resolve::resolve_deck(db, combos, &deck)
    }
}

impl Default for DraftSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Generate a 6-character uppercase alphanumeric draft code.
pub fn generate_draft_code() -> String {
    let mut rng = rand::rng();
    let chars: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
    (0..6)
        .map(|_| chars[rng.random_range(0..chars.len())])
        .collect()
}

/// The draft host occupies seat 0 (`create_draft` assigns the creator seat 0).
pub const DRAFT_HOST_SEAT: usize = 0;

/// The join admission every join applies, legacy and FIFO alike: the pod's
/// password, its `Lobby` status, its host present, and its first open seat.
fn admit_join(session: &DraftSession, password: Option<&str>) -> Result<usize, String> {
    if let Some(meta) = &session.lobby_meta {
        match (&meta.password, password) {
            (None, _) => {}
            (Some(_), None) => return Err("password_required".to_string()),
            (Some(expected), Some(provided)) if expected == provided => {}
            (Some(_), Some(_)) => return Err("Wrong password".to_string()),
        }
    }
    if session.session.status != DraftStatus::Lobby {
        return Err("Draft has already started".to_string());
    }
    if !session.connected[DRAFT_HOST_SEAT] {
        return Err(HOST_AWAY_REFUSAL.to_string());
    }
    session
        .first_open_seat()
        .ok_or_else(|| "Draft is already full".to_string())
}

fn admit_dormant_action(
    session: &draft_core::types::DraftSession,
    action: &DraftAction,
) -> Result<(), String> {
    refuse_fifo_core(session)?;
    if action.is_fifo_only() {
        return Err(draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string());
    }
    Ok(())
}

/// The one check of a client's table action against the committed pod,
/// after the client authority and before core is asked; a refusal changes
/// nothing. The committed table's [`NativeTable::admit_host_command`] judges
/// it, the authority the host's offers are built from. Server actions are not
/// client actions and are not checked here.
fn admit_client_table_action(session: &DraftSession, action: &DraftAction) -> Result<(), String> {
    session.table().admit_host_command(action)
}

/// CR 702.139a/b: a native deck submission's companion designation is checked
/// by the engine's Limited eligibility authority BEFORE the reducer mutates, so
/// the server never acknowledges a deck that match admission would refuse. Every
/// other action passes through untouched.
fn check_submit_companion(
    session: &draft_core::types::DraftSession,
    db: Option<&engine::database::CardDatabase>,
    action: &DraftAction,
) -> Result<(), String> {
    let DraftAction::SubmitDeck {
        main_deck,
        commanders,
        companion,
        ..
    } = action
    else {
        return Ok(());
    };
    draft_core::session::check_submission_companion(
        session,
        db,
        main_deck,
        commanders,
        companion.as_deref(),
    )
    .map_err(|e| match e {
        // Carry the refusal's own reason, as the wasm submit path does.
        draft_core::types::DraftError::ValidationFailed { errors } => format!(
            "Draft error: {}",
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        ),
        other => format!("Draft error: {other}"),
    })
}

/// Authorize a client-originated draft action against the authenticated seat.
///
/// The client controls the action's payload `seat`, but a player may only act
/// for the seat their token maps to, and only the host may drive table-wide
/// state. This is the single authority for that check; it runs in
/// `handle_draft_action` (the client path) and is intentionally NOT applied by
/// `apply_system_action` (trusted server-internal actions). The transport-layer
/// `client_forbidden_draft_action_reason` in phase-server is a complementary
/// earlier gate that blocks actions never permitted from any client.
pub(crate) fn authorize_client_draft_action(
    seat: usize,
    action: DraftAction,
) -> Result<DraftAction, String> {
    match action {
        DraftAction::Select {
            prompt_id,
            picked_card_instance_ids,
            burned_card_instance_ids,
            effect_card_instance_ids,
            ..
        } => Ok(DraftAction::Select {
            seat: u8::try_from(seat).map_err(|_| "Invalid authenticated seat".to_string())?,
            prompt_id,
            picked_card_instance_ids,
            burned_card_instance_ids,
            effect_card_instance_ids,
        }),
        DraftAction::AdvanceClock => Err("AdvanceClock is server-internal".to_string()),
        // Seat-scoped: overwrite the client-supplied seat with the authenticated
        // seat so a player cannot pick from or submit a deck for another seat.
        DraftAction::Pick {
            card_instance_ids, ..
        } => Ok(DraftAction::Pick {
            seat: seat as u8,
            card_instance_ids,
        }),
        DraftAction::PickWithDraftEffect {
            effect_card_instance_id,
            card_instance_ids,
            ..
        } => Ok(DraftAction::PickWithDraftEffect {
            seat: seat as u8,
            effect_card_instance_id,
            card_instance_ids,
        }),
        // The seat is table authority and is overwritten with the authenticated
        // one. Submission data is carried through unchanged.
        DraftAction::SubmitDeck {
            main_deck,
            commanders,
            companion,
            printings,
            copy_selection,
            ..
        } => {
            crate::draft_action_payload_guard::validate_native_copy_selection(
                copy_selection.as_deref(),
            )?;
            Ok(DraftAction::SubmitDeck {
                seat: seat as u8,
                main_deck,
                commanders,
                companion,
                printings,
                copy_selection,
            })
        }
        // The seat is table authority and is overwritten with the
        // authenticated one; the pile and the decision are player data and are
        // carried through untouched. EXACTLY `Pick`'s contract above. The
        // host-only arm below would let ONLY seat 0 ever decide, and it
        // compiles -- which is why this arm is named rather than left to the
        // compiler.
        DraftAction::SharedStackDecision { pile, decision, .. } => {
            Ok(DraftAction::SharedStackDecision {
                seat: seat as u8,
                pile,
                decision,
            })
        }
        // Table authority: only the host may start the draft, advance rounds,
        // generate pairings, report results, or replace a seat with a bot.
        DraftAction::Control { .. }
        | DraftAction::StartDraft
        | DraftAction::AdvanceRound
        | DraftAction::GeneratePairings
        | DraftAction::ReportMatchResult { .. } => {
            if seat == DRAFT_HOST_SEAT {
                Ok(action)
            } else {
                Err("Only the draft host can perform this action".to_string())
            }
        }
        // The host's own seat stays human, so the host's controls stay at
        // the table.
        DraftAction::ReplaceSeatWithBot { seat: target, name } => {
            if seat != DRAFT_HOST_SEAT {
                Err("Only the draft host can perform this action".to_string())
            } else if usize::from(target) == DRAFT_HOST_SEAT {
                Err(HOST_SEAT_STAYS_HUMAN.to_string())
            } else {
                Ok(DraftAction::ReplaceSeatWithBot { seat: target, name })
            }
        }
        // Server-internal only — never accepted from a client wire surface.
        DraftAction::SetSeatConnected { .. } => {
            Err("SetSeatConnected is server-internal".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use draft_core::types::{
        DeckAddableCards, DraftKind, DraftSource, PodPolicy, SpectatorVisibility, TournamentFormat,
    };
    use engine::database::CardDatabase;

    fn test_config() -> DraftConfig {
        DraftConfig {
            flow: draft_core::types::DraftFlow::LegacyBarrier,
            selection_policy: draft_core::types::DraftSelectionPolicy::default(),
            clock_policy: draft_core::types::DraftClockPolicy::default(),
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

    fn printing_row(name: &str, set: &str, count: u32) -> serde_json::Value {
        serde_json::json!({
            "section": "main_deck", "name": name, "count": count,
            "printing": { "set_code": set, "collector_number": "001" }
        })
    }

    fn printing_pod(kind: DraftKind) -> (DraftSessionManager, String, Vec<String>) {
        let mut mgr = DraftSessionManager::new();
        let config = DraftConfig {
            kind,
            pack_count: kind.procedure().packs_per_player,
            ..test_config()
        };
        let (code, _, _) = mgr.create_draft(config, "Alice".into());
        for seat in 1..8 {
            mgr.join_draft(&code, format!("Player {seat}"), None)
                .unwrap();
        }
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".into(),
            cards_per_pack: 14,
        };
        mgr.apply_system_action(&code, DraftAction::StartDraft, Some(&source))
            .unwrap();
        while mgr.sessions[&code].session.status == DraftStatus::Drafting {
            for seat in 0..8 {
                let card = mgr.sessions[&code].session.current_pack[seat]
                    .as_ref()
                    .unwrap()
                    .0[0]
                    .instance_id
                    .clone();
                mgr.apply_system_action(
                    &code,
                    DraftAction::Pick {
                        seat: seat as u8,
                        card_instance_ids: vec![card],
                    },
                    Some(&source),
                )
                .unwrap();
            }
        }
        assert_eq!(
            mgr.sessions[&code].session.status,
            DraftStatus::Deckbuilding
        );
        let tokens = mgr.sessions[&code].player_tokens.clone();
        (mgr, code, tokens)
    }

    fn submit_printing_frame(
        mgr: &mut DraftSessionManager,
        code: &str,
        token: &str,
        main: Vec<String>,
        printings: Option<serde_json::Value>,
    ) -> Result<Vec<DraftPlayerView>, String> {
        use crate::client_message_wire_guard::guard_client_message_before_dispatch;
        use crate::protocol::ClientMessage;
        let mut data = serde_json::json!({
            "seat": 0, "main_deck": main, "commanders": []
        });
        if let Some(rows) = printings {
            data["printings"] = rows;
        }
        let wire = serde_json::json!({
            "type": "DraftAction", "data": {
                "draft_code": code,
                "action": { "type": "SubmitDeck", "data": data },
                "request_id": 1
            }
        });
        let message: ClientMessage =
            serde_json::from_str(&wire.to_string()).map_err(|error| error.to_string())?;
        guard_client_message_before_dispatch(&message, crate::protocol::ServerMode::Full)?;
        let ClientMessage::DraftAction {
            draft_code, action, ..
        } = message
        else {
            unreachable!()
        };
        mgr.handle_draft_action(&draft_code, token, action, None)
    }

    /// CR 702.139a/b: the native submission path runs the engine's companion
    /// check before the reducer mutates, so a Gyruda-class designation whose
    /// starting deck holds an odd-mana-value card is refused (and nothing is
    /// recorded), while the corrected submission proceeds. With no card
    /// database the designation fails closed.
    #[test]
    fn native_submission_refuses_a_companion_the_starting_deck_makes_ineligible() {
        use engine::database::CardDatabase;
        use engine::types::card::CardFace;
        use engine::types::keywords::{CompanionCondition, Keyword};
        use engine::types::mana::ManaCost;

        let (mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let pool: Vec<String> = mgr.sessions[&code].session.pools[1]
            .iter()
            .map(|card| card.name.clone())
            .collect();
        let (companion, odd) = (pool[0].clone(), pool[1].clone());
        let mut faces = std::collections::BTreeMap::new();
        for name in &pool {
            let face = CardFace {
                name: name.clone(),
                mana_cost: ManaCost::generic(if *name == odd { 3 } else { 2 }),
                keywords: if *name == companion {
                    vec![Keyword::Companion(CompanionCondition::EvenManaValues)]
                } else {
                    Vec::new()
                },
                ..CardFace::default()
            };
            faces.insert(name.to_lowercase(), serde_json::to_value(&face).unwrap());
        }
        let db = std::sync::Arc::new(
            CardDatabase::from_json_str(&serde_json::to_string(&faces).unwrap()).unwrap(),
        );
        let submit = |mgr: &mut DraftSessionManager, main: Vec<String>| {
            mgr.handle_draft_action(
                &code,
                &tokens[1],
                DraftAction::SubmitDeck {
                    seat: 1,
                    main_deck: main,
                    commanders: Vec::new(),
                    companion: Some(companion.clone()),
                    copy_selection: None,
                    printings: Vec::new(),
                },
                None,
            )
        };
        let mut with_odd: Vec<String> = vec!["Plains".to_string(); 39];
        with_odd.push(odd.clone());
        let fixed: Vec<String> = vec!["Plains".to_string(); 40];

        // No card database: a designation cannot be verified.
        let (mut bare, bare_code, bare_tokens) = printing_pod(DraftKind::Premier);
        let bare_companion = bare.sessions[&bare_code].session.pools[1][0].name.clone();
        let error = bare
            .handle_draft_action(
                &bare_code,
                &bare_tokens[1],
                DraftAction::SubmitDeck {
                    seat: 1,
                    main_deck: fixed.clone(),
                    commanders: Vec::new(),
                    companion: Some(bare_companion),
                    copy_selection: None,
                    printings: Vec::new(),
                },
                None,
            )
            .unwrap_err();
        assert!(error.contains("cannot be verified"), "{error}");

        let mut mgr = mgr.with_card_db(db);
        let error = submit(&mut mgr, with_odd).unwrap_err();
        assert!(error.contains("not a legal companion"), "{error}");
        assert!(mgr.sessions[&code].session.submitted_decks.is_empty());

        let views = submit(&mut mgr, fixed).expect("the corrected submission proceeds");
        assert!(views[1].seats[1].has_submitted_deck);
    }

    #[test]
    fn submitted_printings_survive_native_ingress_and_storage() {
        let (mut mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let rows = serde_json::json!([printing_row("Plains", "lea", 2)]);
        let views = submit_printing_frame(
            &mut mgr,
            &code,
            &tokens[1],
            vec!["Plains".into(); 40],
            Some(rows.clone()),
        )
        .unwrap();
        assert!(views[0].seats[1].has_submitted_deck);
        let stored =
            serde_json::to_value(&mgr.sessions[&code].session.submitted_decks[&PlayerId(1)])
                .unwrap();
        assert_eq!(stored["seat"], 1);
        assert_eq!(
            stored["printings"], rows,
            "authenticated submission retains owner printings"
        );
        assert!(!mgr.sessions[&code]
            .session
            .submitted_decks
            .contains_key(&PlayerId(0)));
    }

    #[test]
    fn submitted_printings_outer_wire_bytes() {
        use crate::protocol::ClientMessage;
        for data in [
            r#"{"seat":0,"main_deck":["Plains"],"commanders":[]}"#,
            r#"{"seat":0,"main_deck":["Plains"],"commanders":[],"printings":[{"section":"main_deck","name":"Plains","count":1,"printing":{"set_code":"lea","collector_number":"001"}}]}"#,
        ] {
            let expected = format!(
                r#"{{"type":"DraftAction","data":{{"draft_code":"ABCD12","action":{{"type":"SubmitDeck","data":{data}}},"request_id":1}}}}"#
            );
            for wire in [
                expected.clone(),
                format!(
                    r#"{{"data":{{"request_id":1,"draft_code":"ABCD12","action":{{"data":{data},"type":"SubmitDeck"}}}},"type":"DraftAction"}}"#
                ),
            ] {
                let message: ClientMessage = serde_json::from_str(&wire).unwrap();
                assert_eq!(
                    serde_json::to_string(&message).unwrap(),
                    expected,
                    "native frame bytes"
                );
            }
        }
    }

    use engine::types::card_printing::{CardFinish, CardPrinting, FoilTreatment};

    fn exact_fixture_copy(
        id: &str,
        name: &str,
        printing: Option<CardPrinting>,
    ) -> draft_core::types::DraftCardInstance {
        draft_core::types::DraftCardInstance {
            instance_id: id.into(),
            name: name.into(),
            set_code: printing
                .as_ref()
                .map_or_else(String::new, |p| p.set_code.clone()),
            collector_number: printing
                .as_ref()
                .map_or_else(String::new, |p| p.collector_number.clone()),
            printing,
            rarity: "common".into(),
            colors: vec![],
            cmc: 0,
            type_line: String::new(),
            land_kind: None,
            draft_effect: None,
        }
    }

    const CORPSE: &str = "Walking Corpse";
    const GYRUDA: &str = "Gyruda, Doom of Depths";

    const STANDARD_FOIL: CardFinish = CardFinish::Foil(FoilTreatment::Standard);

    fn assert_fixture_finish(printing: &CardPrinting, finish: CardFinish) {
        assert_eq!(
            serde_json::to_value(printing).unwrap()["resolved_finish"],
            serde_json::json!(finish)
        );
    }

    fn exact_fixture_printing(set: &str, collector: &str, finish: CardFinish) -> CardPrinting {
        let mut printing = CardPrinting::owner(set, collector);
        printing.finish = Some(serde_json::json!(finish));
        printing
    }

    fn exact_fixture_database() -> std::sync::Arc<CardDatabase> {
        let db = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
        let names = [
            CORPSE,
            GYRUDA,
            "Savannah Lions",
            "Forest",
            "Island",
            "Living Wish",
            "Jeweled Bird",
        ];
        let mut cards: serde_json::Map<String, serde_json::Value> = names
            .into_iter()
            .map(|name| {
                (
                    name.to_lowercase(),
                    serde_json::to_value(db.get_face_by_name(name).unwrap()).unwrap(),
                )
            })
            .collect();
        // This fixture observes Cove in the deck before any land is played.
        let cove = engine::types::card::CardFace {
            name: "Tranquil Cove".into(),
            card_type: engine::types::card_type::CardType {
                core_types: vec![engine::types::card_type::CoreType::Land],
                ..Default::default()
            },
            oracle_text: Some("This land enters tapped.\nWhen this land enters, you gain 1 life.\n{T}: Add {W} or {U}.".into()),
            ..Default::default()
        };
        cards.insert("tranquil cove".into(), serde_json::to_value(cove).unwrap());
        std::sync::Arc::new(
            CardDatabase::from_json_str(&serde_json::Value::Object(cards).to_string()).unwrap(),
        )
    }

    #[test]
    fn native_sealed_historical_excluded_pool_card_does_not_strand_pairing() {
        use engine::game::engine::apply;
        use engine::game::scenario::GameRunner;
        use engine::types::actions::{GameAction, MulliganChoice};
        use engine::types::card_printing::{CardFinish, DeckSection, FoilTreatment};
        use engine::types::game_state::{CompanionChoiceSource, CompanionDeclaration, WaitingFor};
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::match_config::MatchType;
        use engine::types::phase::Phase;
        use engine::types::zones::Zone;
        use engine::types::ObjectId;

        const EXCLUDED: &str = "Stone-Throwing Devils";
        const ANTE: &str = "Jeweled Bird";

        struct HistoricalSealedPacks;
        impl PackSource for HistoricalSealedPacks {
            fn generate_pack(
                &self,
                rng: &mut dyn rand::RngCore,
                seat: u8,
                pack_number: u8,
            ) -> draft_core::types::DraftPack {
                let mut pack = draft_core::pack_source::FixturePackSource {
                    set_code: "ARN".into(),
                    cards_per_pack: 14,
                }
                .generate_pack(rng, seat, pack_number);
                for copy in &mut pack.0 {
                    *copy = exact_fixture_copy(
                        &copy.instance_id,
                        "Forest",
                        Some(CardPrinting::owner("m21", "274")),
                    );
                }
                if (seat, pack_number) == (0, 0) {
                    let copy = &mut pack.0[1];
                    *copy = exact_fixture_copy(
                        &copy.instance_id,
                        ANTE,
                        Some(CardPrinting::owner("arn", "66")),
                    );
                    copy.rarity = "uncommon".into();
                }
                pack
            }
        }
        let standard_foil = CardFinish::Foil(FoilTreatment::Standard);
        let printing = |finish| {
            let mut printing = CardPrinting::owner("iko", "221");
            printing.finish = Some(serde_json::to_value(finish).unwrap());
            printing
        };
        let foil = printing(standard_foil);
        let nonfoil = printing(CardFinish::Nonfoil);
        let db = exact_fixture_database();
        let combos = ComboTable::default();
        let mut manager = DraftSessionManager::new();
        let config = DraftConfig {
            kind: DraftKind::Sealed,
            source: DraftSource::single_set("ARN"),
            set_code: "ARN".into(),
            pod_size: 2,
            pack_count: 6,
            ..test_config()
        };
        let (code, host, _) = manager.create_draft(config, "Host".into());
        let (guest, _, _) = manager.join_draft(&code, "Guest".into(), None).unwrap();
        manager
            .apply_system_action(&code, DraftAction::StartDraft, Some(&HistoricalSealedPacks))
            .unwrap();
        let mut snapshot = manager.sessions[&code].to_persisted();
        let host_pool = &mut snapshot.session.pools[0];
        let bird = host_pool[1].clone();
        assert_eq!(bird.name, ANTE);
        assert_eq!(bird.printing, Some(CardPrinting::owner("arn", "66")));
        for (index, (name, printing)) in [0, 2, 3].into_iter().zip([
            (EXCLUDED, CardPrinting::owner("arn", "33")),
            (GYRUDA, foil.clone()),
            (GYRUDA, nonfoil.clone()),
        ]) {
            let copy = &mut host_pool[index];
            *copy = exact_fixture_copy(&copy.instance_id, name, Some(printing));
        }
        let designated_id = host_pool[2].instance_id.clone();
        let mut manager = DraftSessionManager::new().with_card_db(db.clone());
        manager.restore_persisted_session(snapshot).unwrap();
        for (seat, token) in [&host, &guest].into_iter().enumerate() {
            let action = DraftAction::SubmitDeck {
                seat: 1 - seat as u8,
                main_deck: vec!["Forest".into(); 40],
                commanders: vec![],
                companion: (seat == 0).then(|| GYRUDA.into()),
                copy_selection: Some(vec![None; 40]),
                printings: vec![],
            };
            crate::draft_action_payload_guard::guard_draft_action_payload(&action).unwrap();
            manager
                .handle_draft_action(&code, token, action, None)
                .unwrap();
        }
        let submission = &manager.sessions[&code].session.submitted_decks[&PlayerId(0)];
        let partition = submission.accepted_copy_partition.as_ref().unwrap();
        assert_eq!(partition.sideboard[0].name, EXCLUDED);
        let accepted_bird = &partition.sideboard[1];
        assert_eq!(accepted_bird.instance_id, bird.instance_id);
        assert_eq!(accepted_bird.name, bird.name);
        assert_eq!(accepted_bird.printing, bird.printing);
        assert_eq!(partition.companion_index, Some(2));
        assert_eq!(partition.sideboard[2].instance_id, designated_id);
        let receipt = submission.clone();

        manager.ensure_pairings_generated(&code).unwrap();
        assert_eq!(manager.sessions[&code].session.pairings.len(), 1);
        let mut games = SessionManager::new();
        let spawns = manager
            .spawn_match_games_for_round(&code, &mut games, &db, &combos, 1, &mut test_mint())
            .unwrap();
        assert_eq!(spawns.len(), 1, "the accepted pairing must materialize");
        assert_eq!(
            manager.sessions[&code].session.submitted_decks[&PlayerId(0)],
            receipt
        );
        let spawn = &spawns[0];
        let game = games.try_session(&spawn.game_code).unwrap();
        assert!(game.game_started);
        let mut runner = GameRunner::from_state(game.state.clone());
        let mut mapped = [&spawn.player_a, &spawn.player_b];
        mapped.sort_by_key(|player| player.draft_seat);
        assert_eq!(mapped.map(|player| player.draft_seat), [0, 1]);
        let [owner, opponent] = mapped.map(|player| player.game_player);
        for player in [owner, opponent] {
            assert_eq!(
                runner
                    .state()
                    .objects
                    .values()
                    .filter(|card| card.owner == player && card.name == "Forest")
                    .count(),
                40
            );
        }

        let WaitingFor::ChooseStartingPlayer {
            player: chooser, ..
        } = runner.state().waiting_for
        else {
            panic!("expected starting-player contest");
        };
        let result = apply(
            runner.state_mut(),
            chooser,
            GameAction::ChooseStartingPlayer { player: owner },
        )
        .unwrap();
        let WaitingFor::CompanionReveal {
            player,
            eligible_companions,
        } = result.waiting_for
        else {
            panic!("expected companion reveal");
        };
        assert_eq!(player, owner);
        // CR 702.139a: An eligible starting deck permits the pregame reveal.
        let choice = eligible_companions
            .into_iter()
            .find(|choice| {
                choice.name == GYRUDA && choice.source == CompanionChoiceSource::Dedicated
            })
            .expect("the dedicated Gyruda is offered");
        let result = apply(
            runner.state_mut(),
            owner,
            GameAction::DeclareCompanion {
                choice: CompanionDeclaration::Reveal(choice),
            },
        )
        .unwrap();
        assert!(matches!(
            result.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        for player in [owner, opponent] {
            apply(
                runner.state_mut(),
                player,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            )
            .unwrap();
        }
        runner.advance_to_phase(Phase::PreCombatMain);
        let assert_priority = |runner: &GameRunner| {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == owner)
            );
            assert!(runner.state().stack.is_empty());
        };
        assert_priority(&runner);
        for _ in 0..3 {
            runner.state_mut().players[usize::from(owner.0)]
                .mana_pool
                .add(ManaUnit::new(ManaType::White, ObjectId(999), false, vec![]));
        }
        apply(runner.state_mut(), owner, GameAction::CompanionToHand).unwrap();
        assert_priority(&runner);
        let card = runner
            .state()
            .objects
            .values()
            .find(|card| card.owner == owner && card.zone == Zone::Hand && card.name == GYRUDA)
            // CR 702.139a: The special action puts the revealed card into hand.
            .expect("the purchased Gyruda is in hand");
        let purchased = card.printing.get();
        let purchased = purchased.as_deref().unwrap();
        assert_eq!(purchased.set_code, "iko");
        assert_eq!(purchased.collector_number, "221");
        assert_eq!(
            serde_json::to_value(purchased).unwrap()["resolved_finish"],
            serde_json::to_value(standard_foil).unwrap()
        );

        let pool = runner
            .state()
            .deck_pools
            .iter()
            .find(|pool| pool.player == owner)
            .unwrap();
        let playable_bird = pool
            .registered_sideboard
            .iter()
            .chain(pool.current_sideboard.iter())
            .any(|entry| entry.card.name == ANTE);
        assert!(pool
            .current_sideboard
            .iter()
            .any(|entry| entry.card.name == GYRUDA));
        let residual = pool
            .registered_sideboard
            .iter()
            .find(|entry| entry.card.name == GYRUDA)
            .unwrap();
        assert_eq!(residual.count, 1);
        let printings = pool.printings.get();
        let residual_printing =
            printings
                .as_deref()
                .unwrap()
                .printing_of(DeckSection::Sideboard, &residual.card, 0);
        assert_eq!(residual_printing, Some(&nonfoil));

        // Native Sealed starts a Bo1. Use its launched pools in the engine's Bo3
        // transition to inspect the between-games editor.
        assert_eq!(runner.state().match_config.match_type, MatchType::Bo1);
        runner.state_mut().match_config.match_type = MatchType::Bo3;
        let result = apply(
            runner.state_mut(),
            opponent,
            GameAction::Concede {
                player_id: opponent,
            },
        )
        .unwrap();
        let WaitingFor::BetweenGamesSideboard { player: editor, .. } = result.waiting_for else {
            panic!("expected the between-games sideboard editor");
        };
        if editor != owner {
            let submission = engine::ai_support::legal_actions(runner.state())
                .into_iter()
                .find(|action| matches!(action, GameAction::SubmitSideboard { .. }))
                .expect("the opponent can keep the published partition");
            let result = apply(runner.state_mut(), editor, submission).unwrap();
            assert!(
                matches!(result.waiting_for, WaitingFor::BetweenGamesSideboard { player, .. } if player == owner)
            );
        }
        let editable = runner
            .state()
            .deck_pools
            .iter()
            .find(|pool| pool.player == owner)
            .unwrap();
        assert!(editable
            .current_sideboard
            .iter()
            .any(|entry| entry.card.name == GYRUDA));
        // CR 407.3: No-ante games exclude ante cards from the playable and editable sideboards.
        assert_eq!(
            (
                playable_bird,
                editable
                    .current_sideboard
                    .iter()
                    .any(|entry| entry.card.name == ANTE)
            ),
            (false, false),
            "Jeweled Bird in playable or editable sideboard"
        );

        let mut invalid = receipt.clone();
        invalid.main_deck[0] = EXCLUDED.into();
        let partition = invalid.accepted_copy_partition.as_mut().unwrap();
        partition.main_slots[0] = Some(partition.sideboard.remove(0));
        partition.companion_index = Some(1);
        assert!(
            deck_payload_from_submission(&db, &combos, &invalid, &FormatConfig::limited())
                .err()
                .unwrap()
                .contains("main:Stone-Throwing Devils")
        );

        let mut invalid = receipt.clone();
        invalid.companion = Some(EXCLUDED.into());
        invalid
            .accepted_copy_partition
            .as_mut()
            .unwrap()
            .companion_index = Some(0);
        assert!(
            deck_payload_from_submission(&db, &combos, &invalid, &FormatConfig::limited())
                .err()
                .unwrap()
                .contains("Excluded card designated as companion")
        );

        let mut invalid = receipt.clone();
        let unknown = &mut invalid.accepted_copy_partition.as_mut().unwrap().sideboard[0];
        unknown.name = "Llanowar Visionary".into();
        unknown.printing = Some(CardPrinting::owner("m21", "193"));
        assert!(
            deck_payload_from_submission(&db, &combos, &invalid, &FormatConfig::limited())
                .err()
                .unwrap()
                .contains("sideboard:Llanowar Visionary")
        );

        let mut invalid = receipt;
        let partition = invalid.accepted_copy_partition.as_mut().unwrap();
        partition.companion_index = Some(partition.sideboard.len());
        assert!(
            deck_payload_from_submission(&db, &combos, &invalid, &FormatConfig::limited())
                .err()
                .unwrap()
                .contains("outside the sideboard")
        );
    }

    #[test]
    fn native_exact_selection_bounds_and_authority() {
        use crate::draft_action_payload_guard::guard_draft_action_payload;
        use crate::protocol::ClientMessage;
        use draft_core::types::{MAX_DECK_COPY_SELECTION, MAX_DRAFT_ID_BYTES};
        use serde_json::json;

        let (mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let mut mgr = mgr.with_card_db(exact_fixture_database());
        let pools = &mut mgr.sessions.get_mut(&code).unwrap().session.pools;
        let own = "é".repeat(MAX_DRAFT_ID_BYTES / 2);
        pools[0] = vec![
            exact_fixture_copy(&own, CORPSE, None),
            exact_fixture_copy("lion", "Savannah Lions", None),
            exact_fixture_copy("gyruda", GYRUDA, None),
        ];
        pools[1] = vec![exact_fixture_copy("foreign", CORPSE, None)];
        let frame = |action: &DraftAction| {
            json!({"type":"DraftAction","data":{"draft_code":code,"request_id":1,"action":action}})
                .to_string()
        };
        let submit = |name: &str, id: &str, companion: Option<&str>| {
            let mut main_deck = vec!["Forest".into(); 40];
            main_deck[0] = name.into();
            let mut slots = vec![None; 40];
            slots[0] = Some(id.into());
            DraftAction::SubmitDeck {
                seat: 1,
                main_deck,
                commanders: vec![],
                companion: companion.map(str::to_owned),
                copy_selection: Some(slots),
                printings: vec![],
            }
        };
        let ClientMessage::DraftAction { action, .. } =
            serde_json::from_str(&frame(&submit(CORPSE, &own, None))).unwrap()
        else {
            unreachable!()
        };
        guard_draft_action_payload(&action).unwrap();
        mgr.handle_draft_action(&code, &tokens[0], action, None)
            .unwrap();
        let before = mgr.sessions[&code].session.clone();
        let accepted = &before.submitted_decks[&PlayerId(0)];
        let partition = accepted.accepted_copy_partition.as_ref().unwrap();
        assert_eq!(accepted.seat, 0);
        assert_eq!(partition.main_slots[0].as_ref().unwrap().instance_id, own);
        assert!(partition.main_slots[1..].iter().all(Option::is_none));
        assert!(!before.submitted_decks.contains_key(&PlayerId(1)));

        for (action, reason) in [
            (submit(CORPSE, "foreign", None), "seat's pool"),
            (submit(CORPSE, "missing", None), "seat's pool"),
            (submit("Savannah Lions", "lion", Some(GYRUDA)), "companion"),
        ] {
            guard_draft_action_payload(&action).unwrap();
            let error = mgr
                .handle_draft_action(&code, &tokens[0], action, None)
                .unwrap_err();
            assert!(error.to_lowercase().contains(reason), "{error}");
            assert_eq!(mgr.sessions[&code].session, before);
        }

        for (slots, reason) in [
            (vec![None; MAX_DECK_COPY_SELECTION + 1], "slot limit"),
            (vec![Some(format!("{own}x"))], "invalid card ID"),
            (vec![Some("bad\n".into())], "invalid card ID"),
        ] {
            let mut typed = submit(CORPSE, &own, None);
            let DraftAction::SubmitDeck { copy_selection, .. } = &mut typed else {
                unreachable!()
            };
            *copy_selection = Some(slots);
            assert!(guard_draft_action_payload(&typed)
                .unwrap_err()
                .contains(reason));
            assert!(serde_json::from_str::<ClientMessage>(&frame(&typed))
                .unwrap_err()
                .to_string()
                .contains(reason));
            assert!(mgr
                .handle_draft_action(&code, &tokens[0], typed, None)
                .unwrap_err()
                .contains(reason));
            assert_eq!(mgr.sessions[&code].session, before);
        }
    }

    #[test]
    fn submitted_printings_rejected_ingress_preserves_prior_owner_data() {
        use engine::types::card_printing::{MAX_DECK_PRINTING_ENTRIES, MAX_PRINTING_SET_CODE_LEN};
        let (mut mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let valid = serde_json::json!([printing_row("Plains", "lea", 1)]);
        submit_printing_frame(
            &mut mgr,
            &code,
            &tokens[0],
            vec!["Plains".into(); 40],
            Some(valid),
        )
        .unwrap();
        let before = mgr.sessions[&code].session.submitted_decks.clone();
        let mut oversized = printing_row("Plains", "lea", 1);
        oversized["printing"]["set_code"] =
            serde_json::json!("x".repeat(MAX_PRINTING_SET_CODE_LEN + 1));
        for rejected in [
            serde_json::json!([oversized]),
            serde_json::json!(vec![serde_json::Value::Null; MAX_DECK_PRINTING_ENTRIES + 1]),
        ] {
            assert!(
                submit_printing_frame(
                    &mut mgr,
                    &code,
                    &tokens[0],
                    vec!["Island".into(); 40],
                    Some(rejected)
                )
                .is_err(),
                "abusive printing frame must be refused"
            );
            assert_eq!(mgr.sessions[&code].session.submitted_decks, before);
        }
        let rows = serde_json::json!([null, printing_row("Island", "leb", 1), {}]);
        submit_printing_frame(
            &mut mgr,
            &code,
            &tokens[0],
            vec!["Island".into(); 40],
            Some(rows),
        )
        .unwrap();
        let stored = &mgr.sessions[&code].session.submitted_decks[&PlayerId(0)];
        assert_eq!(stored.main_deck, vec!["Island"; 40]);
        assert_eq!(
            serde_json::to_value(&stored.printings).unwrap(),
            serde_json::json!([printing_row("Island", "leb", 1)])
        );
    }

    #[test]
    fn submitted_printings_persist_reconnect_and_remain_private() {
        let (mut mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let owner_a = serde_json::json!([printing_row("Plains", "secret-a", 1)]);
        let owner_b = serde_json::json!([printing_row("Plains", "secret-b", 2)]);
        for (token, rows) in [(&tokens[0], &owner_a), (&tokens[1], &owner_b)] {
            submit_printing_frame(
                &mut mgr,
                &code,
                token,
                vec!["Plains".into(); 40],
                Some(rows.clone()),
            )
            .unwrap();
        }
        let persisted = serde_json::to_string(&mgr.sessions[&code].to_persisted()).unwrap();
        let mut restored = DraftSessionManager::new();
        restored
            .restore_persisted_session(serde_json::from_str(&persisted).unwrap())
            .unwrap();
        for (seat, rows) in [(0, &owner_a), (1, &owner_b)] {
            let stored = &restored.sessions[&code].session.submitted_decks[&PlayerId(seat)];
            assert_eq!(
                serde_json::to_value(&stored.printings).unwrap(),
                *rows,
                "persisted owner data is isolated by authenticated seat"
            );
        }
        let reconnect = restored
            .handle_reconnect(&code, &tokens[1], std::time::Instant::now())
            .unwrap();
        assert!(reconnect.seats[0].has_submitted_deck);
        assert!(reconnect.seats[1].has_submitted_deck);
        assert!(reconnect.seats[1].connected);
        let core = &restored.sessions[&code].session;
        let views = [
            serde_json::to_string(&reconnect).unwrap(),
            serde_json::to_string(&restored.sessions[&code].view_for_seat(2)).unwrap(),
            serde_json::to_string(&draft_core::view::filter_for_spectator(
                core,
                SpectatorVisibility::Public,
            ))
            .unwrap(),
        ];
        for view in views {
            assert!(
                !view.contains("secret-a"),
                "other seat's sidecar must not leak into views"
            );
            assert!(
                !view.contains("secret-b"),
                "own submission is not a public carrier either"
            );
            assert!(!view.contains("\"printings\""));
        }
        submit_printing_frame(
            &mut restored,
            &code,
            &tokens[1],
            vec!["Island".into(); 40],
            None,
        )
        .unwrap();
        assert!(
            restored.sessions[&code].session.submitted_decks[&PlayerId(1)]
                .printings
                .is_empty(),
            "name-only resubmission clears persisted owner art"
        );
        assert_eq!(
            serde_json::to_value(
                &restored.sessions[&code].session.submitted_decks[&PlayerId(0)].printings
            )
            .unwrap(),
            owner_a
        );
        restored
            .apply_system_action(
                &code,
                DraftAction::ReplaceSeatWithBot {
                    seat: 0,
                    name: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(
            serde_json::to_value(
                &restored.sessions[&code].session.submitted_decks[&PlayerId(0)].printings
            )
            .unwrap(),
            owner_a,
            "bot takeover does not replace an accepted human deck"
        );
    }

    fn printing_database() -> std::sync::Arc<CardDatabase> {
        let cards: serde_json::Map<String, serde_json::Value> = [
            "Plains", "Island", "Forest", "Mountain",
        ]
        .into_iter()
        .map(|name| {
            (
                name.to_lowercase(),
                serde_json::json!({
                    "name":name,
                    "mana_cost":{"type":"Cost","shards":[],"generic":0},
                    "card_type":{"supertypes":["Basic"],"core_types":["Land"],"subtypes":[name]},
                    "power":null,"toughness":null,"loyalty":null,"defense":null,
                    "oracle_text":null,"non_ability_text":null,"flavor_name":null,
                    "keywords":[],"abilities":[],"triggers":[],"static_abilities":[],
                    "replacements":[],"color_override":null,"color_identity":[],
                    "scryfall_oracle_id":format!("oracle-{name}")
                }),
            )
        })
        .collect();
        std::sync::Arc::new(
            CardDatabase::from_json_str(&serde_json::Value::Object(cards).to_string()).unwrap(),
        )
    }

    /// The spawned game and mapped player for draft seat 0 in this round.
    fn seat_zero_game(
        mgr: &mut DraftSessionManager,
        code: &str,
        db: &std::sync::Arc<CardDatabase>,
        round: u8,
    ) -> (engine::types::game_state::GameState, PlayerId) {
        let mut games = SessionManager::new();
        let spawns = mgr
            .spawn_match_games_for_round(
                code,
                &mut games,
                db,
                &ComboTable::default(),
                round,
                &mut test_mint(),
            )
            .unwrap();
        let (spawn, player) = spawns
            .iter()
            .find_map(|spawn| {
                [&spawn.player_a, &spawn.player_b]
                    .into_iter()
                    .find(|player| player.draft_seat == 0)
                    .map(|player| (spawn, player))
            })
            .expect("seat 0 is paired this round");
        let game = games.try_session(&spawn.game_code).unwrap();
        (game.state.clone(), player.game_player)
    }

    #[test]
    fn casual_between_rounds_exact_revision_preserves_resolved_face_order() {
        use engine::types::card_printing::{deck_face_identity, DeckSection};

        const BLOOD_CRYPT: &str = "Blood Crypt";
        const REVERSIBLE: &str = "Blood Crypt // Blood Crypt";
        let db = std::sync::Arc::new(
            CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap(),
        );
        assert_eq!(
            deck_face_identity(db.get_face_by_name(BLOOD_CRYPT).unwrap()),
            deck_face_identity(db.get_face_by_name(REVERSIBLE).unwrap())
        );
        let printings = [
            exact_fixture_printing("ecl", "262", STANDARD_FOIL),
            exact_fixture_printing("ecl", "349", STANDARD_FOIL),
            exact_fixture_printing("ecl", "262", CardFinish::Nonfoil),
        ];
        let copies: Vec<_> = [BLOOD_CRYPT, REVERSIBLE, BLOOD_CRYPT]
            .into_iter()
            .zip(&printings)
            .cycle()
            .take(6)
            .enumerate()
            .map(|(index, (name, printing))| {
                exact_fixture_copy(&index.to_string(), name, Some(printing.clone()))
            })
            .collect();

        let (mgr, code, tokens) = printing_pod(DraftKind::Premier);
        let mut mgr = mgr.with_card_db(db.clone());
        let core = &mut mgr.sessions.get_mut(&code).unwrap().session;
        core.config.pod_policy = PodPolicy::Casual;
        core.pools.iter_mut().for_each(Vec::clear);
        core.pools[0] = copies.clone();

        let submit = |mgr: &mut DraftSessionManager,
                      selected: &[draft_core::types::DraftCardInstance]| {
            let mut main_deck = vec!["Forest".into(); 40];
            let mut slots = vec![None; 40];
            for (index, card) in selected.iter().enumerate() {
                main_deck[index] = card.name.clone();
                slots[index] = Some(card.instance_id.clone());
            }
            mgr.handle_draft_action(
                &code,
                &tokens[0],
                DraftAction::SubmitDeck {
                    seat: 0,
                    main_deck,
                    commanders: vec![],
                    companion: None,
                    copy_selection: Some(slots),
                    printings: vec![],
                },
                None,
            )
            .unwrap();
        };
        submit(&mut mgr, &copies[..1]);
        for token in &tokens[1..] {
            submit_printing_frame(&mut mgr, &code, token, vec!["Forest".into(); 40], None).unwrap();
        }
        mgr.ensure_pairings_generated(&code).unwrap();

        let loaded_crypts = |state: &engine::types::game_state::GameState, owner| {
            state
                .objects
                .values()
                .filter(|object| object.owner == owner && object.name == BLOOD_CRYPT)
                .map(|object| object.printing.get().as_deref().cloned().unwrap())
                .collect::<Vec<_>>()
        };
        let (round_one, owner) = seat_zero_game(&mut mgr, &code, &db, 1);
        assert_eq!(loaded_crypts(&round_one, owner), printings[..1]);

        let pairings = mgr.sessions[&code].session.pairings.clone();
        for pairing in pairings {
            mgr.apply_system_action(
                &code,
                DraftAction::ReportMatchResult {
                    match_id: pairing.match_id,
                    winner_seat: Some(pairing.players[0].0),
                },
                None,
            )
            .unwrap();
        }
        assert_eq!(
            mgr.sessions[&code].session.status,
            DraftStatus::RoundComplete
        );

        submit(&mut mgr, &copies[3..]);
        let core = &mgr.sessions[&code].session;
        assert_eq!(core.status, DraftStatus::RoundComplete);
        let accepted = core.submitted_decks[&PlayerId(0)]
            .accepted_copy_partition
            .as_ref()
            .unwrap();
        assert_eq!(
            accepted
                .sideboard
                .iter()
                .map(|card| card.instance_id.as_str())
                .collect::<Vec<_>>(),
            ["0", "1", "2"]
        );
        mgr.handle_draft_action(&code, &tokens[0], DraftAction::AdvanceRound, None)
            .unwrap();
        mgr.ensure_pairings_generated(&code).unwrap();

        let (round_two, owner) = seat_zero_game(&mut mgr, &code, &db, 2);
        let pool = round_two
            .deck_pools
            .iter()
            .find(|pool| pool.player == owner)
            .unwrap();
        assert_wish_printing_order(
            &db,
            pool,
            BLOOD_CRYPT,
            &printings,
            &[STANDARD_FOIL, STANDARD_FOIL, CardFinish::Nonfoil],
        );
        let loaded = loaded_crypts(&round_two, owner);
        assert_eq!(loaded.len(), printings.len());
        for printing in &printings {
            assert!(
                loaded.contains(printing),
                "missing main-deck stamp {printing:?}"
            );
        }

        // The loader shuffles physical placement. Read submission order at
        // the resolved positions that feed that shuffle.
        let submission = &mgr.sessions[&code].session.submitted_decks[&PlayerId(0)];
        let payload = deck_payload_from_submission(
            &db,
            &ComboTable::default(),
            submission,
            &FormatConfig::limited(),
        )
        .unwrap();
        let main_ordinals: Vec<_> = payload
            .printing_entry_names
            .iter()
            .filter(|binding| {
                binding.section == DeckSection::MainDeck && binding.name == BLOOD_CRYPT
            })
            .flat_map(|binding| binding.row_positions.as_ref().unwrap())
            .map(|position| &payload.printings[position.unwrap()].printing)
            .collect();
        assert_eq!(main_ordinals, printings.iter().collect::<Vec<_>>());
    }

    fn assert_wish_printing_order(
        db: &CardDatabase,
        pool: &engine::types::game_state::PlayerDeckPool,
        name: &str,
        expected: &[CardPrinting],
        finishes: &[CardFinish],
    ) {
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::actions::{GameAction, OutsideGameSelection};
        use engine::types::game_state::{OutsideGameChoiceSource, WaitingFor};
        use engine::types::identifiers::ObjectId;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;
        use engine::types::zones::Zone;

        let owner = PlayerId(0);
        let mut scenario =
            GameScenario::new_with_format(engine::types::format::FormatConfig::limited(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            owner,
            (0..expected.len() * 2)
                .map(|_| ManaUnit::new(ManaType::Green, ObjectId(999), false, vec![]))
                .collect(),
        );
        let wishes: Vec<_> = expected
            .iter()
            .map(|_| scenario.add_real_card(owner, "Living Wish", Zone::Hand, db))
            .collect();
        let mut runner = scenario.build();
        let mut registered = pool.clone();
        registered.player = owner;
        runner.state_mut().deck_pools = vec![registered];
        for (index, (wish, printing)) in wishes.into_iter().zip(expected).enumerate() {
            runner.cast(wish).resolve();
            let WaitingFor::OutsideGameChoice {
                player,
                source_id,
                destination,
                choices,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "Living Wish must reach the sideboard choice: {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(
                (*player, *source_id, *destination),
                (owner, wish, Zone::Hand)
            );
            // CR 100.4b + CR 400.11a + CR 400.11b: Living Wish brings a sideboard land into hand.
            let entry = choices.iter().find(|choice| choice.name == name).unwrap();
            let OutsideGameChoiceSource::Sideboard {
                sideboard_index, ..
            } = entry.source
            else {
                panic!("{name} must be offered from the sideboard");
            };
            let first_new_id = runner.state().next_object_id;
            runner
                .act(GameAction::ChooseOutsideGameCards {
                    selections: vec![OutsideGameSelection::Sideboard { sideboard_index }],
                })
                .unwrap();
            let state = runner.state();
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == owner)
            );
            assert!(state.stack.is_empty());
            assert_eq!(state.objects[&wish].zone, Zone::Exile);
            let fetched = &state.objects[&ObjectId(first_new_id)];
            assert_eq!(
                (fetched.owner, fetched.zone, fetched.name.as_str()),
                (owner, Zone::Hand, name)
            );
            assert_fixture_finish(
                fetched.printing.get().as_deref().expect("Wish stamp"),
                finishes[index],
            );
            assert_eq!(
                fetched.printing.get().as_deref(),
                Some(printing),
                "Wish copy {index}"
            );
        }
    }

    #[test]
    fn submitted_printings_reach_actual_draft_and_sealed_pairing_objects() {
        use engine::types::card_printing::CardPrinting;
        let db = printing_database();
        for kind in [DraftKind::Premier, DraftKind::Sealed] {
            let (mut mgr, code, tokens) = printing_pod(kind);
            let mut hostile = vec![
                printing_row("Island", "opponent-only", 1),
                printing_row("Mountain", "pool-only", 1),
                printing_row("Unresolvable", "missing", 1),
                printing_row("Plains", "", 1),
                printing_row("Plains", "bad\n", 1),
                printing_row("Plains", "zero", 0),
            ];
            for section in ["sideboard", "commander", "unknown"] {
                let mut row = printing_row("Plains", "wrong-section", 1);
                row["section"] = serde_json::json!(section);
                hostile.push(row);
            }
            let mut etched = printing_row("Plains", "m21", 1);
            etched["printing"]["collector_number"] = serde_json::json!("260");
            etched["printing"]["finish"] = serde_json::json!("etched");
            hostile.insert(0, etched);
            hostile.extend([
                printing_row("Plains", "owner-b", u32::MAX),
                printing_row("Plains", "exhausted", 1),
            ]);
            // Pool membership cannot give an annotation a submitted-deck budget.
            mgr.sessions.get_mut(&code).unwrap().session.pools[0][0].name = "Mountain".into();
            for (seat, token) in tokens.iter().enumerate().take(7) {
                let mut main = vec!["Plains".into(); 2];
                main.extend(vec![
                    if seat == 1 {
                        "Island".into()
                    } else {
                        "Forest".into()
                    };
                    38
                ]);
                let rows = match seat {
                    0 => Some(serde_json::json!(hostile)),
                    1 => Some(serde_json::json!([printing_row("Plains", "owner-c", 1)])),
                    _ => None,
                };
                submit_printing_frame(&mut mgr, &code, token, main, rows).unwrap();
            }
            // The trusted server seam supplies an empty sidecar; no bot generator is invented.
            mgr.apply_system_action(
                &code,
                DraftAction::SubmitDeck {
                    seat: 7,
                    main_deck: vec!["Plains".into(); 40],
                    commanders: vec![],
                    companion: None,
                    copy_selection: None,
                    printings: vec![],
                },
                None,
            )
            .unwrap();
            assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Pairing);
            let submitted = &mgr.sessions[&code].session.submitted_decks[&PlayerId(0)];
            assert_eq!(
                submitted.printings[0].printing,
                CardPrinting::owner("m21", "260"),
                "fresh draft submission stores the art pair without the injected finish"
            );
            let persisted = serde_json::to_string(&mgr.sessions[&code].to_persisted()).unwrap();
            let mut restored = DraftSessionManager::new();
            restored
                .restore_persisted_session(serde_json::from_str(&persisted).unwrap())
                .unwrap();
            restored
                .handle_reconnect(&code, &tokens[0], std::time::Instant::now())
                .unwrap();
            restored.ensure_pairings_generated(&code).unwrap();
            let core = &mut restored.sessions.get_mut(&code).unwrap().session;
            assert_eq!(core.pairings.len(), 4);
            // Valid first-round fixture, with the annotated pod seats explicitly reversed.
            for (pairing, players) in core
                .pairings
                .iter_mut()
                .zip([[1, 0], [3, 2], [5, 4], [7, 6]])
            {
                pairing.players = players.map(PlayerId);
            }
            let mut games = SessionManager::new();
            let spawns = restored
                .spawn_match_games_for_round(
                    &code,
                    &mut games,
                    &db,
                    &ComboTable::default(),
                    1,
                    &mut test_mint(),
                )
                .unwrap();
            assert_eq!(spawns.len(), 4, "every complete pairing starts a real game");
            for spawn in spawns {
                let game = games.try_session(&spawn.game_code).unwrap();
                assert!(game.game_started);
                for player in [&spawn.player_a, &spawn.player_b] {
                    let objects: Vec<_> = game
                        .state
                        .objects
                        .values()
                        .filter(|object| object.owner == player.game_player)
                        .collect();
                    assert_eq!(objects.len(), 40, "submitted card counts are unchanged");
                    let mut actual: Vec<_> =
                        objects
                            .iter()
                            .filter_map(|object| {
                                assert_eq!(object.printing.get(), object.base_printing.get(),
                            "both physical-object printing fields carry the same owner choice");
                                object
                                    .printing
                                    .get()
                                    .as_deref()
                                    .map(|printing| (object.name.clone(), printing.clone()))
                            })
                            .collect();
                    actual.sort_by(|left, right| left.1.set_code.cmp(&right.1.set_code));
                    let pairs: &[(&str, &str)] = match player.draft_seat {
                        0 => &[("m21", "260"), ("owner-b", "001")],
                        1 => &[("owner-c", "001")],
                        _ => &[],
                    };
                    let expected: Vec<_> = pairs
                        .iter()
                        .map(|(set, number)| {
                            ("Plains".to_string(), CardPrinting::owner(*set, *number))
                        })
                        .collect();
                    assert_eq!(actual, expected,
                        "pairing objects retain the authenticated owner's exact printing budget: pod seat {}",
                        player.draft_seat);
                    let plains = objects
                        .iter()
                        .filter(|object| object.name == "Plains")
                        .count();
                    assert_eq!(plains, if player.draft_seat == 7 { 40 } else { 2 });
                }
            }
        }
    }

    #[test]
    fn native_exact_pairings_load_canonical_copies_and_owner_art() {
        for kind in [DraftKind::Premier, DraftKind::Sealed] {
            check_native_exact_pairing(kind, None);
        }
    }

    #[test]
    fn native_bot_exact_row_loads_selected_twin_and_tranquil_cove() {
        for finish in [STANDARD_FOIL, CardFinish::Nonfoil] {
            check_native_exact_pairing(DraftKind::Premier, Some(finish));
        }
    }

    fn check_native_exact_pairing(kind: DraftKind, bot_finish: Option<CardFinish>) {
        use engine::types::actions::GameAction;
        use engine::types::card_printing::{DeckPrinting, DeckSection};
        use engine::types::game_state::{CompanionChoiceSource, WaitingFor};

        let db = exact_fixture_database();
        let (mgr, code, tokens) = printing_pod(kind);
        let mut mgr = mgr.with_card_db(db.clone());
        let seat = if bot_finish.is_some() { 7 } else { 0 };
        if bot_finish.is_some() {
            mgr.apply_system_action(
                &code,
                DraftAction::ReplaceSeatWithBot { seat, name: None },
                None,
            )
            .unwrap();
        }
        let finish = bot_finish.unwrap_or(STANDARD_FOIL);
        let other_finish = if finish == STANDARD_FOIL {
            CardFinish::Nonfoil
        } else {
            STANDARD_FOIL
        };
        let selected = exact_fixture_printing("isd", "126", finish);
        let residual = exact_fixture_printing("isd", "126", other_finish);
        let otj = exact_fixture_printing("otj", "276", STANDARD_FOIL);
        let m21 = CardPrinting::owner("m21", "274");
        let cove = exact_fixture_printing("ktk", "246", STANDARD_FOIL);
        let gyruda = exact_fixture_printing("iko", "221", STANDARD_FOIL);
        let ordinary_gyruda = exact_fixture_printing("iko", "221", CardFinish::Nonfoil);
        let second_name = if bot_finish.is_some() {
            "Tranquil Cove"
        } else {
            "Forest"
        };
        let second_print = if bot_finish.is_some() { &cove } else { &otj };

        let core = &mut mgr.sessions.get_mut(&code).unwrap().session;
        core.pools.iter_mut().for_each(Vec::clear);
        core.pools[seat as usize] = vec![
            exact_fixture_copy("other-twin", CORPSE, Some(residual.clone())),
            exact_fixture_copy("selected", CORPSE, Some(selected.clone())),
            exact_fixture_copy("second", second_name, Some(second_print.clone())),
        ];
        if bot_finish.is_none() {
            core.pools[seat as usize].extend([
                exact_fixture_copy("designated", GYRUDA, Some(gyruda.clone())),
                exact_fixture_copy("other-gyruda", GYRUDA, Some(ordinary_gyruda.clone())),
            ]);
        }
        // Submit seat 7 first so the bot row is present when the last human closes deckbuilding.
        for (index, token) in tokens.iter().enumerate().rev() {
            let index = index as u8;
            let mut main_deck = vec!["Forest".into(); 40];
            let mut slots = vec![None; 40];
            if index == seat {
                main_deck[0] = CORPSE.into();
                main_deck[1] = second_name.into();
                slots[0] = Some("selected".into());
                slots[1] = Some("second".into());
            }
            let action = DraftAction::SubmitDeck {
                seat: if index == 7 && bot_finish.is_some() {
                    7
                } else {
                    6
                },
                main_deck,
                commanders: vec![],
                companion: (index == seat && bot_finish.is_none()).then(|| GYRUDA.into()),
                copy_selection: (index == seat || index == 1).then_some(slots),
                printings: vec![DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: "Forest".into(),
                    count: 40,
                    printing: m21.clone(),
                }],
            };
            if index == 7 && bot_finish.is_some() {
                mgr.apply_system_action(&code, action, None).unwrap();
            } else {
                crate::draft_action_payload_guard::guard_draft_action_payload(&action).unwrap();
                mgr.handle_draft_action(&code, token, action, None).unwrap();
            }
        }
        let row = &mgr.sessions[&code].session.submitted_decks[&PlayerId(seat)];
        let partition = row.accepted_copy_partition.as_ref().unwrap();
        assert_eq!(
            partition.main_slots[0].as_ref().unwrap().instance_id,
            "selected"
        );
        assert_eq!(
            partition.main_slots[1].as_ref().unwrap().instance_id,
            "second"
        );
        if bot_finish.is_none() {
            assert_eq!(row.companion.as_deref(), Some(GYRUDA));
            assert_eq!(
                partition.sideboard[partition.companion_index.unwrap()].instance_id,
                "designated"
            );
        }
        mgr.ensure_pairings_generated(&code).unwrap();
        let mut games = SessionManager::new();
        let spawns = mgr
            .spawn_match_games_for_round(
                &code,
                &mut games,
                &db,
                &ComboTable::default(),
                1,
                &mut test_mint(),
            )
            .unwrap();
        if bot_finish.is_some() {
            // A native bot seat plays no game: only the pairings holding no
            // bot seat spawn, and the bot's exact copies stay on its row.
            assert_eq!(spawns.len(), 3);
            assert!(spawns.iter().all(
                |spawn| spawn.player_a.draft_seat != seat && spawn.player_b.draft_seat != seat
            ));
        } else {
            assert_eq!(spawns.len(), 4);
        }
        for spawn in &spawns {
            let mut game = games.try_session(&spawn.game_code).unwrap();
            assert!(game.game_started);
            for player in [&spawn.player_a, &spawn.player_b] {
                let owner = player.game_player;
                if player.draft_seat == seat && bot_finish.is_none() {
                    let WaitingFor::ChooseStartingPlayer {
                        player: chooser, ..
                    } = game.state.waiting_for
                    else {
                        panic!("pairing must reach the starting-player contest");
                    };
                    let result = engine::game::engine::apply(
                        &mut game.state,
                        chooser,
                        GameAction::ChooseStartingPlayer { player: owner },
                    )
                    .unwrap();
                    assert!(
                        matches!(result.waiting_for, WaitingFor::CompanionReveal { player, ref eligible_companions }
                        if player == owner && eligible_companions.iter().any(|choice| choice.name == GYRUDA
                            && choice.source == CompanionChoiceSource::Dedicated))
                    );
                }
                let state = &game.state;
                let objects: Vec<_> = state
                    .objects
                    .values()
                    .filter(|object| object.owner == owner)
                    .collect();
                assert_eq!(objects.len(), 40);
                let main_count = |name: &str, printing: &CardPrinting| {
                    objects
                        .iter()
                        .filter(|object| {
                            object.name == name
                                && object.printing.get().as_deref() == Some(printing)
                        })
                        .count()
                };
                if player.draft_seat != seat {
                    assert_eq!(
                        main_count("Forest", &m21),
                        40,
                        "art for exact all-virtual and legacy rows"
                    );
                    continue;
                }

                assert_eq!(main_count(CORPSE, &selected), 1);
                assert_eq!(main_count(second_name, second_print), 1);
                for (name, finish) in [(CORPSE, finish), (second_name, STANDARD_FOIL)] {
                    let object = objects
                        .iter()
                        .find(|object| {
                            object.name == name
                                && (name != "Forest"
                                    || object.printing.get().as_deref() == Some(second_print))
                        })
                        .expect("selected main-deck object");
                    assert_fixture_finish(
                        object.printing.get().as_deref().expect("main-deck stamp"),
                        finish,
                    );
                }
                assert_eq!(
                    main_count("Forest", &m21),
                    38,
                    "owner art fills residual main slots"
                );
                let pool = state
                    .deck_pools
                    .iter()
                    .find(|pool| pool.player == owner)
                    .unwrap();
                let record = pool.printings.get().as_deref().unwrap();
                let outside =
                    |section, entries: &[engine::game::deck_loading::DeckEntry], name: &str| {
                        let entry = entries
                            .iter()
                            .find(|entry| entry.card.name == name)
                            .unwrap();
                        assert_eq!(entry.count, 1);
                        record.printing_of(section, &entry.card, 0)
                    };
                assert_eq!(
                    outside(DeckSection::Sideboard, &pool.registered_sideboard, CORPSE),
                    Some(&residual)
                );
                if bot_finish.is_none() {
                    assert_eq!(
                        outside(DeckSection::Companion, &pool.current_companion, GYRUDA),
                        Some(&gyruda)
                    );
                    assert_eq!(
                        outside(DeckSection::Sideboard, &pool.registered_sideboard, GYRUDA),
                        Some(&ordinary_gyruda)
                    );
                    let purchased =
                        crate::deck_resolve::purchase_test_companion(state.clone(), owner, GYRUDA);
                    assert_fixture_finish(&purchased, STANDARD_FOIL);
                    assert_eq!(purchased, gyruda);
                } else {
                    assert_wish_printing_order(
                        &db,
                        pool,
                        CORPSE,
                        std::slice::from_ref(&residual),
                        &[other_finish],
                    );
                }
            }
        }
    }

    /// A four-seat Commander pod (CR 903.13a; the 4-player pod is the product
    /// default, and `min_pod_size` 3 is the CR 800.1 floor below it).
    fn commander_test_config() -> DraftConfig {
        let procedure = DraftKind::CommanderDraft.procedure();
        DraftConfig {
            kind: DraftKind::CommanderDraft,
            pod_size: procedure.pod_size,
            pack_count: procedure.packs_per_player,
            min_deck_size: procedure.min_deck_size,
            ..test_config()
        }
    }

    fn start_pod(mgr: &mut DraftSessionManager, config: DraftConfig) -> String {
        let pod_size = config.pod_size;
        let (code, _host_token, _) = mgr.create_draft(config, "Alice".to_string());
        for i in 1..pod_size {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        mgr.apply_system_action(&code, DraftAction::StartDraft, Some(&source))
            .unwrap();
        code
    }

    /// A 2-seat Winston pod. Every seat here is human because `start_pod`
    /// joins human players, not because the engine requires it -- a
    /// shared-stack pod admits bot seats. `server-core` deliberately seats no
    /// Winston bot of its own: `pick_random_for_seat` is the timeout/disconnect
    /// default and stays exactly that.
    fn winston_test_config() -> DraftConfig {
        let procedure = DraftKind::Winston.procedure();
        DraftConfig {
            kind: DraftKind::Winston,
            pod_size: procedure.pod_size,
            pack_count: procedure.packs_per_player,
            min_deck_size: procedure.min_deck_size,
            ..test_config()
        }
    }

    /// V17(a). REACH, asserted AT `draft_seats_needing_auto_pick` — above the
    /// `current_pack` conjunct that used to dominate every arm below it.
    ///
    /// The mutation this catches: leaving the pick-and-pass filter in place.
    /// A Winston session leaves `current_pack` all-`None`, so the unfiltered
    /// function returns an EMPTY sweep and every timeout arm below it is dead.
    #[test]
    fn draft_seats_needing_auto_pick_reaches_the_active_winston_seat() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, winston_test_config());
        let session = &mut mgr.sessions.get_mut(&code).unwrap().session;
        assert_eq!(session.status, DraftStatus::Drafting);
        // The dominating conjunct is genuinely empty here, which is what makes
        // this a measurement and not a coincidence.
        assert!(session.current_pack.iter().all(Option::is_none));
        let active = usize::from(session.shared_stack().unwrap().active_seat);

        assert_eq!(draft_seats_needing_auto_pick(session, 2), vec![active]);

        // Paired positive: a pick-and-pass pod still yields its seats.
        let mut premier_mgr = DraftSessionManager::new();
        let premier_code = start_pod(&mut premier_mgr, test_config());
        let premier = &mut premier_mgr.sessions.get_mut(&premier_code).unwrap().session;
        assert_eq!(
            draft_seats_needing_auto_pick(premier, 8),
            (0..8).collect::<Vec<_>>()
        );
    }

    /// V17(b). The timeout path drives the ACTIVE seat's turn legally, from the
    /// hostile turn-start state where `Take` is refused `PileEmpty` and
    /// `Decline` is the only legal move -- `stack == 0, cursor == 0,
    /// piles[0].is_empty()` with a later pile non-empty.
    ///
    /// This is the leg that discriminates WHERE the distribution `match` sits
    /// in `pick_random_for_seat`: below the `view.current_pack` read the arm is
    /// dead, and this test reds.
    ///
    /// It is also the leg that would fail if the forced decision were derived
    /// from stack emptiness instead of from `refusal_for`.
    #[test]
    fn timeout_advances_a_winston_turn() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, winston_test_config());
        let session = &mut mgr.sessions.get_mut(&code).unwrap().session;

        // Build the hostile fixture, conserving every card into a pool rather
        // than dropping it.
        let (active, expected_pool_before) = {
            let state = session.shared_stack.as_mut().unwrap();
            let mut orphaned: Vec<_> = std::mem::take(&mut state.main_stack);
            orphaned.append(&mut state.piles[0]);
            state.inspected[0] = 0;
            assert!(state.piles[0].is_empty());
            assert!(
                state.piles.iter().skip(1).any(|pile| !pile.is_empty()),
                "a later pile is still non-empty"
            );
            let active = state.active_seat;
            session.pools[0].extend(orphaned);
            (active, session.pools[usize::from(active)].len())
        };

        mgr.pick_random_for_seat(&code, active, None)
            .expect("the timeout path drives the active seat");

        let session = &mgr.sessions[&code].session;
        let state = session.shared_stack().unwrap();
        // At the fixture's turn-start state `Take` is refused `PileEmpty`, so
        // the only legal move is `Decline` on pile 0 — which ADVANCES THE
        // CURSOR rather than ending the turn. Assert that something moved
        // before driving the rest of the turn below.
        assert!(
            state.cursor == 1 || state.active_seat != active,
            "the turn advanced in some direction"
        );

        // Drive the rest of this seat's turn through the same entry point.
        let mut guard = 0;
        while mgr.sessions[&code]
            .session
            .shared_stack()
            .unwrap()
            .active_seat
            == active
            && mgr.sessions[&code].session.status == DraftStatus::Drafting
        {
            mgr.pick_random_for_seat(&code, active, None)
                .expect("the timeout path keeps driving the active seat");
            guard += 1;
            assert!(guard < 8, "the turn did not end");
        }
        let session = &mgr.sessions[&code].session;
        assert_ne!(
            session.shared_stack().unwrap().active_seat,
            active,
            "the turn passed to the other seat"
        );
        assert!(
            session.pools[usize::from(active)].len() > expected_pool_before,
            "the timed-out seat's pool grew by at least one card"
        );
    }

    /// V17(c). MULTI-AUTHORITY HOSTILE FIXTURE: the disconnect-expiry caller
    /// passes the DISCONNECTED seat, which need not be the active one.
    ///
    /// The mutation it catches is an arm that falls back to "drive the active
    /// seat instead" -- so the assertion is that NOTHING moved.
    #[test]
    fn disconnect_expiry_refuses_a_non_active_winston_seat() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, winston_test_config());
        let active = mgr.sessions[&code]
            .session
            .shared_stack()
            .unwrap()
            .active_seat;
        let idle = (active + 1) % 2;
        let before = mgr.sessions[&code].session.shared_stack.clone();
        let pools_before = mgr.sessions[&code].session.pools.clone();

        let error = mgr
            .pick_random_for_seat(&code, idle, None)
            .expect_err("a non-active seat has no turn to advance");
        assert!(
            error.contains("not the active shared-stack seat"),
            "{error}"
        );
        let session = &mgr.sessions[&code].session;
        assert_eq!(session.shared_stack, before, "nothing moved");
        assert_eq!(session.pools, pools_before, "no pool moved");

        // Paired positive IN THE SAME TEST: the identical call for the ACTIVE
        // seat succeeds, so the refusal is about the seat and not about the
        // kind.
        mgr.pick_random_for_seat(&code, active, None)
            .expect("the active seat's turn is driveable");
        assert_ne!(mgr.sessions[&code].session.shared_stack, before);
    }

    /// V29. The payload seat is TABLE authority and is overwritten with the
    /// authenticated one; `pile` and `decision` are player data and survive
    /// untouched -- exactly `Pick`'s contract.
    #[test]
    fn shared_stack_decision_is_rescoped_to_the_authenticated_seat() {
        use draft_core::types::SharedStackPileDecision;

        let action = authorize_client_draft_action(
            2,
            DraftAction::SharedStackDecision {
                seat: 1,
                pile: 2,
                decision: SharedStackPileDecision::Decline,
            },
        )
        .expect("a shared-stack decision is allowed for any seat");
        assert_eq!(
            action,
            DraftAction::SharedStackDecision {
                seat: 2,
                pile: 2,
                decision: SharedStackPileDecision::Decline,
            }
        );
        // Paired positive: a host-only action from seat 1 is still refused, so
        // this arm did not land in the host-only group.
        assert!(authorize_client_draft_action(1, DraftAction::StartDraft).is_err());
    }

    /// The native Winston decision route: the WebSocket `SharedStackDecision`
    /// frame reaches `handle_draft_action`, whose dormant-flow admission gate
    /// runs before `session::apply`. A legacy Winston decision must pass that
    /// gate; refusing it would refuse every native Winston turn while the
    /// shared-stack reducer and timeout tests, which bypass the gate, stay green.
    #[test]
    fn native_winston_decision_is_admitted_through_handle_draft_action() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, winston_test_config());
        let (token, action, before) = {
            let managed = &mgr.sessions[&code];
            let state = managed
                .session
                .shared_stack()
                .expect("a started Winston pod deals a shared stack");
            let seat = state.active_seat;
            // The same legal (decision, cursor) pair the timeout path submits.
            let decision = draft_core::shared_stack::forced_decision(state, seat)
                .expect("the active seat has a legal decision");
            let action = DraftAction::SharedStackDecision {
                seat,
                pile: state.cursor,
                decision,
            };
            (
                managed.player_tokens[usize::from(seat)].clone(),
                action,
                managed.session.shared_stack.clone(),
            )
        };

        mgr.handle_draft_action(&code, &token, action, None)
            .expect("the active seat's Winston decision is admitted and applied");

        assert_ne!(
            mgr.sessions[&code].session.shared_stack, before,
            "the decision moved the shared stack"
        );
    }

    #[test]
    fn fifo_action_token_binding_preserves_nested_prompt_authority() {
        use draft_core::types::{DraftControl, DraftPauseReason, DraftPromptId, DraftSessionId};
        let action = DraftAction::Select {
            seat: 1,
            prompt_id: DraftPromptId {
                session_id: DraftSessionId("authority".into()),
                seat: 1,
                generation: 19,
            },
            picked_card_instance_ids: vec!["z".into(), "a".into()],
            burned_card_instance_ids: vec!["b".into(), "y".into()],
            effect_card_instance_ids: vec!["effect-b".into(), "effect-a".into()],
        };
        let mut expected = action.clone();
        if let DraftAction::Select { seat, .. } = &mut expected {
            *seat = 2;
        }
        assert_eq!(
            authorize_client_draft_action(2, action.clone()).unwrap(),
            expected
        );
        assert_eq!(
            authorize_client_draft_action(256, action),
            Err("Invalid authenticated seat".into())
        );
        for control in [
            DraftControl::Pause {
                reason: DraftPauseReason::PausedByHost,
            },
            DraftControl::Resume,
        ] {
            let action = DraftAction::Control { control };
            assert_eq!(
                authorize_client_draft_action(0, action.clone()),
                Ok(action.clone())
            );
            assert_eq!(
                authorize_client_draft_action(1, action),
                Err("Only the draft host can perform this action".into())
            );
        }
        assert_eq!(
            authorize_client_draft_action(0, DraftAction::AdvanceClock),
            Err("AdvanceClock is server-internal".into())
        );
        assert_eq!(
            authorize_client_draft_action(2, DraftAction::AdvanceClock),
            Err("AdvanceClock is server-internal".into())
        );
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let token = manager.sessions[&code].player_tokens[2].clone();
        let before = serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap();
        assert_eq!(
            manager
                .handle_draft_action(&code, "wrong-token", expected.clone(), None)
                .unwrap_err(),
            "Invalid player token"
        );
        assert_eq!(
            manager
                .handle_draft_action(&code, &token, expected, None)
                .unwrap_err(),
            "FIFO drafting is not supported by this runtime"
        );
        assert_eq!(
            serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap(),
            before
        );
        manager
            .handle_draft_action(
                &code,
                &token,
                DraftAction::Pick {
                    seat: 7,
                    card_instance_ids: vec!["TST-2-0-0".into()],
                },
                None,
            )
            .unwrap();
        assert_eq!(manager.sessions[&code].session.pools[2].len(), 1);
        assert!(manager.sessions[&code].session.pools[7].is_empty());
    }

    #[test]
    fn dormant_native_restore_rejects_valid_fifo_before_any_install() {
        use draft_core::types::{
            DraftClockPolicy, DraftControl, DraftFlow, DraftPauseReason, DraftSessionId,
            PickClockPolicy,
        };
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let legacy = manager.sessions[&code].to_persisted();
        let mut config = legacy.config.clone();
        config.flow = DraftFlow::FifoAsync;
        config.cards_per_pack = 2;
        config.clock_policy = DraftClockPolicy {
            pick: PickClockPolicy::Fixed { duration_ms: 1000 },
            review_duration_ms: 1000,
        };
        let mut fifo = draft_core::types::DraftSession::new_fifo(
            config.clone(),
            legacy.session.seats.clone(),
            code.clone(),
            DraftSessionId("native-restore".into()),
        )
        .unwrap();
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".into(),
            cards_per_pack: 2,
        };
        draft_core::session::apply_at(&mut fifo, DraftAction::StartDraft, Some(&source), 1000)
            .unwrap();
        let active = fifo.clone();
        let legal = draft_core::pick_pass::legal_auto_selection(&fifo, 0).unwrap();
        let mut positive = fifo.clone();
        draft_core::session::apply_at(&mut positive, legal, None, 1100).unwrap();
        assert_eq!(positive.pools[0].len(), 1);
        for _ in 0..2 {
            for seat in 0..8 {
                let action = draft_core::pick_pass::legal_auto_selection(&fifo, seat).unwrap();
                draft_core::session::apply_at(&mut fifo, action, None, 1100).unwrap();
            }
        }
        assert_eq!(fifo.status, DraftStatus::Review);
        let review = fifo.clone();
        draft_core::session::apply_at(
            &mut fifo,
            DraftAction::Control {
                control: DraftControl::Pause {
                    reason: DraftPauseReason::PausedByHost,
                },
            },
            None,
            1500,
        )
        .unwrap();
        for core in [active, review, fifo] {
            core.validate_persisted_snapshot().unwrap();
            let mut payload = legacy.clone();
            payload.config = config.clone();
            payload.session = core;
            let before = serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap();
            let tokens = manager.token_to_draft.clone();
            assert_eq!(
                DraftSession::from_persisted(payload.clone()).err().unwrap(),
                "FIFO drafting is not supported by this runtime"
            );
            assert_eq!(
                manager.restore_session(payload.clone()),
                Err("FIFO drafting is not supported by this runtime".into())
            );
            assert_eq!(
                manager.restore_persisted_session(payload),
                Err("FIFO drafting is not supported by this runtime".into())
            );
            assert_eq!(manager.sessions.len(), 1);
            assert_eq!(manager.token_to_draft, tokens);
            assert_eq!(
                serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap(),
                before
            );
        }
        let restored = DraftSession::from_persisted(legacy.clone()).unwrap();
        assert_eq!(restored.session, legacy.session);
        let mut fresh = DraftSessionManager::new();
        fresh.restore_session(legacy).unwrap();
        let token = fresh.sessions[&code].player_tokens[0].clone();
        fresh
            .handle_draft_action(
                &code,
                &token,
                DraftAction::Pick {
                    seat: 0,
                    card_instance_ids: vec!["TST-0-0-0".into()],
                },
                None,
            )
            .unwrap();
        assert_eq!(fresh.sessions[&code].session.pools[0].len(), 1);
    }

    /// A started FIFO core over a legacy pod's seats and draft code, and the
    /// FIFO configuration it runs under.
    fn started_fifo_core(
        legacy: &PersistedDraftSession,
    ) -> (DraftConfig, draft_core::types::DraftSession) {
        use draft_core::types::{DraftClockPolicy, DraftFlow, DraftSessionId, PickClockPolicy};
        let mut config = legacy.config.clone();
        config.flow = DraftFlow::FifoAsync;
        config.cards_per_pack = 2;
        config.clock_policy = DraftClockPolicy {
            pick: PickClockPolicy::Fixed { duration_ms: 1000 },
            review_duration_ms: 1000,
        };
        let mut core = draft_core::types::DraftSession::new_fifo(
            config.clone(),
            legacy.session.seats.clone(),
            legacy.draft_code.clone(),
            DraftSessionId("native-restore".into()),
        )
        .unwrap();
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".into(),
            cards_per_pack: 2,
        };
        draft_core::session::apply_at(&mut core, DraftAction::StartDraft, Some(&source), 1000)
            .unwrap();
        (config, core)
    }

    /// The lobby row of a fresh `kind` pod at its procedure's own pod size,
    /// every seat claimed, as every writer's create saves it.
    fn lobby_row_of(kind: DraftKind) -> PersistedDraftSession {
        let procedure = kind.procedure();
        let config = DraftConfig {
            kind,
            pod_size: procedure.pod_size,
            pack_count: procedure.packs_per_player,
            min_deck_size: procedure.min_deck_size,
            ..test_config()
        };
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(config, "Host".to_string());
        for seat in 1..procedure.pod_size {
            mgr.join_draft(&code, format!("Player {seat}"), None)
                .unwrap();
        }
        mgr.sessions[&code].to_persisted()
    }

    /// The native restore refuses, before anything is staged, every row whose
    /// procedure's post-draft launch the native server does not serve, on
    /// either flow and in every status, with the create's own text: nothing
    /// is installed, the code stays reserved, and only the row's seats are
    /// answered with that text. A lobby row of every kind whose launch it
    /// serves restores.
    #[test]
    fn a_native_restore_refuses_a_procedure_whose_launch_it_does_not_serve() {
        use draft_core::types::DraftLaunchCapability;
        let mut source = DraftSessionManager::new();
        let started = start_pod(&mut source, test_config());
        let legacy = source.sessions[&started].to_persisted();
        let (fifo_config, fifo_core) = started_fifo_core(&legacy);
        let assert_refused = |row: PersistedDraftSession, case: &str| {
            let code = row.draft_code.clone();
            let seats: Vec<String> = row
                .player_tokens
                .iter()
                .filter(|token| !token.is_empty())
                .cloned()
                .collect();
            assert!(!seats.is_empty(), "{case}: reach");
            let mut manager = DraftSessionManager::new();
            assert_eq!(
                manager.stage_native_restore(row).err(),
                Some(NATIVE_LAUNCH_UNSERVED.to_string()),
                "{case}"
            );
            assert!(manager.sessions.is_empty(), "{case}");
            assert!(manager.token_to_draft.is_empty(), "{case}");
            assert!(manager.holds_code(&code), "{case}");
            for token in &seats {
                assert_eq!(
                    manager.refused_restore_answer(&code, token),
                    Some(NATIVE_LAUNCH_UNSERVED),
                    "{case}"
                );
            }
            assert_eq!(manager.refused_restore_answer(&code, "not-a-seat"), None);
            assert_eq!(manager.refused_restore_answer("OTHER1", &seats[0]), None);
        };
        let mut refused = 0;
        for kind in DraftKind::ALL {
            let lobby = lobby_row_of(kind);
            match kind.procedure().launch_capability() {
                DraftLaunchCapability::None => {
                    let mut manager = DraftSessionManager::new();
                    assert!(
                        manager.stage_native_restore(lobby).is_ok(),
                        "{kind:?}: a lobby row restores"
                    );
                }
                DraftLaunchCapability::CommanderMultiplayer => {
                    assert_refused(lobby, &format!("{kind:?} lobby row"));
                    refused += 1;
                    for (flow, config, core) in [
                        ("legacy", &legacy.config, &legacy.session),
                        ("FIFO", &fifo_config, &fifo_core),
                    ] {
                        for status in DraftStatus::ALL {
                            let mut row = legacy.clone();
                            row.config = config.clone();
                            row.config.kind = kind;
                            row.session = core.clone();
                            row.session.config.kind = kind;
                            row.session.status = status;
                            assert_refused(row, &format!("{kind:?} {flow} {status:?}"));
                            refused += 1;
                        }
                    }
                }
            }
        }
        assert!(refused > 0, "reach: a refused procedure");
    }

    /// A started FIFO row whose selection burns cards with each pick, which
    /// no native seat can submit, is refused once the FIFO restore admits it,
    /// with the create's own text, and recorded for its seats; the same row
    /// with no burns restores.
    #[test]
    fn a_native_restore_refuses_a_fifo_row_whose_seats_cannot_submit_its_burns() {
        let row_with = |burns_per_pick: u8| {
            let mut mgr = DraftSessionManager::new();
            let config = DraftConfig {
                cards_per_pack: 4,
                selection_policy: draft_core::types::DraftSelectionPolicy {
                    burns_per_pick,
                    discard_threshold: 2,
                },
                ..private_fifo_config()
            };
            let code = install_private_pod(&mut mgr, config);
            let source = draft_core::pack_source::FixturePackSource {
                set_code: "TST".into(),
                cards_per_pack: 4,
            };
            let staged = mgr
                .stage_fifo_operation(
                    &code,
                    DraftActor::Server,
                    DraftAction::StartDraft,
                    Some(&source),
                    1000,
                )
                .unwrap();
            assert_eq!(staged, FifoStaged::Pending);
            mgr.commit_pending_result(&code).unwrap();
            mgr.sessions[&code].to_persisted()
        };
        let burning = row_with(1);
        assert_eq!(burning.session.status, DraftStatus::Drafting, "reach");
        let code = burning.draft_code.clone();
        let token = burning.player_tokens[0].clone();
        let mut manager = DraftSessionManager::new();
        assert_eq!(
            manager.stage_native_restore(burning).err(),
            Some(NATIVE_BURNS_UNSUBMITTABLE.to_string())
        );
        assert!(manager.sessions.is_empty());
        assert!(manager.holds_code(&code));
        assert_eq!(
            manager.refused_restore_answer(&code, &token),
            Some(NATIVE_BURNS_UNSUBMITTABLE)
        );
        let mut manager = DraftSessionManager::new();
        assert!(manager.stage_native_restore(row_with(0)).is_ok());
    }

    /// Restoring `payload` fails with `expected` through both native entry
    /// points, and the manager is unchanged.
    fn assert_restore_refused(
        manager: &mut DraftSessionManager,
        code: &str,
        payload: PersistedDraftSession,
        expected: &str,
    ) {
        let before = serde_json::to_value(manager.sessions[code].to_persisted()).unwrap();
        let tokens = manager.token_to_draft.clone();
        let sessions = manager.sessions.len();
        assert_eq!(
            DraftSession::from_persisted(payload.clone()).err().unwrap(),
            expected
        );
        assert_eq!(
            manager.restore_persisted_session(payload),
            Err(expected.to_string())
        );
        assert_eq!(manager.sessions.len(), sessions);
        assert_eq!(manager.token_to_draft, tokens);
        assert_eq!(
            serde_json::to_value(manager.sessions[code].to_persisted()).unwrap(),
            before
        );
    }

    #[test]
    fn dormant_native_restore_refuses_malformed_fifo_rows_with_the_shared_text() {
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let legacy = manager.sessions[&code].to_persisted();
        let (config, fifo) = started_fifo_core(&legacy);
        // A valid FIFO row is refused with the shared text.
        fifo.validate_persisted_snapshot().unwrap();
        let mut payload = legacy.clone();
        payload.config = config.clone();
        payload.session = fifo.clone();
        assert_restore_refused(
            &mut manager,
            &code,
            payload,
            draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME,
        );

        // The shared stack of a started legacy Winston pod, which no FIFO
        // session keeps, and a FIFO row that lost its FIFO state.
        let mut winston_manager = DraftSessionManager::new();
        let winston = start_pod(&mut winston_manager, winston_test_config());
        let mut with_stack = fifo.clone();
        with_stack.shared_stack = winston_manager.sessions[&winston]
            .session
            .shared_stack
            .clone();
        assert!(with_stack.shared_stack.is_some());
        let mut without_fifo_state = fifo;
        without_fifo_state.fifo = None;
        for malformed in [with_stack, without_fifo_state] {
            // Reach: the snapshot validator refuses this row by itself.
            assert!(malformed.validate_persisted_snapshot().is_err());
            let mut payload = legacy.clone();
            payload.config = config.clone();
            payload.session = malformed;
            assert_restore_refused(
                &mut manager,
                &code,
                payload,
                draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME,
            );
        }
    }

    #[test]
    fn dormant_native_restore_refuses_legacy_rows_carrying_fifo_state_with_the_shared_text() {
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let legacy = manager.sessions[&code].to_persisted();
        let (_, fifo) = started_fifo_core(&legacy);
        let mut review = legacy.clone();
        review.session.status = DraftStatus::Review;
        let mut residual = legacy.clone();
        residual.session.fifo = fifo.fifo;
        let mut burning = legacy.clone();
        burning.config.selection_policy.burns_per_pick = 1;
        burning.session.config = burning.config.clone();
        for payload in [review, residual, burning] {
            // Reach: a legacy-flow row that the snapshot validator refuses
            // through the same runtime admission.
            assert_eq!(
                payload.session.config.flow,
                draft_core::types::DraftFlow::LegacyBarrier
            );
            assert_eq!(
                payload.session.validate_persisted_snapshot(),
                Err(draft_core::types::DraftError::IncompatibleFlow)
            );
            assert_restore_refused(
                &mut manager,
                &code,
                payload,
                draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME,
            );
        }
    }

    #[test]
    fn native_restore_still_validates_legacy_rows_after_the_runtime_admission() {
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let legacy = manager.sessions[&code].to_persisted();
        // A legacy row whose session kind disagrees with its configuration
        // passes the runtime admission and keeps the validator's refusal.
        let mut mislabelled = legacy.clone();
        mislabelled.session.kind = DraftKind::Traditional;
        mislabelled.session.validate_legacy_admission().unwrap();
        let refusal = mislabelled
            .session
            .validate_persisted_snapshot()
            .unwrap_err();
        assert_restore_refused(
            &mut manager,
            &code,
            mislabelled,
            &format!("invalid persisted draft snapshot: {refusal}"),
        );

        // A valid legacy row restores, and its seats can pick.
        let restored = DraftSession::from_persisted(legacy.clone()).unwrap();
        assert_eq!(restored.session, legacy.session);
        let mut fresh = DraftSessionManager::new();
        fresh.restore_persisted_session(legacy).unwrap();
        let token = fresh.sessions[&code].player_tokens[0].clone();
        fresh
            .handle_draft_action(
                &code,
                &token,
                DraftAction::Pick {
                    seat: 0,
                    card_instance_ids: vec!["TST-0-0-0".into()],
                },
                None,
            )
            .unwrap();
        assert_eq!(fresh.sessions[&code].session.pools[0].len(), 1);
    }

    /// CR 903.13b: the disconnected-seat auto-pick takes the kind's WHOLE pick
    /// step — two cards for a Commander pod.
    ///
    /// REVERT-PROBE: restore the hardcoded `vec![card_instance_id]` and
    /// `pick_random_for_seat` returns `Err` (the reducer's `WrongPickCardCount`),
    /// so the `unwrap` below panics AND the pool-length assertion fails.
    #[test]
    fn commander_auto_pick_takes_two_cards() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, commander_test_config());

        mgr.pick_random_for_seat(&code, 1, None).unwrap();

        let view = draft_core::view::filter_for_player(&mgr.sessions[&code].session, 1);
        assert_eq!(
            view.pool.len(),
            2,
            "CR 903.13b: a Commander pick step drafts two cards"
        );
        // Distinct ids: `swap_remove` must not have drawn the same card twice.
        assert_ne!(view.pool[0].instance_id, view.pool[1].instance_id);
    }

    /// The paired control: a CR 905.1a kind still takes exactly one card, so
    /// the change reads the procedure rather than hardcoding two.
    #[test]
    fn premier_auto_pick_still_takes_one_card() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, test_config());

        mgr.pick_random_for_seat(&code, 1, None).unwrap();

        let view = draft_core::view::filter_for_player(&mgr.sessions[&code].session, 1);
        assert_eq!(view.pool.len(), 1, "CR 905.1a: one card per pick step");
    }

    #[test]
    fn create_draft_returns_code_and_token() {
        let mut mgr = DraftSessionManager::new();
        let (code, token, seat) = mgr.create_draft(test_config(), "Alice".to_string());

        assert_eq!(code.len(), 6);
        assert_eq!(token.len(), 32);
        assert_eq!(seat, 0);
        assert!(mgr.sessions.contains_key(&code));
    }

    #[test]
    fn join_draft_enforces_lobby_password() {
        let mut mgr = DraftSessionManager::new();
        let (code, _host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        mgr.sessions.get_mut(&code).unwrap().lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: false,
            password: Some("secret".to_string()),
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });

        assert_eq!(
            mgr.join_draft(&code, "Bob".to_string(), None).unwrap_err(),
            "password_required"
        );
        assert_eq!(
            mgr.join_draft(&code, "Bob".to_string(), Some("wrong"))
                .unwrap_err(),
            "Wrong password"
        );
        assert!(mgr
            .join_draft(&code, "Bob".to_string(), Some("secret"))
            .is_ok());
    }

    #[test]
    fn join_draft_rejects_after_draft_started() {
        let mut mgr = DraftSessionManager::new();
        let (code, _host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        mgr.sessions.get_mut(&code).unwrap().lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: false,
            password: Some("secret".to_string()),
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });

        for i in 1..8 {
            mgr.join_draft(&code, format!("Player {i}"), Some("secret"))
                .unwrap();
        }

        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        mgr.apply_system_action(&code, DraftAction::StartDraft, Some(&source))
            .unwrap();

        assert!(mgr.sessions[&code].lobby_meta.is_none());
        assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Drafting);

        let result = mgr.join_draft(&code, "Late".to_string(), Some("secret"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("already started"));
    }

    #[test]
    fn started_persisted_draft_does_not_register_in_lobby() {
        use crate::persist::restored_draft_lobby_register_request;

        let mut mgr = DraftSessionManager::new();
        let (code, _host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        mgr.sessions.get_mut(&code).unwrap().lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });

        for i in 1..8 {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }

        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        mgr.apply_system_action(&code, DraftAction::StartDraft, Some(&source))
            .unwrap();

        // Simulate legacy persistence that still carried lobby_meta after start.
        let mut persisted = mgr.sessions[&code].to_persisted();
        persisted.lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: true,
            password: None,
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });

        assert!(restored_draft_lobby_register_request(&persisted).is_none());
    }

    #[test]
    fn restore_registration_path_registers_only_lobby_status_drafts() {
        use std::cell::Cell;

        use lobby_broker::{BrokerEnv, LobbyManager};

        use crate::persist::restored_draft_lobby_register_request;

        struct TestEnv {
            now: Cell<u64>,
        }

        impl BrokerEnv for TestEnv {
            fn now_ms(&self) -> u64 {
                self.now.get()
            }

            fn new_token(&self) -> String {
                "tok".to_string()
            }

            fn new_game_code(&self) -> String {
                "CODE".to_string()
            }
        }

        fn register_restored_draft(
            lob: &mut LobbyManager,
            draft_code: &str,
            ps: &crate::persist::PersistedDraftSession,
            env: &TestEnv,
        ) {
            if let Some(req) = restored_draft_lobby_register_request(ps) {
                lob.register_game(draft_code, req, env);
            }
        }

        let env = TestEnv {
            now: Cell::new(1_000_000),
        };
        let mut lob = LobbyManager::new();
        let meta = PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: true,
            password: Some("secret".to_string()),
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        };

        // Still in lobby — should register on restore.
        let mut lobby_mgr = DraftSessionManager::new();
        let (lobby_code, _host_token, _) =
            lobby_mgr.create_draft(test_config(), "Alice".to_string());
        lobby_mgr.sessions.get_mut(&lobby_code).unwrap().lobby_meta = Some(meta.clone());
        let lobby_ps = lobby_mgr.sessions[&lobby_code].to_persisted();

        // Started with open seats and stale lobby_meta — must not register.
        let mut drafting_mgr = DraftSessionManager::new();
        let (draft_code, _host_token, _) =
            drafting_mgr.create_draft(test_config(), "Alice".to_string());
        drafting_mgr
            .sessions
            .get_mut(&draft_code)
            .unwrap()
            .lobby_meta = Some(meta);
        drafting_mgr
            .join_draft(&draft_code, "Bob".to_string(), Some("secret"))
            .unwrap();
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        drafting_mgr
            .apply_system_action(&draft_code, DraftAction::StartDraft, Some(&source))
            .unwrap();
        let mut drafting_ps = drafting_mgr.sessions[&draft_code].to_persisted();
        drafting_ps.lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".to_string(),
            public: true,
            password: Some("secret".to_string()),
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });
        assert_eq!(drafting_ps.session.status, DraftStatus::Drafting);
        assert!(
            drafting_ps
                .player_tokens
                .iter()
                .filter(|t| !t.is_empty())
                .count()
                < 8,
            "started draft should still have open seats"
        );

        register_restored_draft(&mut lob, &lobby_code, &lobby_ps, &env);
        register_restored_draft(&mut lob, &draft_code, &drafting_ps, &env);

        assert!(
            lob.has_game(&lobby_code),
            "lobby-status draft must re-register on restore"
        );
        assert!(
            !lob.has_game(&draft_code),
            "started draft with stale lobby_meta must not re-register"
        );
    }

    #[test]
    fn join_draft_assigns_seat() {
        let mut mgr = DraftSessionManager::new();
        let (code, _host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        let result = mgr.join_draft(&code, "Bob".to_string(), None);
        assert!(result.is_ok());
        let (token, seat, _view) = result.unwrap();
        assert_eq!(token.len(), 32);
        assert_eq!(seat, 1);
    }

    #[test]
    fn join_full_draft_fails() {
        let mut mgr = DraftSessionManager::new();
        let (code, _host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        // Fill all 8 seats (seat 0 is the host)
        for i in 1..8 {
            let result = mgr.join_draft(&code, format!("Player {i}"), None);
            assert!(result.is_ok(), "Failed to join seat {i}");
        }

        // 9th join should fail
        let result = mgr.join_draft(&code, "TooMany".to_string(), None);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("full"));
    }

    #[test]
    fn draft_for_token_lookup_works() {
        let mut mgr = DraftSessionManager::new();
        let (code, token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        assert_eq!(mgr.draft_for_token(&token), Some(code.as_str()));
        assert_eq!(mgr.draft_for_token("nonexistent"), None);
    }

    #[test]
    fn disconnect_and_reconnect_works() {
        let mut mgr = DraftSessionManager::new();
        let (code, token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        mgr.handle_disconnect(&code, 0, std::time::Instant::now());
        assert!(!mgr.sessions[&code].connected[0]);

        let result = mgr.handle_reconnect(&code, &token, std::time::Instant::now());
        assert!(result.is_ok());
        assert!(mgr.sessions[&code].connected[0]);
    }

    #[test]
    fn handle_draft_action_validates_token() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        let result = mgr.handle_draft_action(&code, "invalid-token", DraftAction::StartDraft, None);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid player token"));
    }

    #[test]
    fn apply_system_action_bypasses_token() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        // Fill the pod so we can start
        for i in 1..8 {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }

        // System action bypasses token validation
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        let result = mgr.apply_system_action(&code, DraftAction::StartDraft, Some(&source));
        assert!(result.is_ok());

        // Verify session transitioned to Drafting
        assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Drafting);
    }

    #[test]
    fn draft_code_is_uppercase_alphanumeric() {
        let code = generate_draft_code();
        assert_eq!(code.len(), 6);
        assert!(code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    }

    /// Sequential Full lifetimes for a test spawn, as the server's minting
    /// closure allocates them: each game code's next generation.
    fn test_mint() -> impl FnMut(&str) -> Result<crate::session::FullSessionKey, String> {
        let mut generations: HashMap<String, u64> = HashMap::new();
        move |game_code: &str| {
            let generation = generations.entry(game_code.to_string()).or_insert(0);
            *generation += 1;
            Ok(crate::session::FullSessionKey {
                game_code: game_code.to_string(),
                generation: *generation,
            })
        }
    }

    fn lifetime(game_code: &str, generation: u64) -> crate::session::FullSessionKey {
        crate::session::FullSessionKey {
            game_code: game_code.to_string(),
            generation,
        }
    }

    #[test]
    fn binding_queries_find_their_pairing_by_lifetime_or_game_code() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        let matches = &mut mgr.sessions.get_mut(&code).unwrap().active_matches;
        matches.insert(
            "r1-t0".to_string(),
            MatchBinding::Lifetime(lifetime("GAME01", 2)),
        );
        matches.insert(
            "r1-t1".to_string(),
            MatchBinding::GameCode("GAME02".to_string()),
        );

        let found = Some((code.clone(), "r1-t0".to_string()));
        assert_eq!(mgr.binding_for_game_code("GAME01"), found);
        assert_eq!(mgr.binding_for_lifetime(&lifetime("GAME01", 2)), found);
        // Another lifetime of the same game code is not this binding's.
        assert_eq!(mgr.binding_for_lifetime(&lifetime("GAME01", 1)), None);
        // A binding an earlier build wrote names every lifetime of its code.
        let legacy = Some((code, "r1-t1".to_string()));
        assert_eq!(mgr.binding_for_lifetime(&lifetime("GAME02", 7)), legacy);
        assert_eq!(mgr.binding_for_game_code("GAME02"), legacy);
        assert_eq!(mgr.binding_for_game_code("NONEXIST"), None);
    }

    #[test]
    fn active_match_for_seat_uses_the_current_round_pairing_order() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        let session = mgr.sessions.get_mut(&code).unwrap();
        session.session.status = DraftStatus::MatchInProgress;
        session.session.current_round = 2;
        session.session.pairings.extend([
            DraftPairing {
                round: 1,
                table: 0,
                players: [PlayerId(0), PlayerId(4)],
                match_id: "r1-t0".to_string(),
                status: PairingStatus::Pending,
                winner: None,
            },
            DraftPairing {
                round: 2,
                table: 0,
                players: [PlayerId(4), PlayerId(0)],
                match_id: "r2-t0".to_string(),
                status: PairingStatus::Pending,
                winner: None,
            },
        ]);
        session.active_matches.insert(
            "r1-t0".to_string(),
            MatchBinding::Lifetime(lifetime("OLD001", 1)),
        );
        session.active_matches.insert(
            "r2-t0".to_string(),
            MatchBinding::Lifetime(lifetime("GAME02", 1)),
        );

        let (pairing, binding, game_player) = session
            .active_match_for_seat(0)
            .expect("seat zero has a current match");
        assert_eq!(pairing.match_id, "r2-t0");
        assert_eq!(binding.game_code(), "GAME02");
        assert_eq!(game_player, PlayerId(1));
    }

    #[test]
    fn spawn_match_games_skips_pairing_without_submitted_decks() {
        let mut draft_mgr = DraftSessionManager::new();
        let (code, _host_token, _) = draft_mgr.create_draft(test_config(), "Alice".to_string());
        draft_mgr
            .join_draft(&code, "Bob".to_string(), None)
            .unwrap();

        draft_mgr
            .sessions
            .get_mut(&code)
            .unwrap()
            .session
            .pairings
            .push(DraftPairing {
                round: 1,
                table: 0,
                players: [PlayerId(0), PlayerId(1)],
                match_id: "r1-t0".to_string(),
                status: PairingStatus::Pending,
                winner: None,
            });

        let mut game_mgr = SessionManager::new();
        let spawns = draft_mgr
            .spawn_match_games_for_round(
                &code,
                &mut game_mgr,
                &std::sync::Arc::new(CardDatabase::default()),
                &ComboTable::default(),
                1,
                &mut test_mint(),
            )
            .expect("missing deck submissions should skip only the incomplete pairing");

        assert!(spawns.is_empty());
        assert_eq!(game_mgr.game_count(), 0);
    }

    #[test]
    fn to_persisted_roundtrips_through_serde_json() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        for i in 1..8 {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }

        let session = &mgr.sessions[&code];
        let persisted = session.to_persisted();
        let json = serde_json::to_string(&persisted).expect("serialize");
        let restored: PersistedDraftSession = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(restored.draft_code, persisted.draft_code);
        assert_eq!(restored.player_tokens, persisted.player_tokens);
        assert_eq!(restored.display_names, persisted.display_names);
        assert_eq!(restored.timer_remaining_ms, persisted.timer_remaining_ms);
    }

    #[test]
    fn from_persisted_sets_connected_false_and_no_pick_timer() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        let persisted = mgr.sessions[&code].to_persisted();
        let restored = DraftSession::from_persisted(persisted).unwrap();

        assert!(restored.connected.iter().all(|&c| !c));
        assert!(matches!(
            restored
                .legacy_schedule()
                .expect("a restored legacy pod runs the legacy schedule")
                .pick_timer,
            PickTimer::Unarmed
        ));
    }

    #[test]
    fn restore_session_rebuilds_token_to_draft_index() {
        let mut mgr = DraftSessionManager::new();
        let (code, token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        for i in 1..8 {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }

        let persisted = mgr.sessions[&code].to_persisted();
        let tokens = persisted.player_tokens.clone();

        // Create a fresh manager and restore into it
        let mut mgr2 = DraftSessionManager::new();
        mgr2.restore_session(persisted).unwrap();

        // All tokens should resolve to the same draft code
        for t in &tokens {
            if !t.is_empty() {
                assert_eq!(mgr2.draft_for_token(t), Some(code.as_str()));
            }
        }

        // Original host token should still work
        assert_eq!(mgr2.draft_for_token(&token), Some(code.as_str()));
    }

    #[test]
    fn restore_persisted_session_rejects_mismatched_wrapper_without_mutation() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        let mut persisted = mgr.sessions[&code].to_persisted();
        persisted.display_names.pop();

        let mut restored = DraftSessionManager::new();
        assert!(restored.restore_persisted_session(persisted).is_err());
        assert!(restored.sessions.is_empty());
    }

    #[test]
    fn restore_persisted_session_rejects_duplicate_player_tokens() {
        let mut mgr = DraftSessionManager::new();
        let (code, token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        let mut persisted = mgr.sessions[&code].to_persisted();
        persisted.player_tokens[1] = token;

        let mut restored = DraftSessionManager::new();
        assert!(restored.restore_persisted_session(persisted).is_err());
        assert!(restored.sessions.is_empty());
    }

    #[test]
    fn restore_persisted_session_accepts_chaos_through_redacted_player_views() {
        let mut source = DraftSessionManager::new();
        let (code, token, _) = source.create_draft(test_config(), "Alice".to_string());
        let mut persisted = source.sessions[&code].to_persisted();
        let chaos_source = DraftSource::Set {
            layout: draft_core::types::SetLayout::Chaos {
                candidate_codes: vec!["TST".to_string()],
                assignments: vec![vec!["TST".to_string(); 3]; 8],
            },
        };
        persisted.config.source = chaos_source.clone();
        persisted.session.config.source = chaos_source;

        let mut restored = DraftSessionManager::new();
        restored
            .restore_persisted_session(persisted)
            .expect("redacted core views make persisted Chaos sessions safe to restore");

        let view = restored.sessions[&code].view_for_seat(0);
        let serialized = serde_json::to_string(&view).expect("serialize player view");
        assert!(
            !serialized.contains("assignments"),
            "a server player view must not serialize Chaos assignments: {serialized}"
        );
        assert!(restored.sessions.contains_key(&code));
        assert_eq!(restored.draft_for_token(&token), Some(code.as_str()));
    }

    fn fill_and_start(mgr: &mut DraftSessionManager, code: &str) {
        for i in 1..8 {
            mgr.join_draft(code, format!("Player {i}"), None).unwrap();
        }
        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        mgr.apply_system_action(code, DraftAction::StartDraft, Some(&source))
            .unwrap();
    }

    #[test]
    fn pick_random_for_seat_picks_from_available_pack() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        fill_and_start(&mut mgr, &code);

        let source = draft_core::pack_source::FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };

        // Get seat 0's pool size before auto-pick
        let pool_before = mgr.sessions[&code].session.pools[0].len();

        // Auto-pick for seat 0
        let result = mgr.pick_random_for_seat(&code, 0, Some(&source));
        assert!(result.is_ok(), "auto-pick failed: {:?}", result.err());

        // Pool should grow by 1
        let pool_after = mgr.sessions[&code].session.pools[0].len();
        assert_eq!(pool_after, pool_before + 1);
    }

    #[test]
    fn pick_random_for_seat_fails_when_not_drafting() {
        let mut mgr = DraftSessionManager::new();
        let (code, _token, _) = mgr.create_draft(test_config(), "Alice".to_string());

        // Session is in Lobby status, not Drafting
        let result = mgr.pick_random_for_seat(&code, 0, None);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not in Drafting status"));
    }

    #[test]
    fn join_draft_is_refused_while_the_host_is_away() {
        let mut mgr = DraftSessionManager::new();
        let (code, host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        mgr.handle_disconnect(&code, DRAFT_HOST_SEAT, std::time::Instant::now());
        let tokens = mgr.sessions[&code].player_tokens.clone();
        let connected = mgr.sessions[&code].connected.clone();
        let indexed = mgr.token_to_draft.len();

        assert_eq!(
            mgr.join_draft(&code, "Bob".to_string(), None).map(|_| ()),
            Err(HOST_AWAY_REFUSAL.to_string())
        );
        assert_eq!(mgr.sessions[&code].player_tokens, tokens);
        assert_eq!(mgr.sessions[&code].connected, connected);
        assert_eq!(mgr.token_to_draft.len(), indexed);

        mgr.handle_reconnect(&code, &host_token, std::time::Instant::now())
            .expect("host returns");
        let (_, seat, _) = mgr
            .join_draft(&code, "Bob".to_string(), None)
            .expect("admitted once the host is back");
        assert_eq!(seat, 1);
    }

    #[test]
    fn a_lobby_pod_is_live_while_its_host_is_connected_or_in_grace() {
        let mut mgr = DraftSessionManager::new();
        let (code, host_token, _) = mgr.create_draft(test_config(), "Alice".to_string());
        assert!(mgr.is_live_lobby_pod(&code));
        mgr.handle_disconnect(&code, DRAFT_HOST_SEAT, std::time::Instant::now());
        assert!(mgr.is_live_lobby_pod(&code));

        mgr.handle_reconnect(&code, &host_token, std::time::Instant::now())
            .expect("host returns");
        mgr.reconnect.grace_period = std::time::Duration::ZERO;
        mgr.handle_disconnect(&code, DRAFT_HOST_SEAT, std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(2));
        // The lapse is reported and kept until the pod's reap acts on it, so
        // the host stays present to the listing until its pod leaves.
        assert_eq!(
            mgr.reconnect.expired_players(std::time::Instant::now()),
            vec![(code.clone(), PlayerId(0))]
        );
        assert!(mgr.is_live_lobby_pod(&code));
        mgr.remove_draft(&code);
        assert!(!mgr.is_live_lobby_pod(&code));

        let drafting = start_pod(&mut mgr, test_config());
        assert!(!mgr.is_live_lobby_pod(&drafting));
    }

    #[test]
    fn sweep_expired_seats_reaps_frees_and_auto_picks_by_status() {
        let mut mgr = DraftSessionManager::new();
        let (reaped, _, _) = mgr.create_draft(test_config(), "Alice".to_string());
        mgr.join_draft(&reaped, "Bob".to_string(), None).unwrap();
        let (freed, _, _) = mgr.create_draft(test_config(), "Carol".to_string());
        let (lapsed_guest, _, _) = mgr.join_draft(&freed, "Dan".to_string(), None).unwrap();
        let (waiting, _, _) = mgr.create_draft(test_config(), "Erin".to_string());
        let (waiting_guest, _, _) = mgr.join_draft(&waiting, "Finn".to_string(), None).unwrap();
        let drafting = start_pod(&mut mgr, test_config());

        mgr.handle_disconnect(&reaped, 1, std::time::Instant::now());
        mgr.handle_disconnect(&waiting, 1, std::time::Instant::now());
        mgr.reconnect.grace_period = std::time::Duration::ZERO;
        mgr.handle_disconnect(&reaped, DRAFT_HOST_SEAT, std::time::Instant::now());
        mgr.handle_disconnect(&freed, 1, std::time::Instant::now());
        mgr.handle_disconnect(&drafting, DRAFT_HOST_SEAT, std::time::Instant::now());
        let pool_before = mgr.sessions[&drafting].session.pools[0].len();
        std::thread::sleep(std::time::Duration::from_millis(2));

        let sweep = mgr.sweep_expired_seats(std::time::Instant::now());

        // Each lapse the shell acts on is reported and acted on by none here:
        // the shell reaps, releases and auto-picks through its saves. Each is
        // kept until the transition that acts on it ends it.
        assert_eq!(sweep.host_lapsed, std::slice::from_ref(&reaped));
        assert!(mgr.sessions.contains_key(&reaped));
        assert!(mgr.reconnect.is_disconnected(&reaped, PlayerId(0)));

        assert_eq!(sweep.lapsed_lobby_guests, [(freed.clone(), 1)]);
        let pod = &mgr.sessions[&freed];
        assert_eq!(pod.seat_for_token(&lapsed_guest), Some(1));
        assert!(mgr.reconnect.is_disconnected(&freed, PlayerId(1)));

        assert_eq!(
            mgr.sessions[&waiting].seat_for_token(&waiting_guest),
            Some(1)
        );
        assert!(mgr.reconnect.is_disconnected(&waiting, PlayerId(1)));

        assert_eq!(
            sweep.lapsed_drafting,
            [(drafting.clone(), DRAFT_HOST_SEAT as u8)]
        );
        assert_eq!(mgr.sessions[&drafting].session.pools[0].len(), pool_before);
        // The reaped pod's guest, disconnected inside its grace, is not lapsed.
        assert!(mgr.reconnect.is_disconnected(&reaped, PlayerId(1)));
        // A second sweep reports the same owed lapses again.
        let again = mgr.sweep_expired_seats(std::time::Instant::now());
        assert_eq!(again.host_lapsed, sweep.host_lapsed);
        assert_eq!(again.lapsed_lobby_guests, sweep.lapsed_lobby_guests);
        assert_eq!(again.lapsed_drafting, sweep.lapsed_drafting);
    }

    #[test]
    fn restore_persisted_session_records_every_claimed_seat() {
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(test_config(), "Alice".to_string());
        for i in 1..4 {
            mgr.join_draft(&code, format!("Player {i}"), None).unwrap();
        }
        let persisted = mgr.sessions[&code].to_persisted();

        let mut restored = DraftSessionManager::new();
        restored.restore_persisted_session(persisted).unwrap();

        let recorded: Vec<bool> = (0..8u8)
            .map(|seat| restored.reconnect.is_disconnected(&code, PlayerId(seat)))
            .collect();
        assert_eq!(
            recorded,
            [true, true, true, true, false, false, false, false]
        );
    }

    #[test]
    fn authorize_rebinds_pick_seat_to_authenticated_seat() {
        // A non-host (seat 2) picks but spoofs seat 0's pack: the seat is
        // overwritten with the authenticated seat, never the payload's value.
        let action = authorize_client_draft_action(
            2,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["abc".to_string()],
            },
        )
        .expect("seat-scoped action is allowed for any seat");
        assert_eq!(
            action,
            DraftAction::Pick {
                seat: 2,
                card_instance_ids: vec!["abc".to_string()]
            }
        );
    }

    #[test]
    fn authorize_rebinds_draft_effect_pick_seat_to_authenticated_seat() {
        let action = authorize_client_draft_action(
            2,
            DraftAction::PickWithDraftEffect {
                seat: 0,
                effect_card_instance_id: "cogwork-1".to_string(),
                card_instance_ids: vec!["card-1".to_string(), "card-2".to_string()],
            },
        )
        .expect("seat-scoped action is allowed for any seat");
        assert_eq!(
            action,
            DraftAction::PickWithDraftEffect {
                seat: 2,
                effect_card_instance_id: "cogwork-1".to_string(),
                card_instance_ids: vec!["card-1".to_string(), "card-2".to_string()],
            }
        );
    }

    /// The seat is TABLE authority and is overwritten with the authenticated
    /// one; the CR 903.3 designation is PLAYER data and must survive untouched.
    ///
    /// The second half is the discriminating assertion for this seam: a
    /// reconstruction that dropped `commanders` (or reset it to `Vec::new()`)
    /// would leave the server path silently unable to designate a commander at
    /// all, while every draft-core test still passed.
    #[test]
    fn authorize_rebinds_submit_deck_seat_and_carries_the_designation() {
        let action = authorize_client_draft_action(
            3,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: vec!["x".to_string()],
                commanders: vec!["x".to_string()],
                companion: Some("Yorion, Sky Nomad".to_string()),
                copy_selection: None,
                printings: Vec::new(),
            },
        )
        .expect("submit deck is allowed for any seat");
        assert_eq!(
            action,
            DraftAction::SubmitDeck {
                seat: 3,
                main_deck: vec!["x".to_string()],
                commanders: vec!["x".to_string()],
                companion: Some("Yorion, Sky Nomad".to_string()),
                copy_selection: None,
                printings: Vec::new(),
            }
        );
    }

    #[test]
    fn authorize_rejects_host_actions_from_non_host() {
        for action in [
            DraftAction::StartDraft,
            DraftAction::AdvanceRound,
            DraftAction::ReportMatchResult {
                match_id: "m".to_string(),
                winner_seat: Some(1),
            },
            DraftAction::ReplaceSeatWithBot {
                seat: 1,
                name: None,
            },
        ] {
            assert!(
                authorize_client_draft_action(1, action).is_err(),
                "non-host (seat 1) must not drive table-authority actions"
            );
        }
    }

    #[test]
    fn authorize_allows_host_actions_from_host() {
        assert!(authorize_client_draft_action(DRAFT_HOST_SEAT, DraftAction::StartDraft).is_ok());
        assert!(authorize_client_draft_action(DRAFT_HOST_SEAT, DraftAction::AdvanceRound).is_ok());
    }

    #[test]
    fn authorize_rejects_set_seat_connected_from_client() {
        assert!(authorize_client_draft_action(
            DRAFT_HOST_SEAT,
            DraftAction::SetSeatConnected {
                seat: 1,
                connected: false,
            },
        )
        .is_err());
    }

    #[test]
    fn draft_seats_needing_auto_pick_skips_already_picked() {
        use draft_core::pack_source::FixturePackSource;
        use draft_core::session;
        use draft_core::types::{
            DeckAddableCards, DraftAction, DraftKind, DraftSeat, DraftSource, PodPolicy,
            SpectatorVisibility, TournamentFormat,
        };
        use engine::types::player::PlayerId;

        let config = DraftConfig {
            flow: draft_core::types::DraftFlow::LegacyBarrier,
            selection_policy: draft_core::types::DraftSelectionPolicy::default(),
            clock_policy: draft_core::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size: 2,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..2)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        let mut session =
            draft_core::types::DraftSession::new(config, seats, "TEST-001".to_string());
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();

        let seats = draft_seats_needing_auto_pick(&mut session, 2);
        assert_eq!(seats, vec![1]);
        assert!(!seats.contains(&0));
    }

    /// The private FIFO fixture: 8 seats, `TST`, 2-card packs, 3 packs, a
    /// fixed 1000 ms pick clock and a 1000 ms Review.
    fn private_fifo_config() -> DraftConfig {
        use draft_core::types::{DraftClockPolicy, DraftFlow, PickClockPolicy};
        DraftConfig {
            flow: DraftFlow::FifoAsync,
            cards_per_pack: 2,
            clock_policy: DraftClockPolicy {
                pick: PickClockPolicy::Fixed { duration_ms: 1000 },
                review_duration_ms: 1000,
            },
            ..test_config()
        }
    }

    fn fifo_source() -> draft_core::pack_source::FixturePackSource {
        draft_core::pack_source::FixturePackSource {
            set_code: "TST".into(),
            cards_per_pack: 2,
        }
    }

    /// Stages and installs a private FIFO pod; returns its code and tokens.
    fn install_private_pod(mgr: &mut DraftSessionManager, config: DraftConfig) -> String {
        let names = (0..config.pod_size)
            .map(|seat| format!("Player {seat}"))
            .collect();
        let staged = mgr.stage_private_fifo(config, names).unwrap();
        let code = staged.draft_code().to_string();
        mgr.install_fifo(staged).unwrap();
        code
    }

    /// Stages one FIFO operation and commits it as a saved result would be.
    fn fifo_op(
        mgr: &mut DraftSessionManager,
        code: &str,
        actor: DraftActor<'_>,
        action: DraftAction,
        now_ms: u64,
    ) -> FifoStaged {
        let staged = mgr
            .stage_fifo_operation(code, actor, action, Some(&fifo_source()), now_ms)
            .unwrap();
        if staged == FifoStaged::Pending {
            mgr.commit_pending_result(code).unwrap();
        }
        staged
    }

    /// The seat's head selection, submitted through its own token.
    fn fifo_select_head(mgr: &mut DraftSessionManager, code: &str, seat: u8, now_ms: u64) {
        let token = mgr.sessions[code].player_tokens[usize::from(seat)].clone();
        let action = draft_core::pick_pass::legal_auto_selection(&mgr.sessions[code].session, seat)
            .expect("the seat has a head");
        assert_eq!(
            fifo_op(
                mgr,
                code,
                DraftActor::Seat { token: &token },
                action,
                now_ms
            ),
            FifoStaged::Pending
        );
    }

    /// A seat prompt's running deadline, read from the committed core.
    fn prompt_deadline(mgr: &DraftSessionManager, code: &str, seat: usize) -> Option<u64> {
        let clock = mgr.sessions[code].session.fifo.as_ref()?.seats[seat]
            .prompt
            .as_ref()?
            .clock
            .as_ref()?;
        match clock.state {
            draft_core::types::DraftClockState::Running { deadline_ms } => Some(deadline_ms),
            draft_core::types::DraftClockState::Frozen { .. } => None,
        }
    }

    #[tokio::test]
    async fn removing_a_fifo_owner_aborts_its_wake_task() {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        let registration = mgr
            .register_fifo_wake(&code, 2000)
            .expect("a FIFO owner registers a wake");
        // A wake task that never finishes on its own; `ended` reports
        // `Closed` once the task is dropped.
        let (alive, mut ended) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _alive = alive;
            std::future::pending::<()>().await;
        });
        mgr.attach_fifo_wake_task(&code, &registration, task);
        tokio::task::yield_now().await;
        assert_eq!(mgr.current_fifo_wake(&code), Some(registration));
        assert_eq!(ended.try_recv(), Err(TryRecvError::Empty));

        let removed = mgr.remove_draft(&code).expect("the FIFO owner");
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(ended.try_recv(), Err(TryRecvError::Closed));
        drop(removed);
    }

    #[test]
    fn schedule_arm_follows_the_native_classification() {
        let is_legacy =
            |session: &DraftSession| matches!(session.schedule, DraftSchedule::Legacy(_));
        // A created legacy pod.
        let mut mgr = DraftSessionManager::new();
        let created = start_pod(&mut mgr, test_config());
        assert_eq!(
            native_flow(&mgr.sessions[&created].session),
            NativeRowFlow::Legacy
        );
        assert!(is_legacy(&mgr.sessions[&created]));
        // A restored legacy pod and a restored Winston row.
        let mut winston_mgr = DraftSessionManager::new();
        let winston = start_pod(&mut winston_mgr, winston_test_config());
        let mut fresh = DraftSessionManager::new();
        fresh
            .restore_persisted_session(mgr.sessions[&created].to_persisted())
            .unwrap();
        fresh
            .restore_persisted_session(winston_mgr.sessions[&winston].to_persisted())
            .unwrap();
        for code in [&created, &winston] {
            assert_eq!(
                native_flow(&fresh.sessions[code].session),
                NativeRowFlow::Legacy
            );
            assert!(is_legacy(&fresh.sessions[code]));
        }
        // A private stage and an internal restore.
        let private = install_private_pod(&mut fresh, private_fifo_config());
        assert_eq!(
            native_flow(&fresh.sessions[&private].session),
            NativeRowFlow::Fifo
        );
        assert!(!is_legacy(&fresh.sessions[&private]));
        let row = fresh.sessions[&private].to_persisted();
        let mut restored = DraftSessionManager::new();
        let staged = restored.stage_restored_fifo(row).unwrap();
        restored.install_fifo(staged).unwrap();
        assert!(!is_legacy(&restored.sessions[&private]));
        assert_eq!(restored.sessions.len(), 1);
    }

    #[test]
    fn fifo_next_due_reads_the_earliest_running_core_deadline() {
        use draft_core::types::{DraftControl, DraftPauseReason};
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        // Unsaved: a staged start is not yet committed.
        assert_eq!(
            mgr.stage_fifo_operation(
                &code,
                DraftActor::Server,
                DraftAction::StartDraft,
                Some(&fifo_source()),
                1000
            ),
            Ok(FifoStaged::Pending)
        );
        assert!(mgr.pending_row(&code).is_some());
        assert_eq!(mgr.fifo_next_due(&code), None);
        mgr.commit_pending_result(&code).unwrap();
        assert_eq!(prompt_deadline(&mgr, &code, 0), Some(2000));
        assert_eq!(mgr.fifo_next_due(&code), Some(2000));

        fifo_select_head(&mut mgr, &code, 0, 1500);
        assert_eq!(mgr.fifo_next_due(&code), Some(2000));
        // Seat 1 takes its own head; seat 0's remainder becomes its next head.
        fifo_select_head(&mut mgr, &code, 1, 1500);
        assert_eq!(prompt_deadline(&mgr, &code, 1), Some(2500));
        for seat in 2..8 {
            assert_eq!(prompt_deadline(&mgr, &code, seat), Some(2000));
        }
        assert_eq!(mgr.fifo_next_due(&code), Some(2000));

        let pause = DraftAction::Control {
            control: DraftControl::Pause {
                reason: DraftPauseReason::PausedByHost,
            },
        };
        fifo_op(&mut mgr, &code, DraftActor::Server, pause, 1600);
        assert_eq!(mgr.fifo_next_due(&code), None);
        let resume = DraftAction::Control {
            control: DraftControl::Resume,
        };
        fifo_op(&mut mgr, &code, DraftActor::Server, resume, 3000);
        assert_eq!(prompt_deadline(&mgr, &code, 1), Some(3900));
        assert_eq!(prompt_deadline(&mgr, &code, 2), Some(3400));
        assert_eq!(mgr.fifo_next_due(&code), Some(3400));

        // A session with no pick clock.
        let off = install_private_pod(
            &mut mgr,
            DraftConfig {
                clock_policy: draft_core::types::DraftClockPolicy {
                    pick: draft_core::types::PickClockPolicy::Off,
                    review_duration_ms: 0,
                },
                ..private_fifo_config()
            },
        );
        fifo_op(
            &mut mgr,
            &off,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        assert_eq!(mgr.sessions[&off].session.status, DraftStatus::Drafting);
        assert_eq!(mgr.fifo_next_due(&off), None);

        // In Review, the Review deadline.
        let review = install_private_pod(&mut mgr, private_fifo_config());
        fifo_op(
            &mut mgr,
            &review,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        for _ in 0..2 {
            for seat in 0..8 {
                fifo_select_head(&mut mgr, &review, seat, 1100);
            }
        }
        assert_eq!(mgr.sessions[&review].session.status, DraftStatus::Review);
        let review_deadline = match mgr.sessions[&review]
            .session
            .fifo
            .as_ref()
            .unwrap()
            .review
            .as_ref()
            .unwrap()
            .clock
            .state
        {
            draft_core::types::DraftClockState::Running { deadline_ms } => deadline_ms,
            draft_core::types::DraftClockState::Frozen { .. } => panic!("Review runs"),
        };
        assert_eq!(review_deadline, 2100);
        assert_eq!(mgr.fifo_next_due(&review), Some(review_deadline));
        // A legacy pod has no FIFO deadline.
        let legacy = start_pod(&mut mgr, test_config());
        assert_eq!(mgr.fifo_next_due(&legacy), None);
    }

    #[test]
    fn internal_fifo_restore_validates_after_the_classification() {
        use draft_core::types::{DraftControl, DraftPauseReason};
        let mut manager = DraftSessionManager::new();
        let code = start_pod(&mut manager, test_config());
        let legacy = manager.sessions[&code].to_persisted();
        let (config, fifo) = started_fifo_core(&legacy);
        let mut valid = legacy.clone();
        valid.config = config.clone();
        valid.session = fifo.clone();
        valid.session.validate_persisted_snapshot().unwrap();

        // A legacy row the validator also refuses keeps the legacy-row text.
        let mut mislabelled = legacy.clone();
        mislabelled.session.kind = DraftKind::Traditional;
        assert!(mislabelled.session.validate_persisted_snapshot().is_err());
        let mut without_fifo_state = valid.clone();
        without_fifo_state.session.fifo = None;
        let snapshot_refusal = without_fifo_state
            .session
            .validate_persisted_snapshot()
            .unwrap_err();
        let mut with_timer = valid.clone();
        with_timer.timer_remaining_ms = Some(5000);
        let mut with_listing = valid.clone();
        with_listing.lobby_meta = Some(PersistedLobbyMeta {
            host_name: "Alice".into(),
            public: true,
            password: None,
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        });
        let mut seat_mismatch = valid.clone();
        seat_mismatch.display_names.pop();
        for (row, expected) in [
            (legacy.clone(), LEGACY_ROW_NOT_PRIVATE_FIFO.to_string()),
            (mislabelled, LEGACY_ROW_NOT_PRIVATE_FIFO.to_string()),
            (
                without_fifo_state,
                format!("invalid persisted FIFO snapshot: {snapshot_refusal}"),
            ),
            (
                with_timer,
                "a FIFO draft row carries no legacy pick timer".to_string(),
            ),
            (
                seat_mismatch,
                "persisted draft seat vectors do not match core seats".to_string(),
            ),
        ] {
            let before = serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap();
            let tokens = manager.token_to_draft.clone();
            assert_eq!(manager.stage_restored_fifo(row).err(), Some(expected));
            assert_eq!(manager.sessions.len(), 1);
            assert_eq!(manager.token_to_draft, tokens);
            assert_eq!(
                serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap(),
                before
            );
        }

        // A valid FIFO row under a resident legacy pod's code is refused
        // and the legacy pod is unchanged.
        let before = serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap();
        let staged = manager.stage_restored_fifo(valid.clone()).unwrap();
        assert_eq!(
            manager.install_fifo(staged),
            Err(DRAFT_CODE_RESIDENT.to_string())
        );
        assert!(matches!(
            manager.sessions[&code].schedule,
            DraftSchedule::Legacy(_)
        ));
        assert_eq!(
            serde_json::to_value(manager.sessions[&code].to_persisted()).unwrap(),
            before
        );

        // A public row's listing is admitted: it installs in a fresh manager
        // and keeps its listing.
        let mut fresh = DraftSessionManager::new();
        let staged = fresh.stage_restored_fifo(with_listing.clone()).unwrap();
        fresh.install_fifo(staged).unwrap();
        assert_eq!(
            serde_json::to_value(fresh.sessions[&code].to_persisted().lobby_meta).unwrap(),
            serde_json::to_value(&with_listing.lobby_meta).unwrap()
        );

        // The valid row installs in a fresh manager, as do its Review and
        // paused cores.
        let mut review = fifo.clone();
        for _ in 0..2 {
            for seat in 0..8 {
                let action = draft_core::pick_pass::legal_auto_selection(&review, seat).unwrap();
                draft_core::session::apply_at(&mut review, action, None, 1100).unwrap();
            }
        }
        assert_eq!(review.status, DraftStatus::Review);
        let mut paused = review.clone();
        draft_core::session::apply_at(
            &mut paused,
            DraftAction::Control {
                control: DraftControl::Pause {
                    reason: DraftPauseReason::PausedByHost,
                },
            },
            None,
            1500,
        )
        .unwrap();
        for (core, due) in [(fifo, Some(2000)), (review, Some(2100)), (paused, None)] {
            let mut row = valid.clone();
            row.session = core.clone();
            let mut fresh = DraftSessionManager::new();
            let staged = fresh.stage_restored_fifo(row).unwrap();
            fresh.install_fifo(staged).unwrap();
            assert_eq!(fresh.sessions[&code].session, core);
            assert!(matches!(
                fresh.sessions[&code].schedule,
                DraftSchedule::Fifo(_)
            ));
            assert_eq!(fresh.fifo_next_due(&code), due);
            assert_eq!(fresh.current_fifo_wake(&code), None);
        }
    }

    #[test]
    fn restored_winston_pod_keeps_its_shared_stack_turn() {
        let mut started = DraftSessionManager::new();
        let code = start_pod(&mut started, winston_test_config());
        let mut mgr = DraftSessionManager::new();
        mgr.restore_persisted_session(started.sessions[&code].to_persisted())
            .unwrap();
        assert!(matches!(
            mgr.sessions[&code].schedule,
            DraftSchedule::Legacy(_)
        ));
        let decide = |mgr: &DraftSessionManager, seat: u8| {
            let state = mgr.sessions[&code].session.shared_stack().unwrap();
            let decision = draft_core::shared_stack::forced_decision(state, state.active_seat)
                .expect("the active seat has a legal decision");
            (
                mgr.sessions[&code].player_tokens[usize::from(seat)].clone(),
                DraftAction::SharedStackDecision {
                    seat,
                    pile: state.cursor,
                    decision,
                },
            )
        };
        let active = mgr.sessions[&code]
            .session
            .shared_stack()
            .unwrap()
            .active_seat;
        let other = 1 - active;
        // A non-active seat's decision is refused, as before.
        let before = mgr.sessions[&code].session.shared_stack.clone();
        let (token, action) = decide(&mgr, other);
        assert!(mgr
            .handle_draft_action(&code, &token, action, None)
            .is_err());
        assert_eq!(mgr.sessions[&code].session.shared_stack, before);
        // The active seat's decision is accepted.
        let (token, action) = decide(&mgr, active);
        mgr.handle_draft_action(&code, &token, action, None)
            .expect("the restored pod accepts the active seat's decision");
        assert_ne!(mgr.sessions[&code].session.shared_stack, before);
        // The timeout path drives the seat now active.
        let after_decision = mgr.sessions[&code].session.shared_stack.clone();
        let now_active = mgr.sessions[&code]
            .session
            .shared_stack()
            .unwrap()
            .active_seat;
        mgr.pick_random_for_seat(&code, now_active, None).unwrap();
        assert_ne!(mgr.sessions[&code].session.shared_stack, after_decision);
    }

    fn stream_key(stream_generation: u64, request_id: u64) -> DraftCommandKey {
        DraftCommandKey {
            stream_generation: DraftStreamGeneration::try_from(stream_generation).unwrap(),
            request_id: crate::protocol::DraftRequestId::try_from(request_id).unwrap(),
        }
    }

    /// Grants `seat` its next stream generation, as a saved grant would be.
    fn grant_seat(mgr: &mut DraftSessionManager, code: &str, seat: usize) -> DraftStreamGeneration {
        let token = mgr.sessions[code].player_tokens[seat].clone();
        let grant = mgr.stage_stream_grant(code, &token).unwrap();
        mgr.commit_stream_grant(code, grant).unwrap()
    }

    /// A started private FIFO pod whose seat 3 was granted generation 1 and
    /// committed K(1,7), and that row.
    fn fifo_pod_after_seat_three_committed() -> (DraftSessionManager, String, serde_json::Value) {
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        grant_seat(&mut mgr, &code, 3);
        let token = mgr.sessions[&code].player_tokens[3].clone();
        let action =
            draft_core::pick_pass::legal_auto_selection(&mgr.sessions[&code].session, 3).unwrap();
        assert!(matches!(
            mgr.stage_seat_command(&code, &token, stream_key(1, 7), action, None, 1100),
            Ok(SeatCommandStage::Staged)
        ));
        mgr.commit_pending_result(&code).unwrap();
        let row = serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap();
        (mgr, code, row)
    }

    #[test]
    fn a_seat_command_receipt_is_committed_only_with_its_result() {
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        assert_eq!(grant_seat(&mut mgr, &code, 3), DraftStreamGeneration::FIRST);
        let token = mgr.sessions[&code].player_tokens[3].clone();
        let committed_receipts =
            |mgr: &DraftSessionManager| mgr.sessions[&code].command_streams()[3].receipts().len();

        // Core refuses a prompt of another seat: nothing is recorded or held.
        let other =
            draft_core::pick_pass::legal_auto_selection(&mgr.sessions[&code].session, 4).unwrap();
        let refused = mgr.stage_seat_command(&code, &token, stream_key(1, 6), other, None, 1100);
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.starts_with("Draft error: ")),
            "{refused:?}"
        );
        assert_eq!(mgr.held_command(&code), None);
        assert!(mgr.pending_row(&code).is_none());
        assert_eq!(committed_receipts(&mgr), 0);

        // The accepted command's receipt lives only in the pending result.
        let action =
            draft_core::pick_pass::legal_auto_selection(&mgr.sessions[&code].session, 3).unwrap();
        assert!(matches!(
            mgr.stage_seat_command(&code, &token, stream_key(1, 7), action, None, 1100),
            Ok(SeatCommandStage::Staged)
        ));
        assert_eq!(
            mgr.held_command(&code),
            Some(HeldSeatCommand {
                seat: 3,
                key: stream_key(1, 7)
            })
        );
        let pending: PersistedDraftSession =
            serde_json::from_str(mgr.pending_row(&code).unwrap()).unwrap();
        let pending_receipts = pending.command_streams.unwrap()[3].receipts().to_vec();
        assert_eq!(pending_receipts.len(), 1);
        assert_eq!(pending_receipts[0].key, stream_key(1, 7));
        assert_eq!(committed_receipts(&mgr), 0);

        mgr.commit_pending_result(&code).unwrap();
        assert_eq!(committed_receipts(&mgr), 1);
        assert_eq!(
            mgr.sessions[&code].command_streams()[3].receipts()[0].key,
            stream_key(1, 7)
        );
        assert_eq!(mgr.held_command(&code), None);
    }

    #[test]
    fn command_streams_are_checked_after_classification() {
        use crate::persist::{
            RECEIPT_ACTION_NOT_SEAT_BOUND, RECEIPT_NOT_ABOVE_FENCE, RECEIPT_PROMPT_MISMATCH,
            STREAM_ABOVE_GENERATION, STREAM_OVER_WINDOW, STREAM_WITHOUT_GENERATION,
        };
        let (_, code, fifo_row) = fifo_pod_after_seat_three_committed();
        let decode = |row: &serde_json::Value| -> PersistedDraftSession {
            serde_json::from_value(row.clone()).unwrap()
        };
        let mut legacy_manager = DraftSessionManager::new();
        let legacy_code = start_pod(&mut legacy_manager, test_config());
        let legacy_row =
            serde_json::to_value(legacy_manager.sessions[&legacy_code].to_persisted()).unwrap();
        assert_eq!(
            legacy_row["command_streams"].as_array().map(Vec::len),
            Some(8)
        );
        assert_eq!(
            fifo_row["command_streams"][3]["receipts"][0]["key"],
            serde_json::json!({"stream_generation": 1, "request_id": 7})
        );

        // (a) A FIFO row written before seats kept streams restores with every
        // seat ungranted.
        let mut old_shape = fifo_row.clone();
        old_shape.as_object_mut().unwrap().remove("command_streams");
        let mut fresh = DraftSessionManager::new();
        let staged = fresh.stage_restored_fifo(decode(&old_shape)).unwrap();
        fresh.install_fifo(staged).unwrap();
        let streams = fresh.sessions[&code].command_streams();
        assert_eq!(streams.len(), 8);
        assert!(streams
            .iter()
            .all(|stream| stream.generation().is_none() && stream.receipts().is_empty()));

        // (b) The public restore classifies a legacy row, validates its
        // snapshot, then its streams: a row an earlier build wrote (no key)
        // restores with one ungranted stream per seat; valid streams are kept;
        // a stream count mismatch and a malformed stream are refused, with the
        // manager unchanged.
        let mut earlier_build = legacy_row.clone();
        earlier_build
            .as_object_mut()
            .unwrap()
            .remove("command_streams");
        let mut public = DraftSessionManager::new();
        public
            .restore_persisted_session(decode(&earlier_build))
            .unwrap();
        let streams = public.sessions[&legacy_code].command_streams();
        assert_eq!(streams.len(), 8);
        assert!(streams
            .iter()
            .all(|stream| stream.generation().is_none() && stream.receipts().is_empty()));

        let mut public = DraftSessionManager::new();
        public
            .restore_persisted_session(decode(&legacy_row))
            .unwrap();
        assert_eq!(
            serde_json::to_value(public.sessions[&legacy_code].command_streams()).unwrap(),
            legacy_row["command_streams"]
        );

        let mut short = legacy_row.clone();
        short["command_streams"].as_array_mut().unwrap().pop();
        let mut fenced = legacy_row.clone();
        fenced["command_streams"][3] = fifo_row["command_streams"][3].clone();
        fenced["command_streams"][3]["fence"] =
            fenced["command_streams"][3]["receipts"][0]["key"].clone();
        for (row, expected) in [
            (short, STREAM_COUNT_MISMATCH),
            (fenced, RECEIPT_NOT_ABOVE_FENCE),
        ] {
            let mut public = DraftSessionManager::new();
            assert_eq!(
                public.restore_persisted_session(decode(&row)),
                Err(expected.to_string())
            );
            assert!(public.sessions.is_empty());
            assert!(public.token_to_draft.is_empty());
        }
        assert_eq!(
            DraftSessionManager::new()
                .stage_restored_fifo(decode(&legacy_row))
                .err(),
            Some(LEGACY_ROW_NOT_PRIVATE_FIFO.to_string())
        );

        // (c) A FIFO row with a malformed stream: the public restore refuses
        // it as FIFO before any stream check; the internal restore names the
        // stream's own check.
        let mut malformed = fifo_row.clone();
        malformed["command_streams"][3]["fence"] =
            malformed["command_streams"][3]["receipts"][0]["key"].clone();
        assert_eq!(
            DraftSessionManager::new()
                .restore_persisted_session(decode(&malformed))
                .err(),
            Some(draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string())
        );
        assert_eq!(
            DraftSessionManager::new()
                .stage_restored_fifo(decode(&malformed))
                .err(),
            Some(RECEIPT_NOT_ABOVE_FENCE.to_string())
        );

        // (d) Each malformed stream is refused by its own check, before
        // install. Every fixture breaks exactly that check.
        let edit = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut row = fifo_row.clone();
            change(&mut row["command_streams"]);
            row
        };
        let receipt = fifo_row["command_streams"][3]["receipts"][0].clone();
        let host_receipt = {
            let mut host = receipt.clone();
            host["action"] = serde_json::json!({"type": "StartDraft"});
            host["prompt_id"] = serde_json::Value::Null;
            host
        };
        let cases: Vec<(serde_json::Value, &str)> = vec![
            (
                edit(&|streams| {
                    streams.as_array_mut().unwrap().pop();
                }),
                STREAM_COUNT_MISMATCH,
            ),
            (
                edit(&|streams| {
                    let mut second = streams[3]["receipts"][0].clone();
                    second["key"]["request_id"] = 9.into();
                    streams[3]["receipts"].as_array_mut().unwrap().push(second);
                }),
                STREAM_OVER_WINDOW,
            ),
            (
                edit(&|streams| {
                    streams[3].as_object_mut().unwrap().remove("generation");
                }),
                STREAM_WITHOUT_GENERATION,
            ),
            (
                edit(&|streams| {
                    streams[4] = serde_json::json!({
                        "fence": {"stream_generation": 1, "request_id": 5}
                    });
                }),
                STREAM_WITHOUT_GENERATION,
            ),
            (
                edit(&|streams| {
                    streams[3]["receipts"][0]["key"]["stream_generation"] = 2.into();
                }),
                STREAM_ABOVE_GENERATION,
            ),
            (
                edit(&|streams| {
                    streams[3]["fence"] = streams[3]["receipts"][0]["key"].clone();
                }),
                RECEIPT_NOT_ABOVE_FENCE,
            ),
            (
                edit(&|streams| {
                    streams[3]["receipts"][0]["action"]["data"]["seat"] = 4.into();
                }),
                RECEIPT_ACTION_NOT_SEAT_BOUND,
            ),
            (
                edit(&|streams| {
                    streams[3]["receipts"][0]["prompt_id"] = serde_json::Value::Null;
                }),
                RECEIPT_PROMPT_MISMATCH,
            ),
            (
                edit(&|streams| {
                    streams[3]["receipts"][0] = host_receipt.clone();
                }),
                RECEIPT_ACTION_NOT_SEAT_BOUND,
            ),
        ];
        for (row, expected) in cases {
            let mut mgr = DraftSessionManager::new();
            assert_eq!(
                mgr.stage_restored_fifo(decode(&row)).err(),
                Some(expected.to_string()),
                "{expected}"
            );
            assert!(mgr.sessions.is_empty());
        }
        // The host-only receipt is admitted on the host's seat.
        let host_row = edit(&|streams| {
            streams[0] = serde_json::json!({
                "generation": 1,
                "receipts": [host_receipt.clone()]
            });
        });
        let mut mgr = DraftSessionManager::new();
        let staged = mgr.stage_restored_fifo(decode(&host_row)).unwrap();
        mgr.install_fifo(staged).unwrap();
        // The real row itself installs.
        let mut mgr = DraftSessionManager::new();
        let staged = mgr.stage_restored_fifo(decode(&fifo_row)).unwrap();
        mgr.install_fifo(staged).unwrap();
        assert_eq!(
            mgr.sessions[&code].command_streams()[3].receipts()[0].key,
            stream_key(1, 7)
        );
    }

    #[test]
    fn fifo_resident_refuses_public_manager_entries() {
        let fifo_text = draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string();
        let mut mgr = DraftSessionManager::new();
        let (legacy, _, _) = mgr.create_draft(test_config(), "Host".to_string());
        let lobby_pod = install_private_pod(&mut mgr, private_fifo_config());
        let drafting_pod = install_private_pod(&mut mgr, private_fifo_config());
        fifo_op(
            &mut mgr,
            &drafting_pod,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        assert_eq!(mgr.sessions[&lobby_pod].session.status, DraftStatus::Lobby);
        assert_eq!(
            mgr.sessions[&drafting_pod].session.status,
            DraftStatus::Drafting
        );
        let now = std::time::Instant::now();
        for code in [&lobby_pod, &drafting_pod] {
            let before = serde_json::to_value(mgr.sessions[code].to_persisted()).unwrap();
            let tokens = mgr.token_to_draft.clone();
            let host = mgr.sessions[code].player_tokens[0].clone();
            assert_eq!(
                mgr.join_draft(code, "Guest".into(), None).err(),
                Some(fifo_text.clone())
            );
            assert_eq!(
                mgr.handle_reconnect(code, &host, now).err(),
                Some(fifo_text.clone())
            );
            assert_eq!(
                mgr.handle_draft_action(code, &host, DraftAction::StartDraft, None)
                    .err(),
                Some(fifo_text.clone())
            );
            assert_eq!(
                mgr.apply_system_action(code, DraftAction::StartDraft, None)
                    .err(),
                Some(fifo_text.clone())
            );
            // A disconnect records the seat's lapse on the wrapper and the
            // grace record only: core's row is untouched.
            mgr.handle_disconnect(code, 0, now);
            assert!(mgr.reconnect.is_disconnected(code, PlayerId(0)));
            assert!(!mgr.sessions[code].connected[0]);
            assert_eq!(
                serde_json::to_value(mgr.sessions[code].to_persisted()).unwrap(),
                before
            );
            assert_eq!(mgr.token_to_draft, tokens);
        }
        // The same manager's legacy pod accepts a join and records a lapse.
        let (guest, seat, _) = mgr.join_draft(&legacy, "Guest".into(), None).unwrap();
        assert_eq!(mgr.draft_for_token(&guest), Some(legacy.as_str()));
        mgr.handle_disconnect(&legacy, usize::from(seat), now);
        assert!(mgr.reconnect.is_disconnected(&legacy, PlayerId(seat)));
        // A zero-grace sweep follows the schedule: the lobby pod's host lapse
        // is owed the shell's reap; the drafting pod's lapse is consumed and
        // changes nothing.
        let drafting_row =
            serde_json::to_value(mgr.sessions[&drafting_pod].to_persisted()).unwrap();
        mgr.reconnect.grace_period = std::time::Duration::ZERO;
        for code in [&lobby_pod, &drafting_pod] {
            mgr.handle_disconnect(code, 0, now);
        }
        let sweep = mgr.sweep_expired_seats(now + std::time::Duration::from_secs(1));
        assert_eq!(sweep.host_lapsed, std::slice::from_ref(&lobby_pod));
        assert!(sweep.lapsed_drafting.is_empty());
        assert!(mgr.sessions.contains_key(&lobby_pod));
        assert!(mgr.sessions.contains_key(&drafting_pod));
        assert_eq!(
            serde_json::to_value(mgr.sessions[&drafting_pod].to_persisted()).unwrap(),
            drafting_row
        );
        assert!(!mgr.reconnect.is_disconnected(&drafting_pod, PlayerId(0)));
        assert!(mgr.reconnect.is_disconnected(&legacy, PlayerId(seat)));
    }

    #[test]
    fn native_creation_selects_fifo_for_pick_and_pass_only() {
        use draft_core::types::{DraftClockPolicy, DraftFlow, PickClockPolicy};
        for kind in DraftKind::ALL {
            let policy = native_create_policy(kind, None, None);
            match kind {
                DraftKind::Quick | DraftKind::Premier | DraftKind::Traditional => {
                    assert_eq!(policy.unwrap().flow, DraftFlow::FifoAsync, "{kind:?}");
                }
                // A procedure whose launch the native server does not serve
                // is refused before anything is staged.
                DraftKind::CommanderDraft => {
                    assert_eq!(policy, Err(NATIVE_LAUNCH_UNSERVED.to_string()), "{kind:?}")
                }
                DraftKind::Sealed | DraftKind::Winston => assert_eq!(
                    policy,
                    Ok(NativeCreatePolicy {
                        flow: DraftFlow::LegacyBarrier,
                        selection_policy: DraftSelectionPolicy::default(),
                        clock_policy: DraftClockPolicy::default(),
                    }),
                    "{kind:?}"
                ),
            }
        }
        // The timer: omitted is the native default, zero is off, positive is
        // fixed.
        let clock = |timer| {
            native_create_policy(DraftKind::Premier, timer, None)
                .unwrap()
                .clock_policy
        };
        assert_eq!(
            clock(None).pick,
            PickClockPolicy::Fixed {
                duration_ms: draft_core::types::NATIVE_DEFAULT_PICK_TIMER_SECONDS * 1000
            }
        );
        assert_eq!(clock(Some(0)).pick, PickClockPolicy::Off);
        assert_eq!(
            clock(Some(30)).pick,
            PickClockPolicy::Fixed {
                duration_ms: 30_000
            }
        );
        // The intent's Review and selection reach the effective policy.
        let intent = NativeFifoPolicyIntent {
            selection: DraftSelectionPolicy {
                burns_per_pick: 0,
                discard_threshold: 2,
            },
            review_seconds: 30,
        };
        // An intent that burns with each pick is refused: a native seat
        // submits no burns.
        let burning = NativeFifoPolicyIntent {
            selection: DraftSelectionPolicy {
                burns_per_pick: 1,
                discard_threshold: 2,
            },
            ..intent
        };
        assert_eq!(
            native_create_policy(DraftKind::Premier, Some(0), Some(&burning)),
            Err(NATIVE_BURNS_UNSUBMITTABLE.to_string())
        );
        let policy = native_create_policy(DraftKind::Premier, Some(0), Some(&intent)).unwrap();
        assert_eq!(policy.flow, DraftFlow::FifoAsync);
        assert_eq!(policy.selection_policy, intent.selection);
        assert_eq!(
            policy.clock_policy,
            DraftClockPolicy {
                pick: PickClockPolicy::Off,
                review_duration_ms: 30_000,
            }
        );
        // An intent on a kind that is not pick-and-pass is refused, and a
        // Review beyond core's bound is refused by core's own check.
        for kind in [DraftKind::Sealed, DraftKind::Winston] {
            assert_eq!(
                native_create_policy(kind, None, Some(&intent)),
                Err(FIFO_POLICY_NOT_PICK_AND_PASS.to_string()),
                "{kind:?}"
            );
        }
        let unbounded = NativeFifoPolicyIntent {
            review_seconds: 86_401,
            ..intent
        };
        assert_eq!(
            native_create_policy(DraftKind::Premier, None, Some(&unbounded)),
            Err(format!(
                "Draft error: {}",
                draft_core::types::DraftError::InvalidClockBounds
            ))
        );
    }

    fn public_lobby_meta() -> PersistedLobbyMeta {
        PersistedLobbyMeta {
            host_name: "Host".into(),
            public: true,
            password: None,
            timer_seconds: None,
            start_when_full: true,
            ranked: false,
        }
    }

    /// A scripted code source: each draw takes the next code.
    fn scripted(codes: &[&str]) -> impl FnMut() -> String {
        let mut codes: std::collections::VecDeque<String> =
            codes.iter().map(|code| code.to_string()).collect();
        move || codes.pop_front().expect("the script names enough codes")
    }

    #[test]
    fn a_create_never_takes_a_held_code() {
        let mut mgr = DraftSessionManager::new();
        let (resident, _, _) =
            mgr.create_draft_from(test_config(), "Host".into(), scripted(&["RESIDE"]));
        let resident_before = serde_json::to_value(mgr.sessions[&resident].to_persisted()).unwrap();
        mgr.retain_code("RETAIN");
        assert!(mgr.holds_code(&resident) && mgr.holds_code("RETAIN"));

        // Each create path skips the resident's and the retained row's code.
        let (legacy, _, _) = mgr.create_draft_from(
            test_config(),
            "Host".into(),
            scripted(&[&resident, "RETAIN", "FRESH1"]),
        );
        assert_eq!(legacy, "FRESH1");
        let staged = mgr
            .stage_public_fifo_from(
                private_fifo_config(),
                "Host".into(),
                public_lobby_meta(),
                scripted(&[&resident, "RETAIN", "FRESH2"]),
            )
            .unwrap();
        assert_eq!(staged.draft_code(), "FRESH2");
        mgr.install_fifo(staged).unwrap();
        assert_eq!(
            serde_json::to_value(mgr.sessions[&resident].to_persisted()).unwrap(),
            resident_before
        );
        assert!(!mgr.sessions.contains_key("RETAIN"));

        // Two creates under one guard drawing the same first code get
        // distinct codes.
        let (first, _, _) =
            mgr.create_draft_from(test_config(), "Host".into(), scripted(&["SAME01"]));
        let (second, _, _) = mgr.create_draft_from(
            test_config(),
            "Host".into(),
            scripted(&["SAME01", "SAME02"]),
        );
        assert_eq!((first.as_str(), second.as_str()), ("SAME01", "SAME02"));
        assert_eq!(
            mgr.fresh_draft_code_from(scripted(&["SAME01", "RETAIN", "FRESH3"])),
            "FRESH3"
        );
    }

    #[test]
    fn a_public_fifo_pod_grants_its_creator_and_claims_seats_only_once_saved() {
        let mut mgr = DraftSessionManager::new();
        let staged = mgr
            .stage_public_fifo(private_fifo_config(), "Host".into(), public_lobby_meta())
            .unwrap();
        let code = staged.draft_code().to_string();
        mgr.install_fifo(staged).unwrap();
        let session = &mgr.sessions[&code];
        assert!(matches!(session.schedule, DraftSchedule::Fifo(_)));
        assert!(session.connected[DRAFT_HOST_SEAT]);
        assert!(!session.player_tokens[0].is_empty());
        assert!(session.player_tokens[1..].iter().all(String::is_empty));
        let streams = session.command_streams();
        assert_eq!(streams[0].generation(), Some(DraftStreamGeneration::FIRST));
        assert!(streams[1..]
            .iter()
            .all(|stream| stream.generation().is_none()));

        // A claim builds its row and changes nothing until it is committed.
        let before = serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap();
        let grant = mgr.stage_seat_claim(&code, "Guest".into(), None).unwrap();
        assert_eq!(grant.seat(), 1);
        let row: PersistedDraftSession = serde_json::from_str(grant.row()).unwrap();
        assert_eq!(Some(row.player_tokens[1].as_str()), grant.claimed_token());
        assert_eq!(row.display_names[1], "Guest");
        assert_eq!(
            row.command_streams.as_ref().unwrap()[1].generation(),
            Some(DraftStreamGeneration::FIRST)
        );
        assert_eq!(
            serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap(),
            before
        );
        let token = grant.claimed_token().unwrap().to_string();
        assert_eq!(
            mgr.commit_stream_grant(&code, grant),
            Ok(DraftStreamGeneration::FIRST)
        );
        assert_eq!(mgr.sessions[&code].seat_for_token(&token), Some(1));
        assert!(mgr.sessions[&code].connected[1]);
        assert_eq!(
            serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap(),
            serde_json::to_value(&row).unwrap()
        );

        // A claim staged before another commits names a seat no longer open.
        let stale = mgr.stage_seat_claim(&code, "Late".into(), None).unwrap();
        let first = mgr.stage_seat_claim(&code, "First".into(), None).unwrap();
        mgr.commit_stream_grant(&code, first).unwrap();
        assert_eq!(
            mgr.commit_stream_grant(&code, stale),
            Err("the claimed draft seat is no longer open".to_string())
        );

        // The join admission refuses a pod whose host is away.
        mgr.sessions.get_mut(&code).unwrap().connected[DRAFT_HOST_SEAT] = false;
        assert_eq!(
            mgr.stage_seat_claim(&code, "Guest".into(), None).err(),
            Some(HOST_AWAY_REFUSAL.to_string())
        );
    }

    #[test]
    fn a_lapsed_fifo_lobby_seat_is_released_only_once_saved() {
        let mut mgr = DraftSessionManager::new();
        let staged = mgr
            .stage_public_fifo(private_fifo_config(), "Host".into(), public_lobby_meta())
            .unwrap();
        let code = staged.draft_code().to_string();
        mgr.install_fifo(staged).unwrap();
        let grant = mgr.stage_seat_claim(&code, "Guest".into(), None).unwrap();
        let token = grant.claimed_token().unwrap().to_string();
        mgr.commit_stream_grant(&code, grant).unwrap();

        // A connected seat, the host's seat and an unclaimed seat are refused.
        assert_eq!(
            mgr.stage_seat_release(&code, 1).err(),
            Some("the draft seat is connected".to_string())
        );
        mgr.sessions.get_mut(&code).unwrap().connected[1] = false;
        assert_eq!(
            mgr.stage_seat_release(&code, DRAFT_HOST_SEAT).err(),
            Some("the host's seat is never released".to_string())
        );
        assert_eq!(
            mgr.stage_seat_release(&code, 2).err(),
            Some("the draft seat is not claimed".to_string())
        );

        let before = serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap();
        let release = mgr.stage_seat_release(&code, 1).unwrap();
        let row: PersistedDraftSession = serde_json::from_str(release.row()).unwrap();
        assert!(row.player_tokens[1].is_empty() && row.display_names[1].is_empty());
        assert_eq!(
            row.command_streams.as_ref().unwrap()[1].generation(),
            Some(DraftStreamGeneration::FIRST),
            "the seat's stream is kept"
        );
        assert_eq!(
            serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap(),
            before
        );
        mgr.commit_seat_release(&code, release).unwrap();
        assert_eq!(mgr.sessions[&code].seat_for_token(&token), None);
        assert_eq!(mgr.sessions[&code].first_open_seat(), Some(1));
        assert_eq!(
            serde_json::to_value(mgr.sessions[&code].to_persisted()).unwrap(),
            serde_json::to_value(&row).unwrap()
        );

        // A release whose token is no longer the seat's is refused.
        let grant = mgr.stage_seat_claim(&code, "Next".into(), None).unwrap();
        mgr.commit_stream_grant(&code, grant).unwrap();
        mgr.sessions.get_mut(&code).unwrap().connected[1] = false;
        let release = mgr.stage_seat_release(&code, 1).unwrap();
        mgr.sessions.get_mut(&code).unwrap().player_tokens[1] = "replaced".into();
        assert_eq!(
            mgr.commit_seat_release(&code, release),
            Err("the released seat's token is no longer the seat's".to_string())
        );
    }

    #[test]
    fn a_game_player_maps_to_the_seat_its_pairing_names() {
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, test_config());
        let session = mgr.sessions.get_mut(&code).unwrap();
        session.session.pairings = vec![DraftPairing {
            round: 1,
            table: 0,
            players: [PlayerId(3), PlayerId(1)],
            match_id: "m1".into(),
            status: PairingStatus::Pending,
            winner: None,
        }];
        let session = &mgr.sessions[&code];
        assert_eq!(
            session.draft_seat_for_game_player("m1", PlayerId(0)),
            Some(3)
        );
        assert_eq!(
            session.draft_seat_for_game_player("m1", PlayerId(1)),
            Some(1)
        );
        assert_eq!(session.draft_seat_for_game_player("m1", PlayerId(2)), None);
        assert_eq!(session.draft_seat_for_game_player("m2", PlayerId(0)), None);
    }

    fn pack_source(fifo: bool) -> draft_core::pack_source::FixturePackSource {
        draft_core::pack_source::FixturePackSource {
            set_code: "TST".into(),
            cards_per_pack: if fifo { 2 } else { 14 },
        }
    }

    /// A public four-seat pod of either flow, installed with its host
    /// claimed: its code and the host's token.
    fn public_four_seat_pod(mgr: &mut DraftSessionManager, fifo: bool) -> (String, String) {
        let staged = if fifo {
            mgr.stage_public_fifo(
                DraftConfig {
                    pod_size: 4,
                    ..private_fifo_config()
                },
                "Host".into(),
                public_lobby_meta(),
            )
        } else {
            mgr.stage_public_legacy(
                DraftConfig {
                    pod_size: 4,
                    ..test_config()
                },
                "Host".into(),
                public_lobby_meta(),
            )
        }
        .unwrap();
        let code = staged.draft_code().to_string();
        let host = staged.player_tokens()[DRAFT_HOST_SEAT].clone();
        mgr.install_staged(staged).unwrap();
        (code, host)
    }

    /// Claims the pod's first open seat for `name`, as a saved join would:
    /// its token.
    fn claim(mgr: &mut DraftSessionManager, code: &str, name: &str) -> String {
        let grant = mgr.stage_seat_claim(code, name.into(), None).unwrap();
        let token = grant.claimed_token().unwrap().to_string();
        mgr.commit_stream_grant(code, grant).unwrap();
        token
    }

    /// One keyed seat command staged and, when staged, committed as a saved
    /// result would be.
    fn seat_command(
        mgr: &mut DraftSessionManager,
        code: &str,
        token: &str,
        key: DraftCommandKey,
        action: DraftAction,
        fifo: bool,
    ) -> Result<(), String> {
        mgr.stage_seat_command(code, token, key, action, Some(&pack_source(fifo)), 1000)?;
        mgr.commit_pending_result(code).map(|_| ())
    }

    fn committed_row(mgr: &DraftSessionManager, code: &str) -> serde_json::Value {
        serde_json::to_value(mgr.sessions[code].to_persisted()).unwrap()
    }

    /// A FIFO connection mark is staged at the core's own clock: it moves the
    /// published seat and the revision, never `last_now_ms`, so a mark that
    /// already holds stages nothing however late it is owed.
    #[test]
    fn a_connection_mark_moves_the_view_but_not_the_core_clock() {
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        let fifo = |mgr: &DraftSessionManager| {
            let fifo = mgr.sessions[&code].session.fifo.as_ref().unwrap();
            (fifo.revision, fifo.last_now_ms)
        };
        let (revision, clock) = fifo(&mgr);
        assert_eq!(clock, 1000);
        assert!(mgr.sessions[&code].view_for_seat(0).seats[2].connected);

        let mark = |seat| OwedChange::ConnectionMark {
            seat,
            connected: false,
        };
        mgr.owe_change(&code, mark(2));
        assert_eq!(
            mgr.stage_next_owed(&code, 6000),
            Ok(Some(FifoStaged::Pending))
        );
        mgr.commit_pending_result(&code).unwrap();
        assert!(!mgr.sessions[&code].view_for_seat(0).seats[2].connected);
        assert_eq!(fifo(&mgr), (revision + 1, 1000));

        // The same mark, owed later still: it already holds.
        mgr.owe_change(&code, mark(2));
        assert_eq!(
            mgr.stage_next_owed(&code, 7000),
            Ok(Some(FifoStaged::Unchanged))
        );
        assert!(mgr.pending_row(&code).is_none());
        assert_eq!(fifo(&mgr), (revision + 1, 1000));

        // A bot seat keeps no mark: core refuses it and nothing is staged.
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::ReplaceSeatWithBot {
                seat: 5,
                name: None,
            },
            1000,
        );
        let replaced = fifo(&mgr);
        mgr.owe_change(&code, mark(5));
        assert_eq!(
            mgr.stage_next_owed(&code, 7000),
            Ok(Some(FifoStaged::Unchanged))
        );
        assert!(mgr.pending_row(&code).is_none());
        assert_eq!(fifo(&mgr), replaced);

        // A legacy pod's mark stages and commits through the same stage.
        let mut legacy = DraftSessionManager::new();
        let (legacy_code, _, _) = legacy.create_draft(test_config(), "Alice".into());
        legacy.owe_change(&legacy_code, mark(DRAFT_HOST_SEAT));
        assert_eq!(
            legacy.stage_next_owed(&legacy_code, 7000),
            Ok(Some(FifoStaged::Pending))
        );
        legacy.commit_pending_result(&legacy_code).unwrap();
        assert!(!legacy.sessions[&legacy_code].view_for_seat(0).seats[DRAFT_HOST_SEAT].connected);
    }

    /// A client start waits for every seat its views publish to hold a bot
    /// or a connected player, on both flows: an open seat and a departed seat
    /// are each refused before core is asked, changing nothing.
    #[test]
    fn a_client_start_waits_for_every_published_seat_to_be_filled() {
        // The start readiness published beside a seat's view: every seat
        // reads the same one, and a guest holds no offers.
        let readiness = |mgr: &DraftSessionManager, code: &str| {
            let readings = mgr.sessions[code]
                .publication_for_seat(DRAFT_HOST_SEAT)
                .readings;
            let guest = mgr.sessions[code].publication_for_seat(2).readings;
            assert_eq!(guest.start, readings.start);
            assert_eq!(guest.host_offers, None);
            assert!(readings.host_offers.is_some());
            readings.start
        };
        let reads = |filled_seats: Vec<u8>, start| StartReadiness {
            filled_seats,
            start,
        };
        for fifo in [false, true] {
            let mut mgr = DraftSessionManager::new();
            let (code, host) = public_four_seat_pod(&mut mgr, fifo);
            let departed = claim(&mut mgr, &code, "Departed");
            claim(&mut mgr, &code, "Present");
            assert_eq!(
                mgr.stage_connection_mark(&code, 1, false),
                Ok(FifoStaged::Pending)
            );
            mgr.commit_pending_result(&code).unwrap();
            assert_eq!(
                mgr.sessions[&code].seat_occupancy(),
                vec![
                    SeatOccupancy::Human(HumanPresence::Connected),
                    SeatOccupancy::Human(HumanPresence::Disconnected),
                    SeatOccupancy::Human(HumanPresence::Connected),
                    SeatOccupancy::Open,
                ]
            );
            // The open seat and the departed seat are published as unfilled.
            assert_eq!(
                readiness(&mgr, &code),
                reads(vec![0, 2], StartAdmission::WaitsForSeats)
            );

            // An open seat and a departed seat: refused, nothing changes.
            let before = committed_row(&mgr, &code);
            assert_eq!(
                seat_command(
                    &mut mgr,
                    &code,
                    &host,
                    stream_key(1, 1),
                    DraftAction::StartDraft,
                    fifo
                ),
                Err(START_NEEDS_EVERY_SEAT_FILLED.to_string())
            );
            assert!(mgr.pending_row(&code).is_none());
            assert_eq!(committed_row(&mgr, &code), before);

            // The open seat filled by a bot; the departed seat still refuses.
            seat_command(
                &mut mgr,
                &code,
                &host,
                stream_key(1, 2),
                DraftAction::ReplaceSeatWithBot {
                    seat: 3,
                    name: None,
                },
                fifo,
            )
            .unwrap();
            // The departed seat alone is still published as unfilled.
            assert_eq!(
                readiness(&mgr, &code),
                reads(vec![0, 2, 3], StartAdmission::WaitsForSeats)
            );
            let before = committed_row(&mgr, &code);
            assert_eq!(
                seat_command(
                    &mut mgr,
                    &code,
                    &host,
                    stream_key(1, 3),
                    DraftAction::StartDraft,
                    fifo
                ),
                Err(START_NEEDS_EVERY_SEAT_FILLED.to_string())
            );
            assert!(mgr.pending_row(&code).is_none());
            assert_eq!(committed_row(&mgr, &code), before);

            // Paired positive: the departed seat returns and the start applies.
            let grant = mgr.stage_stream_grant(&code, &departed).unwrap();
            mgr.commit_stream_grant(&code, grant).unwrap();
            assert_eq!(
                readiness(&mgr, &code),
                reads(vec![0, 1, 2, 3], StartAdmission::Admitted)
            );
            seat_command(
                &mut mgr,
                &code,
                &host,
                stream_key(1, 4),
                DraftAction::StartDraft,
                fifo,
            )
            .unwrap();
            assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Drafting);
            assert_eq!(
                readiness(&mgr, &code),
                reads(vec![0, 1, 2, 3], StartAdmission::PastLobby)
            );

            // A server start is not a client action: an unfilled pod starts.
            let mut mgr = DraftSessionManager::new();
            let (code, host) = public_four_seat_pod(&mut mgr, fifo);
            let staged = if fifo {
                // A FIFO resident on the in-memory client path keeps its
                // FIFO text first.
                assert_eq!(
                    mgr.handle_draft_action(
                        &code,
                        &host,
                        DraftAction::StartDraft,
                        Some(&pack_source(fifo))
                    )
                    .err(),
                    Some(draft_core::types::FIFO_UNSUPPORTED_BY_RUNTIME.to_string())
                );
                mgr.stage_fifo_operation(
                    &code,
                    DraftActor::Server,
                    DraftAction::StartDraft,
                    Some(&pack_source(fifo)),
                    1000,
                )
            } else {
                mgr.stage_server_change(
                    &code,
                    ServerChange::Action(DraftAction::StartDraft),
                    Some(&pack_source(fifo)),
                )
            };
            assert_eq!(staged, Ok(FifoStaged::Pending));
        }
    }

    /// The host's own seat is never replaced with a bot, on either flow; the
    /// host replaces any other seat, and a guest replaces none.
    #[test]
    fn the_hosts_own_seat_is_never_replaced() {
        for fifo in [false, true] {
            let mut mgr = DraftSessionManager::new();
            let (code, host) = public_four_seat_pod(&mut mgr, fifo);
            let guest = claim(&mut mgr, &code, "Guest");
            let replace = |seat| DraftAction::ReplaceSeatWithBot { seat, name: None };
            let before = committed_row(&mgr, &code);
            assert_eq!(
                mgr.stage_seat_command(&code, &host, stream_key(1, 1), replace(0), None, 1000)
                    .err(),
                Some(HOST_SEAT_STAYS_HUMAN.to_string())
            );
            assert!(mgr.pending_row(&code).is_none());
            assert_eq!(committed_row(&mgr, &code), before);
            assert_eq!(
                mgr.stage_seat_command(&code, &guest, stream_key(1, 1), replace(2), None, 1000)
                    .err(),
                Some("Only the draft host can perform this action".to_string())
            );
            assert!(mgr.pending_row(&code).is_none());
            seat_command(&mut mgr, &code, &host, stream_key(1, 2), replace(1), fifo).unwrap();
            assert!(matches!(
                mgr.sessions[&code].session.seats[1],
                DraftSeat::Bot { .. }
            ));
            assert!(matches!(
                mgr.sessions[&code].session.seats[0],
                DraftSeat::Human { .. }
            ));
        }
    }

    /// A bot seat stays filled: its lapse frees nothing in `Lobby` and
    /// auto-picks nothing in `Drafting`; only a `Lobby` bot host seat's lapse
    /// is still reported, for the reap.
    #[test]
    fn a_bot_seats_lapse_frees_nothing() {
        let mut mgr = DraftSessionManager::new();
        let replace = |seat| DraftAction::ReplaceSeatWithBot { seat, name: None };
        let (lobby, _, _) = mgr.create_draft(test_config(), "Host".into());
        mgr.join_draft(&lobby, "Guest".into(), None).unwrap();
        mgr.join_draft(&lobby, "Replaced".into(), None).unwrap();
        mgr.apply_system_action(&lobby, replace(2), None).unwrap();
        let (bot_host, _, _) = mgr.create_draft(test_config(), "Host".into());
        mgr.apply_system_action(&bot_host, replace(0), None)
            .unwrap();
        let drafting = start_pod(&mut mgr, test_config());
        mgr.apply_system_action(&drafting, replace(3), None)
            .unwrap();

        mgr.reconnect.grace_period = std::time::Duration::ZERO;
        for (code, seat) in [
            (&lobby, 1),
            (&lobby, 2),
            (&bot_host, DRAFT_HOST_SEAT),
            (&drafting, 3),
            (&drafting, 4),
        ] {
            mgr.handle_disconnect(code, seat, std::time::Instant::now());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        let sweep = mgr.sweep_expired_seats(std::time::Instant::now());

        assert_eq!(sweep.lapsed_lobby_guests, [(lobby.clone(), 1)]);
        assert_eq!(sweep.lapsed_drafting, [(drafting.clone(), 4)]);
        assert_eq!(sweep.host_lapsed, std::slice::from_ref(&bot_host));
        // Each lapse is consumed, the bot seats' included.
        assert!(!mgr.reconnect.is_disconnected(&lobby, PlayerId(2)));
        assert!(!mgr.reconnect.is_disconnected(&drafting, PlayerId(3)));
    }

    /// A pairing holding a bot seat spawns no game, even when the seat holds
    /// the deck its replaced human submitted; a human pairing of the same
    /// round spawns.
    #[test]
    fn a_pairing_holding_a_bot_seat_spawns_no_game() {
        let db = printing_database();
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(test_config(), "Host".into());
        for seat in 1..4 {
            mgr.join_draft(&code, format!("Player {seat}"), None)
                .unwrap();
        }
        mgr.apply_system_action(
            &code,
            DraftAction::ReplaceSeatWithBot {
                seat: 1,
                name: None,
            },
            None,
        )
        .unwrap();
        let session = mgr.sessions.get_mut(&code).unwrap();
        for seat in 0..4u8 {
            session.session.submitted_decks.insert(
                PlayerId(seat),
                DraftDeckSubmission {
                    seat,
                    main_deck: vec!["Plains".into(); 40],
                    commanders: Vec::new(),
                    companion: None,
                    printings: Vec::new(),
                    main_printings: None,
                    accepted_copy_partition: None,
                },
            );
        }
        session.session.pairings = [("r1-t0", [0, 1]), ("r1-t1", [2, 3])]
            .into_iter()
            .enumerate()
            .map(|(table, (match_id, players))| DraftPairing {
                round: 1,
                table: table as u8,
                players: players.map(PlayerId),
                match_id: match_id.into(),
                status: PairingStatus::Pending,
                winner: None,
            })
            .collect();

        let mut games = SessionManager::new();
        let spawns = mgr
            .spawn_match_games_for_round(
                &code,
                &mut games,
                &db,
                &ComboTable::default(),
                1,
                &mut test_mint(),
            )
            .unwrap();
        let spawned: Vec<_> = spawns.iter().map(|spawn| spawn.match_id.as_str()).collect();
        assert_eq!(spawned, ["r1-t1"]);
        assert_eq!(games.game_count(), 1);
        let record = &mgr.sessions[&code].active_matches;
        assert!(!record.contains_key("r1-t0"));
        assert!(record.contains_key("r1-t1"));
    }

    /// A four-seat Sealed lobby of `policy`, every seat claimed and seat 2
    /// replaced with a bot.
    fn sealed_lobby_with_a_bot(mgr: &mut DraftSessionManager, policy: PodPolicy) -> String {
        let config = DraftConfig {
            kind: DraftKind::Sealed,
            pod_size: 4,
            pack_count: DraftKind::Sealed.procedure().packs_per_player,
            pod_policy: policy,
            ..test_config()
        };
        let (code, _, _) = mgr.create_draft(config, "Host".into());
        for seat in 1..4 {
            mgr.join_draft(&code, format!("Player {seat}"), None)
                .unwrap();
        }
        mgr.apply_system_action(
            &code,
            DraftAction::ReplaceSeatWithBot {
                seat: 2,
                name: None,
            },
            None,
        )
        .unwrap();
        code
    }

    /// Starts a Sealed pod: every seat opens its packs into its pool.
    fn start_sealed(mgr: &mut DraftSessionManager, code: &str) {
        mgr.apply_system_action(code, DraftAction::StartDraft, Some(&pack_source(false)))
            .unwrap();
        assert_eq!(mgr.sessions[code].session.status, DraftStatus::Deckbuilding);
    }

    /// Every human seat submits a basic deck; the pod moves to `Pairing`.
    fn submit_human_decks(mgr: &mut DraftSessionManager, code: &str) {
        let humans: Vec<u8> = mgr.sessions[code]
            .session
            .seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| matches!(seat, DraftSeat::Human { .. }))
            .map(|(seat, _)| seat as u8)
            .collect();
        for seat in humans {
            mgr.apply_system_action(
                code,
                DraftAction::SubmitDeck {
                    seat,
                    main_deck: vec!["Plains".into(); 40],
                    commanders: Vec::new(),
                    companion: None,
                    printings: Vec::new(),
                    copy_selection: None,
                },
                None,
            )
            .unwrap();
        }
        assert_eq!(mgr.sessions[code].session.status, DraftStatus::Pairing);
    }

    /// Reports every current-round pairing's result, its first seat winning.
    fn report_current_round(mgr: &mut DraftSessionManager, code: &str) {
        let core = &mgr.sessions[code].session;
        let current: Vec<DraftPairing> = core
            .pairings
            .iter()
            .filter(|pairing| pairing.round == core.current_round)
            .cloned()
            .collect();
        for pairing in current {
            mgr.apply_system_action(
                code,
                DraftAction::ReportMatchResult {
                    match_id: pairing.match_id,
                    winner_seat: Some(pairing.players[0].0),
                },
                None,
            )
            .unwrap();
        }
    }

    /// Every candidate host command and whether the server admits it now: the
    /// client authority, then the committed table's admission.
    fn host_commands(mgr: &DraftSessionManager, code: &str) -> Vec<(DraftAction, bool)> {
        let session = &mgr.sessions[code];
        let core = &session.session;
        let seats = 0..=core.seats.len() as u8;
        let mut candidates: Vec<DraftAction> = seats
            .clone()
            .map(|seat| DraftAction::ReplaceSeatWithBot { seat, name: None })
            .collect();
        for pairing in &core.pairings {
            for winner_seat in std::iter::once(None).chain(seats.clone().map(Some)) {
                candidates.push(DraftAction::ReportMatchResult {
                    match_id: pairing.match_id.clone(),
                    winner_seat,
                });
            }
        }
        candidates.push(DraftAction::AdvanceRound);
        candidates
            .into_iter()
            .map(|action| {
                let admitted = authorize_client_draft_action(DRAFT_HOST_SEAT, action.clone())
                    .and_then(|action| admit_client_table_action(session, &action))
                    .is_ok();
                (action, admitted)
            })
            .collect()
    }

    /// Asserts the host's published offers are exactly the candidate host
    /// commands admission accepts, and returns them.
    fn offers_match_admission(mgr: &DraftSessionManager, code: &str) -> HostOffers {
        let offers = mgr.sessions[code]
            .publication_for_seat(DRAFT_HOST_SEAT)
            .readings
            .host_offers
            .expect("the host's seat holds its offers");
        assert_eq!(
            mgr.sessions[code]
                .publication_for_seat(1)
                .readings
                .host_offers,
            None,
            "a guest holds no offers"
        );
        assert_eq!(
            offers.override_matches,
            offers
                .override_results
                .iter()
                .map(|offer| offer.match_id.clone())
                .collect::<Vec<_>>()
        );
        for (action, admitted) in host_commands(mgr, code) {
            let offered = match &action {
                DraftAction::ReplaceSeatWithBot { seat, .. } => offers.replace_seats.contains(seat),
                DraftAction::ReportMatchResult {
                    match_id,
                    winner_seat,
                } => offers.override_results.iter().any(|offer| {
                    &offer.match_id == match_id && offer.winner_seats.contains(winner_seat)
                }),
                DraftAction::AdvanceRound => offers.advance_round.is_some(),
                other => unreachable!("not a candidate: {other:?}"),
            };
            assert_eq!(
                offered, admitted,
                "{action:?} in {:?}",
                mgr.sessions[code].session.status
            );
        }
        let core = &mgr.sessions[code].session;
        assert_eq!(
            offers.advance_round,
            (core.status == DraftStatus::RoundComplete).then(|| core.current_round + 1),
            "Advance is offered exactly between rounds"
        );
        offers
    }

    /// The host's offers, on both flows and in every status a pod passes
    /// through, are exactly the host commands admission accepts: every
    /// seat's replacement, every pairing's result for each of its seats and a
    /// draw, and Advance. The walk holds a bot seat, a running game's
    /// binding, a binding recorded unserved, a Competitive pairing of two
    /// humans and a pod that is over.
    #[test]
    fn host_offers_are_exactly_the_host_commands_admission_accepts() {
        for policy in [PodPolicy::Competitive, PodPolicy::Casual] {
            // Legacy: a Sealed pod from its lobby to its end, with a bot seat.
            let mut mgr = DraftSessionManager::new();
            let code = sealed_lobby_with_a_bot(&mut mgr, policy);
            assert_eq!(offers_match_admission(&mgr, &code).replace_seats, [1, 3]);
            start_sealed(&mut mgr, &code);
            offers_match_admission(&mgr, &code);
            submit_human_decks(&mut mgr, &code);
            offers_match_admission(&mgr, &code);
            mgr.ensure_pairings_generated(&code).unwrap();
            let mut games = SessionManager::new();
            let spawns = mgr
                .spawn_match_games_for_round(
                    &code,
                    &mut games,
                    &printing_database(),
                    &ComboTable::default(),
                    1,
                    &mut test_mint(),
                )
                .unwrap();
            assert_eq!(spawns.len(), 1, "only the human pairing plays a game");
            let match_id = spawns[0].match_id.clone();
            // Hostile: a live binding, a human pairing and a bot pairing.
            let live = offers_match_admission(&mgr, &code);
            assert!(
                !live.override_matches.contains(&match_id),
                "a running game's result is the game's own"
            );
            let bot_pairings = live.override_matches.len();
            assert!(bot_pairings > 0, "reach: a bot pairing is offered");
            // A binding recorded unserved: no game here will end it, so the
            // host's controls no longer wait for one.
            let binding = mgr.sessions[&code].active_matches[&match_id].clone();
            let pairing = mgr.sessions[&code]
                .session
                .pairings
                .iter()
                .find(|pairing| pairing.match_id == match_id)
                .cloned()
                .expect("the spawned pairing");
            let guests: Vec<u8> = pairing
                .players
                .iter()
                .map(|player| player.0)
                .filter(|seat| usize::from(*seat) != DRAFT_HOST_SEAT)
                .collect();
            assert!(!guests.is_empty(), "reach: the pairing holds a guest");
            for seat in &guests {
                assert!(
                    !live.replace_seats.contains(seat),
                    "reach: a running game's seat waits for it"
                );
            }
            let other = MatchBinding::Lifetime(lifetime(binding.game_code(), 99));
            assert!(
                !mgr.record_unserved_binding(&code, &match_id, &other),
                "a binding that is not the committed one is not recorded"
            );
            assert_eq!(offers_match_admission(&mgr, &code), live);
            assert!(mgr.record_unserved_binding(&code, &match_id, &binding));
            assert!(
                !mgr.record_unserved_binding(&code, &match_id, &binding),
                "the same record changes nothing"
            );
            let unserved = offers_match_admission(&mgr, &code);
            let offered = unserved
                .override_results
                .iter()
                .find(|offer| offer.match_id == match_id)
                .map(|offer| offer.winner_seats.clone());
            match policy {
                PodPolicy::Casual => assert_eq!(
                    offered,
                    Some(vec![
                        Some(pairing.players[0].0),
                        Some(pairing.players[1].0),
                        None
                    ])
                ),
                PodPolicy::Competitive => assert_eq!(
                    offered, None,
                    "a pairing of two humans takes no host result"
                ),
            }
            for seat in &guests {
                assert!(unserved.replace_seats.contains(seat), "{policy:?}");
            }
            assert!(mgr.clear_unserved_binding(&code, &match_id));
            assert_eq!(offers_match_admission(&mgr, &code), live);
            // The game reports: its binding leaves the record, and a Casual
            // pod's host may now correct its result.
            mgr.sessions
                .get_mut(&code)
                .unwrap()
                .active_matches
                .remove(&match_id)
                .expect("the record held the game");
            let reported = offers_match_admission(&mgr, &code);
            assert_eq!(
                reported.override_matches.contains(&match_id),
                policy == PodPolicy::Casual,
                "{policy:?}"
            );
            report_current_round(&mut mgr, &code);
            assert!(offers_match_admission(&mgr, &code).advance_round.is_some());
            while mgr.sessions[&code].session.status == DraftStatus::RoundComplete {
                mgr.apply_system_action(&code, DraftAction::AdvanceRound, None)
                    .unwrap();
                offers_match_admission(&mgr, &code);
                mgr.ensure_pairings_generated(&code).unwrap();
                offers_match_admission(&mgr, &code);
                report_current_round(&mut mgr, &code);
                offers_match_admission(&mgr, &code);
            }
            assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Complete);
            let over = offers_match_admission(&mgr, &code);
            assert!(over.replace_seats.is_empty(), "a pod that is over");
        }

        // FIFO: drafting, paused, in Review, and a bot seat in Review.
        let mut mgr = DraftSessionManager::new();
        let code = install_private_pod(&mut mgr, private_fifo_config());
        let pause = || DraftAction::Control {
            control: draft_core::types::DraftControl::Pause {
                reason: draft_core::types::DraftPauseReason::PausedByHost,
            },
        };
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        let every_guest: Vec<u8> = (1..8).collect();
        assert_eq!(
            offers_match_admission(&mgr, &code).replace_seats,
            every_guest
        );
        fifo_op(&mut mgr, &code, DraftActor::Server, pause(), 1100);
        assert_eq!(
            offers_match_admission(&mgr, &code).replace_seats,
            every_guest
        );
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::Control {
                control: draft_core::types::DraftControl::Resume,
            },
            1200,
        );
        for _ in 0..2 {
            for seat in 0..8 {
                fifo_select_head(&mut mgr, &code, seat, 1300);
            }
        }
        assert_eq!(mgr.sessions[&code].session.status, DraftStatus::Review);
        fifo_op(
            &mut mgr,
            &code,
            DraftActor::Server,
            DraftAction::ReplaceSeatWithBot {
                seat: 5,
                name: None,
            },
            1400,
        );
        assert_eq!(mgr.sessions[&code].seat_occupancy()[5], SeatOccupancy::Bot);
        assert_eq!(
            offers_match_admission(&mgr, &code).replace_seats,
            [1, 2, 3, 4, 6, 7]
        );
        fifo_op(&mut mgr, &code, DraftActor::Server, pause(), 1500);
        offers_match_admission(&mgr, &code);
    }

    /// A Casual legacy Sealed pod whose one human pairing's game was spawned:
    /// the pod, the pairing and its binding.
    fn sealed_pod_with_a_bound_pairing(
        mgr: &mut DraftSessionManager,
    ) -> (String, DraftPairing, MatchBinding) {
        let code = sealed_lobby_with_a_bot(mgr, PodPolicy::Casual);
        start_sealed(mgr, &code);
        submit_human_decks(mgr, &code);
        mgr.ensure_pairings_generated(&code).unwrap();
        let spawns = mgr
            .spawn_match_games_for_round(
                &code,
                &mut SessionManager::new(),
                &printing_database(),
                &ComboTable::default(),
                1,
                &mut test_mint(),
            )
            .unwrap();
        assert_eq!(spawns.len(), 1, "only the human pairing plays a game");
        let session = &mgr.sessions[&code];
        let match_id = spawns[0].match_id.clone();
        let binding = session.active_matches[&match_id].clone();
        let pairing = session
            .session
            .pairings
            .iter()
            .find(|pairing| pairing.match_id == match_id)
            .cloned()
            .expect("the spawned pairing");
        (code, pairing, binding)
    }

    /// The host's result for a pairing whose binding is recorded unserved
    /// releases that binding in the result's own row, and
    /// the commit drops the record; with no record, or with a record of an
    /// older binding beside a newer one, the result waits for the game.
    #[test]
    fn a_host_result_for_an_unserved_binding_releases_it_in_its_own_row() {
        let mut mgr = DraftSessionManager::new();
        let (code, pairing, binding) = sealed_pod_with_a_bound_pairing(&mut mgr);
        let match_id = pairing.match_id.clone();
        let generation = u64::from(grant_seat(&mut mgr, &code, DRAFT_HOST_SEAT));
        let host = mgr.sessions[&code].player_tokens[DRAFT_HOST_SEAT].clone();
        let result = || DraftAction::ReportMatchResult {
            match_id: match_id.clone(),
            winner_seat: Some(pairing.players[0].0),
        };
        let waits = Some(HOST_RESULT_WAITS_FOR_THE_GAME.to_string());

        // No record: the binding awaits its game.
        assert_eq!(
            mgr.stage_seat_command(
                &code,
                &host,
                stream_key(generation, 1),
                result(),
                None,
                1000
            )
            .err(),
            waits
        );
        assert!(mgr.pending_row(&code).is_none());

        // A record of an older binding beside a newer one lifts nothing.
        assert!(mgr.record_unserved_binding(&code, &match_id, &binding));
        let newer = MatchBinding::Lifetime(lifetime(binding.game_code(), 2));
        mgr.sessions
            .get_mut(&code)
            .unwrap()
            .active_matches
            .insert(match_id.clone(), newer.clone());
        assert_eq!(
            mgr.stage_seat_command(
                &code,
                &host,
                stream_key(generation, 2),
                result(),
                None,
                1000
            )
            .err(),
            waits
        );
        assert!(mgr.pending_row(&code).is_none());
        assert_eq!(mgr.sessions[&code].active_matches[&match_id], newer);

        // The recorded binding is the committed one again: the result stages
        // with the binding released in its own row.
        mgr.sessions
            .get_mut(&code)
            .unwrap()
            .active_matches
            .insert(match_id.clone(), binding.clone());
        assert!(matches!(
            mgr.stage_seat_command(
                &code,
                &host,
                stream_key(generation, 3),
                result(),
                None,
                1000
            ),
            Ok(SeatCommandStage::Staged)
        ));
        let row: serde_json::Value =
            serde_json::from_str(mgr.pending_row(&code).expect("the result is held")).unwrap();
        assert_eq!(row["active_matches"].get(&match_id), None, "{row}");
        mgr.commit_pending_result(&code).unwrap();
        let session = &mgr.sessions[&code];
        assert!(!session.active_matches.contains_key(&match_id));
        assert!(
            session.unserved_bindings.is_empty(),
            "the record leaves with its binding"
        );
        assert_eq!(
            session
                .session
                .pairings
                .iter()
                .find(|pairing| pairing.match_id == match_id)
                .map(|pairing| pairing.status),
            Some(draft_core::types::PairingStatus::Complete)
        );
    }

    /// A record counts only while it is the pairing's committed binding: a
    /// newer binding of the same pairing waits for its game whatever is
    /// recorded, and a committed release drops the record with its binding.
    #[test]
    fn an_unserved_record_counts_only_for_its_committed_binding() {
        let mut mgr = DraftSessionManager::new();
        let (code, pairing, binding) = sealed_pod_with_a_bound_pairing(&mut mgr);
        let match_id = pairing.match_id.clone();
        let guest = pairing
            .players
            .iter()
            .map(|player| player.0)
            .find(|seat| usize::from(*seat) != DRAFT_HOST_SEAT)
            .expect("the pairing holds a guest");
        let admitted = |mgr: &DraftSessionManager| {
            let session = &mgr.sessions[&code];
            (
                admit_client_table_action(
                    session,
                    &DraftAction::ReportMatchResult {
                        match_id: match_id.clone(),
                        winner_seat: None,
                    },
                ),
                admit_client_table_action(
                    session,
                    &DraftAction::ReplaceSeatWithBot {
                        seat: guest,
                        name: None,
                    },
                ),
            )
        };
        let waiting = (
            Err(HOST_RESULT_WAITS_FOR_THE_GAME.to_string()),
            Err(REPLACE_WAITS_FOR_THE_SEATS_GAME.to_string()),
        );
        assert_eq!(admitted(&mgr), waiting, "reach: both wait for the game");
        assert!(mgr.record_unserved_binding(&code, &match_id, &binding));
        assert_eq!(admitted(&mgr), (Ok(()), Ok(())));

        let newer = MatchBinding::Lifetime(lifetime(binding.game_code(), 2));
        mgr.sessions
            .get_mut(&code)
            .unwrap()
            .active_matches
            .insert(match_id.clone(), newer);
        assert_eq!(admitted(&mgr), waiting, "a newer binding awaits its game");

        mgr.sessions
            .get_mut(&code)
            .unwrap()
            .active_matches
            .insert(match_id.clone(), binding.clone());
        assert_eq!(admitted(&mgr), (Ok(()), Ok(())));
        assert_eq!(
            mgr.stage_binding_release(&code, &match_id, &binding),
            Ok(FifoStaged::Pending)
        );
        mgr.commit_pending_result(&code).unwrap();
        assert!(!mgr.sessions[&code].active_matches.contains_key(&match_id));
        assert!(
            mgr.sessions[&code].unserved_bindings.is_empty(),
            "the record leaves with its binding"
        );
    }

    /// Start admission and its publication read the same occupancy, from the
    /// seat's claim and core's connection mark, with the phase decided first:
    /// an open seat, a connected and a disconnected claim, and a bot seat.
    #[test]
    fn start_readiness_reads_claims_and_marks_in_every_status() {
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(test_config(), "Host".into());
        for seat in 1..3 {
            mgr.join_draft(&code, format!("Player {seat}"), None)
                .unwrap();
        }
        mgr.apply_system_action(
            &code,
            DraftAction::ReplaceSeatWithBot {
                seat: 3,
                name: None,
            },
            None,
        )
        .unwrap();
        mgr.handle_disconnect(&code, 2, std::time::Instant::now());
        let agrees = |mgr: &DraftSessionManager| {
            let session = &mgr.sessions[&code];
            let readiness = session.publication_for_seat(1).readings.start;
            let admitted = admit_client_table_action(session, &DraftAction::StartDraft);
            match readiness.start {
                StartAdmission::Admitted => assert_eq!(admitted, Ok(())),
                StartAdmission::WaitsForSeats => {
                    assert_eq!(admitted, Err(START_NEEDS_EVERY_SEAT_FILLED.to_string()))
                }
                StartAdmission::PastLobby => assert_eq!(
                    admitted,
                    session
                        .session
                        .start_draft_admission()
                        .map_err(|error| format!("Draft error: {error}"))
                ),
            }
            readiness
        };
        let occupancy = mgr.sessions[&code].seat_occupancy();
        assert_eq!(occupancy[0], SeatOccupancy::Human(HumanPresence::Connected));
        assert_eq!(occupancy[1], SeatOccupancy::Human(HumanPresence::Connected));
        assert_eq!(
            occupancy[2],
            SeatOccupancy::Human(HumanPresence::Disconnected)
        );
        assert_eq!(occupancy[3], SeatOccupancy::Bot);
        assert_eq!(occupancy[4], SeatOccupancy::Open);
        let lobby = agrees(&mgr);
        assert_eq!(lobby.filled_seats, [0, 1, 3]);
        assert_eq!(lobby.start, StartAdmission::WaitsForSeats);

        // Past the lobby a departed claim stays published as disconnected,
        // and the start reads `PastLobby`, refused by core's own check.
        let session = mgr.sessions.get_mut(&code).unwrap();
        session.session.status = DraftStatus::Drafting;
        let past = agrees(&mgr);
        assert_eq!(past.start, StartAdmission::PastLobby);
        assert_eq!(past.filled_seats, [0, 1, 3]);
        assert_eq!(
            mgr.sessions[&code].seat_occupancy()[2],
            SeatOccupancy::Human(HumanPresence::Disconnected)
        );
    }

    /// The server never repeats core's clock clamp: no production line of
    /// the server's draft sources reads a core's last observed time to clamp
    /// or stand in for a `now`; every reading goes through core's
    /// `clock_reading`.
    #[test]
    fn server_clock_reads_go_through_cores_clamp_census() {
        /// Code lines of `source` (comments dropped) that clamp or stand in
        /// for a `now` with a core's last observed time.
        fn hand_rolled(source: &str) -> Vec<String> {
            source
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .filter(|line| {
                    line.contains("last_now_ms")
                        && (line.contains(".max(") || line.contains("map_or("))
                })
                .map(str::to_string)
                .collect()
        }
        // Positive control: the predicate finds both shapes a copy takes.
        // (Built at runtime, so this file's own text never holds the shape.)
        let field = ["last", "now", "ms"].join("_");
        let planted = format!(
            "let now_ms = now_ms.max(fifo.{field});\n\
             let t = core.fifo.as_ref().map_or(0, |fifo| fifo.{field});"
        );
        assert_eq!(hand_rolled(&planted).len(), 2);
        let draft_session = include_str!("draft_session.rs");
        assert!(draft_session.contains("fn next_bot_selection"), "reach");
        assert_eq!(hand_rolled(draft_session), Vec::<String>::new());
        let main = include_str!("../../phase-server/src/main.rs");
        assert!(
            main.contains("fn send_draft_views"),
            "reach: main.rs is read"
        );
        assert_eq!(hand_rolled(main), Vec::<String>::new());
    }

    /// One consequence decides both what the expiry sweep acts on and how a
    /// late return is judged, for every status, flow and seat kind: a lapse
    /// the server acts on is refused and reported (and kept until its
    /// transition ends it); every other lapse is admitted and consumed by the
    /// sweep, which acts on nothing for it.
    #[test]
    fn the_sweep_and_admission_read_one_lapse_consequence() {
        const GUEST: usize = 1;
        const BOT: usize = 2;
        let lapsed_at = std::time::Instant::now() - std::time::Duration::from_secs(5);
        let mut acted = 0;
        for flow in [DraftFlow::LegacyBarrier, DraftFlow::FifoAsync] {
            for status in DraftStatus::ALL {
                for seat in [DRAFT_HOST_SEAT, GUEST, BOT] {
                    let mut mgr = DraftSessionManager::new();
                    let code = match flow {
                        DraftFlow::LegacyBarrier => {
                            let (code, _, _) = mgr.create_draft(test_config(), "Host".into());
                            mgr.join_draft(&code, "Guest".into(), None).unwrap();
                            code
                        }
                        DraftFlow::FifoAsync => {
                            install_private_pod(&mut mgr, private_fifo_config())
                        }
                    };
                    let session = mgr.sessions.get_mut(&code).unwrap();
                    session.session.seats[BOT] = DraftSeat::Bot { name: "Bot".into() };
                    session.session.status = status;
                    session.connected[seat] = false;
                    mgr.reconnect.record_disconnect(
                        &code,
                        PlayerId(seat as u8),
                        std::time::Duration::ZERO,
                        lapsed_at,
                    );
                    let consequence = lapse_consequence(&mgr.sessions[&code], seat);
                    let expected = match (status, flow, seat) {
                        (DraftStatus::Lobby, _, DRAFT_HOST_SEAT) => LapseConsequence::ReapPod,
                        (DraftStatus::Lobby, _, GUEST) => LapseConsequence::ReleaseSeat,
                        (DraftStatus::Drafting, DraftFlow::LegacyBarrier, GUEST)
                        | (DraftStatus::Drafting, DraftFlow::LegacyBarrier, DRAFT_HOST_SEAT) => {
                            LapseConsequence::AutoPick
                        }
                        _ => LapseConsequence::Nothing,
                    };
                    let case = format!("{flow:?} {status:?} seat {seat}");
                    assert_eq!(consequence, expected, "{case}");
                    let now = std::time::Instant::now();
                    let verdict = mgr.return_verdict(&code, seat, now);
                    let sweep = mgr.sweep_expired_seats(now);
                    let reported = sweep.host_lapsed.contains(&code)
                        || sweep.lapsed_lobby_guests.contains(&(code.clone(), seat))
                        || sweep.lapsed_drafting.contains(&(code.clone(), seat as u8));
                    match consequence {
                        LapseConsequence::Nothing => {
                            assert_eq!(verdict, Ok(()), "{case}");
                            assert!(!reported, "{case}");
                            assert!(
                                !mgr.reconnect.is_disconnected(&code, PlayerId(seat as u8)),
                                "{case}: consumed"
                            );
                            assert_eq!(mgr.return_verdict(&code, seat, now), Ok(()), "{case}");
                        }
                        LapseConsequence::ReapPod
                        | LapseConsequence::ReleaseSeat
                        | LapseConsequence::AutoPick => {
                            acted += 1;
                            let refused = Err("Reconnect grace period expired".to_string());
                            assert_eq!(verdict, refused, "{case}");
                            assert!(reported, "{case}");
                            assert!(
                                mgr.reconnect.is_disconnected(&code, PlayerId(seat as u8)),
                                "{case}: kept"
                            );
                            assert_eq!(mgr.return_verdict(&code, seat, now), refused, "{case}");
                        }
                    }
                }
            }
        }
        assert!(
            acted >= 4,
            "reach: reaps, releases and auto-picks are acted on"
        );
    }

    /// A change settled from one lifetime of a game code never drops a
    /// binding to another lifetime of that code: a release or a result for
    /// generation 1 leaves a binding naming generation 2 in place; the same
    /// change for generation 2 drops it.
    #[test]
    fn a_change_for_an_earlier_lifetime_keeps_the_newer_binding() {
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(test_config(), "Host".into());
        let older = MatchBinding::Lifetime(lifetime("GAME01", 1));
        let newer = MatchBinding::Lifetime(lifetime("GAME01", 2));
        let session = mgr.sessions.get_mut(&code).unwrap();
        session.active_matches.insert("r1-t0".into(), newer.clone());
        assert_eq!(
            mgr.stage_binding_release(&code, "r1-t0", &older),
            Ok(FifoStaged::Unchanged)
        );
        assert_eq!(
            mgr.stage_binding_release(&code, "r1-t0", &newer),
            Ok(FifoStaged::Pending)
        );
        mgr.commit_pending_result(&code).unwrap();
        assert!(mgr.sessions[&code].active_matches.is_empty());
    }

    /// A pairing's binding names the Full lifetime it was made for; a row an
    /// earlier build wrote names only a game code, and loads with it; a row an
    /// earlier build wrote with a pairing's lapse field reads with that field
    /// ignored and is saved again without it; each round trips.
    #[test]
    fn match_bindings_name_their_full_lifetime_and_read_rows_written_without_one() {
        let mut mgr = DraftSessionManager::new();
        let (code, _, _) = mgr.create_draft(test_config(), "Host".into());
        let session = mgr.sessions.get_mut(&code).unwrap();
        session.active_matches.insert(
            "r1-t0".into(),
            MatchBinding::Lifetime(lifetime("GAME01", 3)),
        );
        let row = serde_json::to_value(session.to_persisted()).unwrap();
        assert_eq!(
            row["active_matches"]["r1-t0"],
            serde_json::json!({"game_code": "GAME01", "generation": 3})
        );
        let read: PersistedDraftSession = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(read.active_matches, session.active_matches);

        // The earlier shape: a bare game code, and the lapse field an earlier
        // build saved for the pairing.
        let mut earlier = row;
        earlier["active_matches"] = serde_json::json!({"r1-t0": "GAME01"});
        earlier["full_lapses"] = serde_json::json!({
            "r1-t0": {
                "lifetime": {"game_code": "GAME01", "generation": 3},
                "outcome": {"Forfeit": {"present": 1}}
            }
        });
        let read: PersistedDraftSession = serde_json::from_value(earlier).unwrap();
        assert_eq!(
            read.active_matches["r1-t0"],
            MatchBinding::GameCode("GAME01".into())
        );
        let again = serde_json::to_value(&read).unwrap();
        assert_eq!(again["active_matches"]["r1-t0"], "GAME01");
        assert!(
            again.get("full_lapses").is_none(),
            "the lapse field is not saved again: {again}"
        );
        // The restore reads both back into the pod.
        let mut fresh = DraftSessionManager::new();
        fresh.restore_session(read).unwrap();
        let restored = &fresh.sessions[&code];
        assert_eq!(restored.active_matches["r1-t0"].game_code(), "GAME01");
        // A partial binding object is refused, not read as a game code.
        let partial = serde_json::json!({"game_code": "GAME01"});
        assert!(serde_json::from_value::<MatchBinding>(partial).is_err());
    }

    /// A receipt an earlier build saved, with no readings, still restores on
    /// either flow and answers its key with no readings; a receipt saved with
    /// them restores and answers them unchanged.
    #[test]
    fn a_receipt_saved_without_readings_restores_and_answers_none() {
        fn answered_readings(
            mgr: &DraftSessionManager,
            code: &str,
            token: &str,
            key: DraftCommandKey,
        ) -> Option<NativeDraftReadings> {
            match mgr.seat_command_answer(code, token, key).unwrap() {
                Some(SeatCommandAnswer::Committed { readings, .. }) => readings,
                other => panic!("expected the committed answer, got {other:?}"),
            }
        }
        fn without_readings(row: &serde_json::Value, seat: usize) -> serde_json::Value {
            let mut row = row.clone();
            let receipt = &mut row["command_streams"][seat]["receipts"][0];
            receipt
                .as_object_mut()
                .unwrap()
                .remove("readings")
                .expect("the receipt saved its readings");
            assert!(receipt["key"].is_object(), "reach: the receipt remains");
            row
        }
        let decode = |row: &serde_json::Value| -> PersistedDraftSession {
            serde_json::from_value(row.clone()).unwrap()
        };

        // FIFO: seat 3's selection, saved with its readings.
        let (mgr, code, fifo_row) = fifo_pod_after_seat_three_committed();
        let token = mgr.sessions[&code].player_tokens[3].clone();
        let saved = fifo_row["command_streams"][3]["receipts"][0]["readings"].clone();
        assert!(saved.is_object(), "{saved}");
        for (row, expected) in [
            (fifo_row.clone(), Some(saved)),
            (without_readings(&fifo_row, 3), None),
        ] {
            let mut fresh = DraftSessionManager::new();
            let staged = fresh.stage_restored_fifo(decode(&row)).unwrap();
            fresh.install_fifo(staged).unwrap();
            let answered = answered_readings(&fresh, &code, &token, stream_key(1, 7));
            assert_eq!(
                answered.map(|readings| serde_json::to_value(readings).unwrap()),
                expected
            );
        }

        // Legacy: the host's replacement of an open seat, saved with its
        // readings.
        let mut mgr = DraftSessionManager::new();
        let (code, host) = public_four_seat_pod(&mut mgr, false);
        seat_command(
            &mut mgr,
            &code,
            &host,
            stream_key(1, 1),
            DraftAction::ReplaceSeatWithBot {
                seat: 3,
                name: None,
            },
            false,
        )
        .unwrap();
        let legacy_row = committed_row(&mgr, &code);
        let saved =
            legacy_row["command_streams"][DRAFT_HOST_SEAT]["receipts"][0]["readings"].clone();
        assert!(saved.is_object(), "{saved}");
        for (row, expected) in [
            (legacy_row.clone(), Some(saved)),
            (without_readings(&legacy_row, DRAFT_HOST_SEAT), None),
        ] {
            let mut fresh = DraftSessionManager::new();
            fresh.restore_persisted_session(decode(&row)).unwrap();
            let answered = answered_readings(&fresh, &code, &host, stream_key(1, 1));
            assert_eq!(
                answered.map(|readings| serde_json::to_value(readings).unwrap()),
                expected
            );
        }
    }

    /// A FIFO pod of eight seats whose seats 3 and 5 are bots, started at
    /// 1000.
    fn fifo_pod_with_bots(mgr: &mut DraftSessionManager) -> String {
        let code = install_private_pod(mgr, private_fifo_config());
        for seat in [3, 5] {
            fifo_op(
                mgr,
                &code,
                DraftActor::Server,
                DraftAction::ReplaceSeatWithBot { seat, name: None },
                1000,
            );
        }
        assert_eq!(mgr.sessions[&code].next_bot_selection(1000), None);
        fifo_op(
            mgr,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        code
    }

    /// The reader names the lowest bot seat that owes a selection, with
    /// core's own selection for it: never a human seat's head, never a bot
    /// head at or past its deadline or frozen, and nothing outside
    /// `Drafting` or when only humans owe.
    #[test]
    fn the_bot_reader_names_core_selections_for_bot_seats_only() {
        // FIFO: seats 0-2 are humans holding heads below the bot seat 3.
        let mut mgr = DraftSessionManager::new();
        let code = fifo_pod_with_bots(&mut mgr);
        let core = &mgr.sessions[&code].session;
        assert!(draft_core::pick_pass::legal_auto_selection(core, 0).is_some());
        let selection = |seat| BotSelection::Fifo {
            seat,
            action: draft_core::pick_pass::legal_auto_selection(&mgr.sessions[&code].session, seat)
                .unwrap(),
        };
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(1000),
            Some(selection(3))
        );
        let deadline = prompt_deadline(&mgr, &code, 3).expect("a running head");
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(deadline - 1),
            Some(selection(3))
        );
        assert_eq!(prompt_deadline(&mgr, &code, 5), Some(deadline));
        assert_eq!(mgr.sessions[&code].next_bot_selection(deadline), None);
        // A frozen head waits: the reader moves on to the next bot seat.
        let frozen_selection = selection(5);
        mgr.sessions
            .get_mut(&code)
            .unwrap()
            .session
            .fifo
            .as_mut()
            .unwrap()
            .seats[3]
            .prompt
            .as_mut()
            .unwrap()
            .clock
            .as_mut()
            .unwrap()
            .state = draft_core::types::DraftClockState::Frozen { remaining_ms: 500 };
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(1000),
            Some(frozen_selection)
        );
        for status in [
            DraftStatus::Paused,
            DraftStatus::Review,
            DraftStatus::Deckbuilding,
        ] {
            mgr.sessions.get_mut(&code).unwrap().session.status = status;
            assert_eq!(mgr.sessions[&code].next_bot_selection(1000), None);
        }
        // Only humans owe.
        let mut humans = DraftSessionManager::new();
        let code = install_private_pod(&mut humans, private_fifo_config());
        fifo_op(
            &mut humans,
            &code,
            DraftActor::Server,
            DraftAction::StartDraft,
            1000,
        );
        assert_eq!(humans.sessions[&code].next_bot_selection(1000), None);

        // Legacy pick-and-pass: the lowest owing bot seat, then the next.
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, test_config());
        assert_eq!(mgr.sessions[&code].next_bot_selection(0), None);
        for seat in [5, 2] {
            mgr.apply_system_action(
                &code,
                DraftAction::ReplaceSeatWithBot { seat, name: None },
                None,
            )
            .unwrap();
        }
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(0),
            Some(BotSelection::Legacy { seat: 2 })
        );
        mgr.pick_random_for_seat(&code, 2, None).unwrap();
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(0),
            Some(BotSelection::Legacy { seat: 5 })
        );

        // Shared stack: only the active seat owes, and only a bot answers.
        let mut mgr = DraftSessionManager::new();
        let code = start_pod(&mut mgr, winston_test_config());
        let active = mgr.sessions[&code]
            .session
            .shared_stack
            .as_ref()
            .unwrap()
            .active_seat;
        let waiting = 1 - active;
        let replace = |seat| DraftAction::ReplaceSeatWithBot { seat, name: None };
        mgr.apply_system_action(&code, replace(waiting), None)
            .unwrap();
        assert_eq!(mgr.sessions[&code].next_bot_selection(0), None);
        mgr.apply_system_action(&code, replace(active), None)
            .unwrap();
        assert_eq!(
            mgr.sessions[&code].next_bot_selection(0),
            Some(BotSelection::Legacy { seat: active })
        );
    }

    #[test]
    fn native_session_views_publish_effective_pick_clock_classification() {
        let mut mgr = DraftSessionManager::new();

        // Native FIFO Casual pod with default 75s timer -> Timed.
        let fifo_timed_policy = native_create_policy(DraftKind::Traditional, None, None).unwrap();
        let (timed_code, _, _) = mgr.create_draft(
            DraftConfig {
                flow: fifo_timed_policy.flow,
                selection_policy: fifo_timed_policy.selection_policy,
                clock_policy: fifo_timed_policy.clock_policy,
                kind: DraftKind::Traditional,
                pod_policy: PodPolicy::Casual,
                ..test_config()
            },
            "Host".into(),
        );
        assert_eq!(
            mgr.sessions[&timed_code].view_for_seat(0).pick_clock,
            Some(PickClockClassification::Timed)
        );

        // Native FIFO Competitive pod with timer_seconds = 0 -> Untimed.
        let fifo_untimed_policy = native_create_policy(DraftKind::Premier, Some(0), None).unwrap();
        let (untimed_code, _, _) = mgr.create_draft(
            DraftConfig {
                flow: fifo_untimed_policy.flow,
                selection_policy: fifo_untimed_policy.selection_policy,
                clock_policy: fifo_untimed_policy.clock_policy,
                kind: DraftKind::Premier,
                pod_policy: PodPolicy::Competitive,
                ..test_config()
            },
            "Host".into(),
        );
        assert_eq!(
            mgr.sessions[&untimed_code].view_for_seat(0).pick_clock,
            Some(PickClockClassification::Untimed)
        );

        // Native Sealed -> Inapplicable.
        let sealed_policy = native_create_policy(DraftKind::Sealed, None, None).unwrap();
        let (sealed_code, _, _) = mgr.create_draft(
            DraftConfig {
                flow: sealed_policy.flow,
                selection_policy: sealed_policy.selection_policy,
                clock_policy: sealed_policy.clock_policy,
                kind: DraftKind::Sealed,
                pack_count: 6,
                ..test_config()
            },
            "Host".into(),
        );
        assert_eq!(
            mgr.sessions[&sealed_code].view_for_seat(0).pick_clock,
            Some(PickClockClassification::Inapplicable)
        );

        // Native legacy Winston -> Timed (server arms DRAFT_PICK_TIMER_SECONDS).
        let (winston_code, _, _) = mgr.create_draft(winston_test_config(), "Host".into());
        assert_eq!(
            mgr.sessions[&winston_code].view_for_seat(0).pick_clock,
            Some(PickClockClassification::Timed)
        );
    }
}
