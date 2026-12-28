import type {
  AbilityBlockEntry,
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  GameEvent,
  GameLogEntry,
  GameState,
  LegalActionsResult,
  ManaCost,
  ObjectAction,
  ObjectId,
  PlayerId,
  SubmitResult,
  WithheldFrame,
} from "./types";
import type {
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
} from "./generated/interaction";
import { actionRejectionError, AdapterError, AdapterErrorCode, EMPTY_LEGAL_ACTIONS, isActionRejection, nextSnapshotSeq } from "./types";
import {
  HandshakeError,
  openPhaseSocket,
  writeSetupFrame,
  type PhaseSocket,
  type PhaseSocketTransport,
} from "../services/openPhaseSocket";
import {
  SETUP_CONFIRMATION_TIMEOUT_MS,
  settledWithin,
  SetupBufferBudget,
  SetupConfirmation,
  reportUncaughtError,
  whenAborted,
  type SetupConfirmationOutcome,
  type SetupFrameMessage,
} from "../services/setupConfirmation";
import i18n from "i18next";
import { noteAdapterEvent } from "../animation/announcedEvents";
import { isValidWebSocketUrl } from "../services/serverDetection";
import { captureSubmissionArtPreferences, submitDeckList } from "../services/deckSubmission";
import {
  canonicalNativeDraftEndpoint,
  clearPendingNativeDraftCommand,
  loadPendingNativeDraftCommand,
  savePendingNativeDraftCommand,
  type NativeDraftCommand,
  type NativeDraftCommandSeat,
  type NativeDraftMatchCredential,
} from "../services/draftPersistence";
import {
  commitFullTerminalDelivery,
  isValidFullTerminalDelivery,
  type FullTerminalRecipient,
} from "../services/fullTerminalResult";
import { sameFullSessionKey } from "../services/fullSessionKey";
import type {
  DraftDeckCopySelection,
  DraftPlayerView,
  DraftSelectionPolicy,
  DraftStatus,
  FifoPromptId,
  LocalFifoSelection,
  StandingEntry,
  TournamentFormat,
  PodPolicy,
  DraftKind,
  SharedStackPileDecision,
} from "./draft-adapter";
import {
  draftViewPresentation,
  draftViewPrompt,
  draftViewSessionId,
  prepareWorkspacePolicy,
  sameDraftPrompt,
  workspacePolicyPrepared,
} from "./draft-adapter";
import {
  classifyDraft27Compatibility,
  Draft27IncompatibilityError,
  type Draft27CompatibilityError,
} from "./draft-compatibility";
import { SubmissionSlot } from "./submissionSlot";
import { assertNever } from "../utils/assertNever";
import { acknowledgeFullTerminalDelivery, type FullSessionKey, type ServerInfo } from "./ws-adapter";
import { getSharedAdapter } from "./wasm-adapter";
import type { StateCodecSession } from "./state-codec-runtime";
import {
  STATE_CODEC_PREPARATION_TIMEOUT_MS,
  StateCodecPreparationAbortError,
  prepareStateCodecSession as prepareBoundedStateCodecSession,
  StateCodecAttachment,
  StateCodecSocket,
  type StateCodecBootstrapBinding,
  type StateCodecSessionProvider,
} from "../services/stateCodecSocket";

// ── Types ───────────────────────────────────────────────────────────────

export type DraftPhase =
  | "lobby"
  | "drafting"
  | "review"
  | "deckbuilding"
  | "match"
  | "between_rounds"
  | "complete";

/**
 * Client intent for a server-hosted set draft. This is intentionally not the
 * persisted engine `DraftSource`: a Chaos request names candidate sets only,
 * and the native server privately resolves its per-seat pack assignments.
 */
export type DraftSourceIntent =
  | { type: "Uniform"; data: { set_codes: string[] } }
  | { type: "Chaos"; data: { candidate_codes: string[] } };

/** Settings for creating a new server-hosted draft pod. */
export interface CreateDraftSettings {
  displayName: string;
  /**
   * The set filling each booster, in pack order. One entry per pack the pod
   * opens; the same set may fill several, and a one-element list fills every
   * booster (the server repeats the last entry). Mirrors the wire field
   * Legacy UI input for a Uniform source. New callers may pass `source`
   * directly; the adapter always serializes the tagged source boundary.
   */
  setCodes?: string[];
  /** Canonical server source intent. Never contains Chaos assignments. */
  source?: DraftSourceIntent;
  kind: Exclude<DraftKind, "Quick">;
  public: boolean;
  password?: string;
  timerSeconds?: number;
  tournamentFormat: TournamentFormat;
  podPolicy: PodPolicy;
  podSize: number;
  /** The FIFO policy the host asks for; omitted asks for none. No page sets it yet. */
  fifoPolicy?: NativeFifoPolicyIntent;
}

/** The FIFO policy a native create may ask for. */
// @sync-with: crates/server-core/src/protocol.rs
export interface NativeFifoPolicyIntent {
  selection: DraftSelectionPolicy;
  review_seconds: number;
}

/**
 * What became of the command a reattach asked about
 * (`Reconnected.pending_command`): its original result, never applied, or no
 * longer kept.
 */
// @sync-with: crates/server-core/src/protocol.rs
export type PendingCommandOutcome =
  | {
    type: "Committed";
    data: { prompt_id: FifoPromptId | null; view: DraftPlayerView; readings?: NativeDraftReadings };
  }
  | { type: "NotCommitted" }
  | { type: "ReceiptExpired" };

/** Every answer a start can get, in the server's spelling. */
const START_ADMISSIONS = ["Admitted", "WaitsForSeats", "PastLobby"] as const;

/** The answer a start gets from the pod's current state. */
// @sync-with: crates/server-core/src/protocol.rs `StartAdmission`
export type StartAdmission = (typeof START_ADMISSIONS)[number];

/** The lobby's start readiness: the reading the server's start check refuses on. */
// @sync-with: crates/server-core/src/protocol.rs `StartReadiness`
export interface StartReadiness {
  /** Every seat the server publishes as filled, ascending. */
  filled_seats: number[];
  start: StartAdmission;
}

/** What the host may do now, as the server serves it. */
// @sync-with: crates/server-core/src/protocol.rs `HostOffers`
export interface HostOffers {
  replace_seats: number[];
  override_matches: string[];
  /**
   * Every result the host may record now for each pairing in
   * `override_matches`, in the same order; absent on an offer an earlier
   * build saved.
   */
  override_results?: OverrideOffer[];
  /** The round the host's advance would open, present exactly when the server takes one now. */
  advance_round?: number;
}

/** One pairing the host may record a result for, with every winner the server takes for it now. */
// @sync-with: crates/server-core/src/protocol.rs `OverrideOffer`
export interface OverrideOffer {
  match_id: string;
  /** Each winning seat the server takes; `null` is a draw. */
  winner_seats: (number | null)[];
}

/** What the server publishes beside a native seat's view: the start readiness, and the host's offers on the host's seat alone. */
// @sync-with: crates/server-core/src/protocol.rs `NativeDraftReadings`
export interface NativeDraftReadings {
  start: StartReadiness;
  host_offers?: HostOffers;
}

/** What an accepted native draft command produced (`DraftCommandAccepted.result`). */
// @sync-with: crates/server-core/src/protocol.rs
export type DraftCommandResult =
  | {
    type: "Created";
    data: { draft_code: string; player_token: string; seat_index: number; stream_generation?: number };
  }
  | {
    type: "Joined";
    data: {
      draft_code: string;
      player_token: string;
      seat_index: number;
      view: DraftPlayerView;
      readings?: NativeDraftReadings;
      stream_generation?: number;
      server_now_ms?: number;
    };
  }
  | {
    type: "Reconnected";
    data: {
      view: DraftPlayerView;
      readings?: NativeDraftReadings;
      stream_generation?: number;
      pending_command?: PendingCommandOutcome;
      server_now_ms?: number;
    };
  }
  | {
    type: "Applied";
    data: {
      prompt_id: FifoPromptId | null;
      view: DraftPlayerView;
      readings?: NativeDraftReadings;
      server_now_ms?: number;
    };
  };

/** Why a native draft command was refused (`DraftCommandRefused.refusal`). */
// @sync-with: crates/server-core/src/protocol.rs
export type DraftCommandRefusal =
  | { type: "PasswordRequired" }
  | { type: "Rejected"; data: { reason: string } }
  | { type: "ResultUnsaved" };

/** The refusal of a native draft action whose bytes could not be saved before its send. */
function commandSaveError(): AdapterError {
  return new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, i18n.t("podError.recoverySave", { ns: "draft" }), true);
}

/**
 * The server's refusal of a replacement whose seat's match game has not
 * reported its result yet.
 */
// @sync-with: crates/server-core/src/draft_session.rs `REPLACE_WAITS_FOR_THE_SEATS_GAME`
export const REPLACE_WAITS_FOR_THE_SEATS_GAME = "this seat's match game has not reported its result yet";

/**
 * The player-visible error for a refused native draft command: the protected
 * pod's password text through `t()`, a replacement refused while its seat's
 * game runs as the pod's waiting-for-results text, or the server's reason as
 * written. A seat's durable action answered `ResultUnsaved` is resent, not
 * refused; any other command answered so reports that its result was not saved.
 */
function draftCommandRefusalError(refusal: DraftCommandRefusal): AdapterError {
  switch (refusal.type) {
    case "PasswordRequired":
      return new AdapterError(
        "PASSWORD_REQUIRED",
        i18n.t("lobbyView.passwordRequired", { ns: "multiplayer" }),
        true,
      );
    case "Rejected":
      if (refusal.data.reason === REPLACE_WAITS_FOR_THE_SEATS_GAME) {
        return new AdapterError("ACTION_REJECTED", i18n.t("podPhaseView.waitingResults", { ns: "draft" }), true);
      }
      return new AdapterError("ACTION_REJECTED", refusal.data.reason, true);
    case "ResultUnsaved":
      return commandSaveError();
    default:
      return assertNever(refusal);
  }
}

/**
 * What this adapter last heard about its seat's command stream from an
 * accepted create, join or reattach on its current socket. `unanswered` is
 * the command this adapter saved, or found saved at its fresh reattach, whose
 * answer it has not seen.
 */
type NativeSeatStream =
  | { kind: "unattached" }
  | { kind: "legacy" }
  | { kind: "granted"; generation: number; unanswered: NativeDraftCommand | null };

/** The refusal of an attachment result whose `stream_generation` is not a generation. */
function invalidSeatStreamError(): AdapterError {
  return new AdapterError("ACTION_REJECTED", "The server named an invalid draft command stream", false);
}

/** The resend delays of a durable action answered `ResultUnsaved`; the last repeats. */
const RESULT_UNSAVED_RESEND_MS = [1000, 2000, 4000, 8000] as const;

/** The prompt a saved action frame answers: a `Select`'s, `null` for every other action. */
function savedFramePrompt(frame: string): FifoPromptId | null {
  try {
    const action = (JSON.parse(frame) as { data?: { action?: { type?: unknown; data?: { prompt_id?: FifoPromptId } } } })
      .data?.action;
    return action?.type === "Select" ? action.data?.prompt_id ?? null : null;
  } catch {
    return null;
  }
}

/** Whether two saved commands are the same command of the same seat token. */
function sameNativeDraftCommand(left: NativeDraftCommand, right: NativeDraftCommand): boolean {
  return left.playerToken === right.playerToken
    && left.generation === right.generation
    && left.requestId === right.requestId;
}

/**
 * Only a server whose hello says `Full` hosts native drafts. Any other server
 * (a lobby-only one, or a hello with no recognizable mode) can answer a draft
 * command only with an uncorrelated `Error`, so no command could ever settle
 * there: it is refused before its setup frame is written.
 */
function draftHostRefusal(info: ServerInfo): AdapterError | null {
  if (info.mode === "Full") return null;
  return new AdapterError("WS_ERROR", i18n.t("podError.connection", { ns: "draft" }), false);
}

function draftSourceIntent(settings: CreateDraftSettings): DraftSourceIntent {
  return settings.source ?? {
    type: "Uniform",
    data: { set_codes: settings.setCodes ?? [] },
  };
}

/** Events emitted by ServerDraftAdapter for UI state updates. */
export type ServerDraftAdapterEvent =
  | { type: "serverHello"; info: ServerInfo; compatible: boolean }
  | { type: "waitingForPlayers" }
  | { type: "draftViewUpdated"; view: DraftPlayerView }
  /**
   * A view the shared classifier refused; emitted once the operation it answered has settled,
   * before that operation's caller resumes.
   */
  | { type: "incompatible"; failure: Draft27CompatibilityError }
  | {
    type: "matchStarting";
    matchId: string;
    fullKey: FullSessionKey;
    yourPlayer: PlayerId;
    /** The opponent's player in the Full game, as the server assigned it. */
    opponentPlayer: PlayerId;
    round: number;
    opponentName: string;
    gameCode: string;
  }
  | { type: "timerSync"; remainingMs: number }
  | { type: "draftOver"; standings: StandingEntry[] }
  | { type: "draftActionRejected"; reason: string }
  | { type: "gameStateUpdated"; state: GameState; events: GameEvent[]; legalResult: LegalActionsResult; logEntries?: GameLogEntry[] }
  /**
   * The accepted match ended: by the server's `GameOver`, or by its admitted
   * terminal delivery, whose final view it carries when one was delivered.
   */
  | { type: "gameOver"; winner: PlayerId | null; reason: string; fullKey: FullSessionKey; finalView?: GameState }
  /** The server released the terminal delivery of match `fullKey` once this seat retained it. */
  | { type: "terminalAcknowledged"; fullKey: FullSessionKey }
  | { type: "opponentDisconnected"; graceSeconds: number }
  | { type: "opponentReconnected" }
  | { type: "actionPendingChanged"; pending: boolean }
  | { type: "disconnected" }
  | { type: "reconnected" }
  | { type: "error"; message: string };

type ServerDraftAdapterEventListener = (event: ServerDraftAdapterEvent) => void;

/** The seat a server-hosted draft issued: what a reconnect presents to reclaim it. */
export interface NativeDraftCredential {
  draftCode: string;
  playerToken: string;
  seatIndex: number;
}

/** The state-bearing fields shared by the `GameStarted` and `StateUpdate` payloads. */
interface StateBearingPayload {
  state: GameState;
  state_revision?: number;
  legal_actions?: GameAction[];
  auto_pass_recommended?: boolean;
  end_continuous_effect_offers?: LegalActionsResult["endContinuousEffectOffers"];
  mana_payment_shortcut_actions?: GameAction[];
  spell_costs?: Record<string, ManaCost>;
  legal_actions_by_object?: Record<string, ObjectAction[]>;
  activation_block_reasons?: Record<string, AbilityBlockEntry[]>;
  viewer_interaction?: LegalActionsResult["viewerInteraction"];
  derived?: GameState["derived"];
}

type DraftInit = {
  resolve: () => void;
  reject: (error: Error) => void;
  /** The id the setup frame carries; only its own result settles this. */
  requestId: number;
} & (
  | { kind: "create" }
  | {
    kind: "reconnect";
    draftCode: string;
    playerToken: string;
    /** The command its `ReconnectDraft` asks about, once its frame is built. */
    asked: NativeDraftCommand | null;
  }
);

/**
 * An attachment's setup frame: ready at the call, or, for the reattach of a
 * seat this adapter has not attached, built once the seat's saved command has
 * been read.
 */
type AttachmentSetup =
  | { kind: "ready"; frame: unknown }
  | { kind: "freshReattach"; seat: NativeDraftCommandSeat; requestId: number };

/** The `ReconnectDraft` frame, asking about `asked` when it names a command. */
function reconnectDraftFrame(
  draftCode: string,
  playerToken: string,
  requestId: number,
  asked: NativeDraftCommand | null,
): unknown {
  return {
    type: "ReconnectDraft",
    data: {
      draft_code: draftCode,
      player_token: playerToken,
      request_id: requestId,
      ...(asked !== null
        ? { pending_command: { stream_generation: asked.generation, request_id: asked.requestId } }
        : {}),
    },
  };
}

type AttachmentOwner =
  | { type: "init"; init: DraftInit }
  | {
    type: "join";
    resolve: (view: DraftPlayerView) => void;
    reject: (error: Error) => void;
  };

/** The pending native draft command a correlated result answers. */
type DraftCommandOwner =
  | { kind: "init"; init: DraftInit }
  | {
    kind: "action";
    answers: DraftActionAnswer;
    prompt: FifoPromptId | null;
    /** The command saved before its send, on a seat holding a granted stream. */
    saved: NativeDraftCommand | null;
    /** The view displayed when the command was first answered `ResultUnsaved`. */
    unsaved: { displayed: DraftPlayerView | null } | null;
  }
  | { kind: "matchReattach" };

/** The accepted result a pending action expects: a join's seat, or an applied action. */
type DraftActionAnswer = "Joined" | "Applied";

/** The one accepted result kind each pending command accepts. */
function expectedResult(owner: DraftCommandOwner): DraftCommandResult["type"] {
  switch (owner.kind) {
    case "init":
      switch (owner.init.kind) {
        case "create":
          return "Created";
        case "reconnect":
          return "Reconnected";
        default:
          return assertNever(owner.init);
      }
    case "action":
      return owner.answers;
    case "matchReattach":
      return "Reconnected";
    default:
      return assertNever(owner);
  }
}

interface DraftAttachment {
  controller: AbortController;
  owner: AttachmentOwner;
  socket: PhaseSocketTransport | null;
}

interface PendingInteractionPreview {
  resolve: (preview: InteractionPreview) => void;
  reject: (error: Error) => void;
}

function fullSessionKeysEqual(
  left: FullSessionKey | null | undefined,
  right: FullSessionKey | null | undefined,
): boolean {
  return left !== null
    && left !== undefined
    && right !== null
    && right !== undefined
    && left.game_code === right.game_code
    && left.generation === right.generation;
}

/** The identity of the draft match whose `GameStarted` this adapter accepted. */
export interface NativeDraftMatchIdentity {
  matchId: string;
  fullKey: FullSessionKey;
  yourPlayer: PlayerId;
}

type NativeViewAdmission =
  | { ok: true; view: DraftPlayerView }
  | { ok: false; error: Draft27CompatibilityError };

/** Whether a received value says it is a FIFO view, whatever else it holds. */
function claimsFifoFlow(raw: unknown): boolean {
  return typeof raw === "object" && raw !== null && (raw as { flow?: unknown }).flow === "FifoAsync";
}

/**
 * The native route's only door for a view (a Joined, Reconnected or Applied
 * result, and `DraftStateUpdate`). A view that says it is FIFO is admitted only
 * whole: the seat's complete FIFO record (`draftViewSessionId`, the wire
 * validator), and a prompt, when it publishes one, for this seat and this
 * session. `seat` is the authenticated seat. Every other view, a FIFO view
 * that fails any part included, meets the shared classifier, which answers
 * `fifo_flow` for that one. An admitted view is cloned once, and that clone is
 * the one the adapter stores, emits and resolves; a refused view is never
 * cloned.
 */
function admitNativeDraftView(raw: DraftPlayerView, seat: number | null): NativeViewAdmission {
  if (claimsFifoFlow(raw)) {
    const sessionId = draftViewSessionId(raw);
    const prompt = sessionId === null ? null : draftViewPrompt(raw);
    const whole = sessionId !== null
      && (prompt === null || (prompt.seat === seat && prompt.session_id === sessionId));
    if (whole) return { ok: true, view: structuredClone(raw) };
  }
  const admission = classifyDraft27Compatibility(raw);
  return admission.ok ? { ok: true, view: structuredClone(raw) } : admission;
}

/** Whether a received value is a non-negative integer: a seat index, a round or a clock reading. */
function isNonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

/** Whether a received value is a list of seat indexes. */
function isSeatIndexList(value: unknown): value is number[] {
  return Array.isArray(value) && value.every(isNonNegativeInteger);
}

/** Whether a received value lists the results the host may record: each pairing's winners, `null` a draw. */
function isOverrideOfferList(value: unknown): value is OverrideOffer[] {
  return Array.isArray(value) && value.every((offer: unknown) => {
    if (typeof offer !== "object" || offer === null) return false;
    const { match_id: matchId, winner_seats: winners } = offer as { match_id?: unknown; winner_seats?: unknown };
    return typeof matchId === "string" && Array.isArray(winners)
      && winners.every((seat) => seat === null || isNonNegativeInteger(seat));
  });
}

/** Whether a received value is one of the server's start answers. */
function isStartAdmission(value: unknown): value is StartAdmission {
  return START_ADMISSIONS.some((admission) => admission === value);
}

/**
 * The readings a carrier holds beside its view, as a fresh copy, when they
 * have the server's shape; null when they are absent or have any other shape.
 * Readings never refuse their frame: a view keeps its own admission, and
 * readings that are not the server's read as absent, so nothing opens.
 */
function admitNativeDraftReadings(raw: unknown): NativeDraftReadings | null {
  if (typeof raw !== "object" || raw === null) return null;
  const { start, host_offers: offers } = raw as { start?: unknown; host_offers?: unknown };
  if (typeof start !== "object" || start === null) return null;
  const { filled_seats: filled, start: admission } = start as { filled_seats?: unknown; start?: unknown };
  if (!isSeatIndexList(filled) || !isStartAdmission(admission)) return null;
  const readiness: StartReadiness = { filled_seats: [...filled], start: admission };
  if (offers === undefined) return { start: readiness };
  if (typeof offers !== "object" || offers === null) return null;
  const {
    replace_seats: replace,
    override_matches: overrides,
    override_results: results,
    advance_round: advance,
  } = offers as {
    replace_seats?: unknown;
    override_matches?: unknown;
    override_results?: unknown;
    advance_round?: unknown;
  };
  if (!isSeatIndexList(replace) || !Array.isArray(overrides)
    || !overrides.every((matchId) => typeof matchId === "string")
    || (results !== undefined && !isOverrideOfferList(results))
    || (advance !== undefined && !isNonNegativeInteger(advance))) {
    return null;
  }
  const hostOffers: HostOffers = { replace_seats: [...replace], override_matches: [...overrides] };
  if (results !== undefined) {
    hostOffers.override_results = results.map(({ match_id, winner_seats }) => ({
      match_id,
      winner_seats: [...winner_seats],
    }));
  }
  if (advance !== undefined) hostOffers.advance_round = advance;
  return { start: readiness, host_offers: hostOffers };
}

/** Whether the seat attachment that admitted a view has ended. */
interface NativeSeatAttachment {
  ended: boolean;
}

/**
 * The server's clock reading a carrier held beside its view (`server_now_ms`,
 * in the domain of the view's deadlines), with the device's monotonic clock
 * (`performance.now()`) when the view was admitted.
 */
interface NativeDraftServerClock {
  readonly serverNowMs: number;
  readonly receivedAtMs: number;
}

/**
 * Each admitted view's one clone, with the readings and the server clock
 * reading it arrived with, and the attachment that admitted it.
 */
const admittedViews = new WeakMap<
  DraftPlayerView,
  {
    readonly readings: NativeDraftReadings | null;
    readonly clock: NativeDraftServerClock | null;
    readonly attachment: NativeSeatAttachment;
  }
>();

/**
 * The readings the server published beside `view`, when `view` is a clone this
 * route admitted with them and the seat attachment that admitted it has not
 * ended; null for any other view, a P2P view included.
 */
export function nativeDraftReadingsOf(view: DraftPlayerView): NativeDraftReadings | null {
  const admitted = admittedViews.get(view);
  return admitted !== undefined && !admitted.attachment.ended ? admitted.readings : null;
}

/**
 * Whether `view` is a clone this route admitted under a seat attachment that
 * has since ended: its seat's socket closed, so the connection-lost screen
 * stands until a later attachment's view arrives.
 */
export function nativeDraftAttachmentEnded(view: DraftPlayerView): boolean {
  return admittedViews.get(view)?.attachment.ended ?? false;
}

/**
 * The server's clock now, estimated for `view`: the reading the server sent
 * beside it plus the device's monotonic time elapsed since it arrived
 * (`monotonicNowMs` is a `performance.now()` reading), so a skewed wall clock
 * never moves it. Null when `view` arrived with no reading: a P2P view, a
 * native view from a server that sends none, or a clone this route did not
 * admit. The reading outlives its attachment, since the server's clock does
 * not depend on the socket.
 */
export function nativeDraftServerNowMs(view: DraftPlayerView, monotonicNowMs: number): number | null {
  const clock = admittedViews.get(view)?.clock ?? null;
  if (clock === null) return null;
  return clock.serverNowMs + Math.max(0, monotonicNowMs - clock.receivedAtMs);
}

/**
 * A carrier's view through the route's one door (`admitNativeDraftView`),
 * recorded with the readings and the server clock reading it arrived with,
 * and the attachment that admitted it. A reading that is not a non-negative
 * integer records no clock. A refused view has no clone, so nothing is
 * recorded for it.
 */
function admitNativeDraftPublication(
  rawView: DraftPlayerView,
  rawReadings: unknown,
  rawServerNowMs: unknown,
  seat: number | null,
  attachment: NativeSeatAttachment,
): NativeViewAdmission {
  const admission = admitNativeDraftView(rawView, seat);
  if (!admission.ok) return admission;
  const clock = isNonNegativeInteger(rawServerNowMs)
    ? { serverNowMs: rawServerNowMs, receivedAtMs: performance.now() }
    : null;
  admittedViews.set(admission.view, { readings: admitNativeDraftReadings(rawReadings), clock, attachment });
  return admission;
}

/**
 * A legacy status's place in core's transitions within one round: a pick or a
 * pause inside `Drafting`, then deckbuilding, the round's match, its results,
 * and the `Pairing` that `AdvanceRound` opens in the same round before
 * `GeneratePairings` moves to the next. A legacy view never carries `Review`
 * (the shared classifier refuses it); it ranks with `Drafting`.
 */
function legacyStatusRank(status: DraftStatus): number {
  switch (status) {
    case "Lobby":
      return 0;
    case "Drafting":
    case "Paused":
    case "Review":
      return 1;
    case "Deckbuilding":
      return 2;
    case "MatchInProgress":
      return 3;
    case "RoundComplete":
      return 4;
    case "Pairing":
      return 5;
    case "Complete":
    case "Abandoned":
      return 6;
    default:
      return assertNever(status);
  }
}

/**
 * The view this adapter displays once `candidate` is admitted: `candidate`, or
 * the one already displayed. Two monotone policies, one per flow. FIFO: the
 * same session's revision, never older. Legacy: `(current_round, status
 * rank)`, never lower; an equal key (a pick inside `Drafting`) is displayed,
 * since the legacy server publishes in order. A seat's session and flow never
 * change on one adapter, so a view of another session or flow is not
 * displayed. With nothing displayed yet, the candidate is.
 */
function laterNativeDraftView(displayed: DraftPlayerView | null, candidate: DraftPlayerView): DraftPlayerView {
  if (displayed === null) return candidate;
  if (displayed.flow === "FifoAsync" || candidate.flow === "FifoAsync") {
    if (displayed.flow !== "FifoAsync" || candidate.flow !== "FifoAsync") return displayed;
    if (candidate.fifo.state.session_id !== displayed.fifo.state.session_id) return displayed;
    return candidate.fifo.state.revision >= displayed.fifo.state.revision ? candidate : displayed;
  }
  if (candidate.current_round !== displayed.current_round) {
    return candidate.current_round > displayed.current_round ? candidate : displayed;
  }
  return legacyStatusRank(candidate.status) >= legacyStatusRank(displayed.status) ? candidate : displayed;
}

export interface ServerDraftAdapterOptions {
  /**
   * Supplies the negotiated StateCodecV1 decoder session for an attachment.
   * `undefined` uses the shared engine only if already ready, otherwise starts
   * with snapshots while it warms in the background. Explicit providers retain
   * bounded preparation and may wait for startup. `null` keeps snapshot-only
   * delivery with no newly introduced await before the handshake.
   */
  stateCodecSessionProvider?: StateCodecSessionProvider | null;
}

// ── ServerDraftAdapter ──────────────────────────────────────────────────

/**
 * WebSocket-backed adapter that handles the full server-hosted draft
 * lifecycle: lobby, picking, deckbuilding, match play (via EngineAdapter),
 * between-rounds, and completion — all over a single WebSocket connection.
 *
 * Follows the WebSocketAdapter pattern (openPhaseSocket handshake, phase-
 * gated handleMessage dispatch, promise-based submitAction). Draft-specific
 * messages (DraftCommandAccepted, DraftStateUpdate, DraftMatchStart, etc.) are
 * handled alongside the standard game messages (GameStarted, StateUpdate,
 * GameOver, etc.) based on the current `phase`.
 *
 * Per D-05: single adapter, single socket, full lifecycle.
 * Per T-59-09: does NOT send ReportMatchResult on GameOver — server
 * handles match result reporting automatically.
 *
 * Every native draft command (create, join, reconnect, each draft action --
 * `StartDraft`, `Pick`, `PickWithDraftEffect`, `Select`, `SharedStackDecision`,
 * `SubmitDeck` and the host's `ReplaceSeatWithBot`, `AdvanceRound`,
 * `ReportMatchResult` and `Control` (pause, resume) -- and a match
 * transition's reattach) carries a request id
 * this adapter mints, and settles only on the `DraftCommandAccepted` or
 * `DraftCommandRefused` that carries that id, on the socket the command was
 * written on, and only with the result kind the command expects; a `Select`
 * settles only on an `Applied` echoing its prompt. An unsolicited
 * `DraftStateUpdate`, a peer's broadcast, an `Error`, a `RequestRejected`, another socket's frame
 * or another command's result settles nothing, and a result no pending
 * command owns changes nothing. Every view a result or update carries is
 * admitted (`admitNativeDraftView`) before any effect, and the display only
 * moves forward (`laterNativeDraftView`).
 * A new attachment supersedes pending initialization and cancels an attachment
 * whose setup has not been sent; setup-sent draft actions retain their replies.
 * A refusal rejects its command without retiring the transport: the seat may
 * already be reattached and later updates remain valid. A reconnect candidate
 * is adopted on its positive bootstrap or on its own refusal
 * (`SetupConfirmation`), so the refusal is dispatched on the adopted candidate;
 * an `Error`, a close, an abort or no answer within
 * `SETUP_CONFIRMATION_TIMEOUT_MS` retires it and its incumbent. A server whose
 * hello does not say `Full` hosts no drafts and is sent no command. Create and
 * Join impose no setup-response deadline; a silent server can leave them
 * pending.
 */
export class ServerDraftAdapter implements EngineAdapter {
  // ── Draft-phase state ──────────────────────────────────────────────
  private phase: DraftPhase = "lobby";
  private draftCode: string | null = null;
  private draftToken: string | null = null;
  private seatIndex: number | null = null;
  private draftView: DraftPlayerView | null = null;

  // ── Game-phase state ───────────────────────────────────────────────
  /**
   * The single cached engine pair, rebuilt (and re-stamped) once per inbound
   * state-bearing message — same pattern as the P2P guest / ws adapters, so
   * `getState`/`getLegalActions` can never straddle two updates.
   */
  private snapshot: EngineSnapshot | null = null;
  /** The transport whose frame produced {@link snapshot}; null when there is none. */
  private snapshotSource: PhaseSocketTransport | null = null;
  /** Newest applied server state revision; an older Full must not replace it. */
  private cachedStateRevision: number | null = null;
  private _playerId: PlayerId | null = null;
  private activeMatchId: string | null = null;
  private _gameCode: string | null = null;
  /** Full match lifetime announced by DraftMatchStart. */
  private activeFullKey: FullSessionKey | null = null;
  /** Full match lifetime whose matching GameStarted has been accepted. */
  private acceptedFullKey: FullSessionKey | null = null;
  /** Only this socket's accepted GameStarted authorizes new game requests. */
  private acceptedGameSocket: PhaseSocketTransport | null = null;
  /**
   * The Full player token the accepted match's `GameStarted` carried: the
   * seat's credential for that match alone, held in memory and cleared with
   * the accepted key.
   */
  private acceptedMatchToken: string | null = null;
  /** The match lifetime a concession was last sent for; a second one is not sent for it. */
  private matchConcedeSentFor: FullSessionKey | null = null;

  // ── Infrastructure ─────────────────────────────────────────────────
  private ws: PhaseSocketTransport | null = null;
  /** Current and retired transports remain owned until their permitted replies settle. */
  private readonly sockets = new Set<PhaseSocketTransport>();
  private readonly submission = new SubmissionSlot();
  private nextManaPaymentPreviewRequestId = 1;
  // Each pending preview records the socket it was sent on, so a retired
  // socket's close settles only its own previews.
  private pendingManaPaymentPreviews = new Map<
    number,
    {
      socket: PhaseSocketTransport;
      resolve: (sourceIds: ObjectId[]) => void;
      reject: (error: Error) => void;
    }
  >();
  private pendingInteractionPreviews = new Map<
    PhaseSocketTransport,
    Map<string, PendingInteractionPreview>
  >();
  private draftResolve: ((view: DraftPlayerView) => void) | null = null;
  private draftReject: ((error: Error) => void) | null = null;
  // Meaningful only while the callback pair owns an action.
  private draftActionStage: "PreparingDeck" | "SavingCommand" | "AwaitingReply" = "AwaitingReply";
  private draftActionSocket: PhaseSocketTransport | null = null;
  /**
   * The id and expected result of the action the pair owns, once its frame is
   * built, with the prompt it was sent for (`null` for every action but `Select`)
   * and, on a seat holding a granted stream, the command saved before its send.
   * `unsaved` records the view displayed at the command's first `ResultUnsaved`
   * answer, and is never overwritten: the original result a resend is answered
   * with is not displayed over a view received after that answer.
   */
  private draftActionCommand: {
    requestId: number;
    answers: DraftActionAnswer;
    prompt: FifoPromptId | null;
    saved: NativeDraftCommand | null;
    unsaved: { displayed: DraftPlayerView | null } | null;
  } | null = null;
  /** The seat's command stream as this adapter last heard it. */
  private seatStream: NativeSeatStream = { kind: "unattached" };
  /**
   * The seat attachment views are admitted under. It ends where the seat's
   * current socket closes (the `disconnected` event), and a later attachment
   * of this adapter takes a new one.
   */
  private seatAttachment: NativeSeatAttachment = { ended: false };
  /** The canonical form of the server URL, under which this seat's commands are saved. */
  private readonly commandEndpoint: string | null;
  /** The pending resend of a durable action answered `ResultUnsaved`. */
  private resultUnsavedResend: { timer: ReturnType<typeof setTimeout>; attempt: number } | null = null;
  /**
   * The reattach a match transition wrote (`DraftMatchStart`), with the socket
   * it was written on. It has no caller; its own result installs its view.
   */
  private matchReattach: { requestId: number; socket: PhaseSocketTransport } | null = null;
  /** The next native draft command id: one counter per adapter, never reused. */
  private nextDraftRequestId = 1;
  private pendingInit: DraftInit | null = null;
  private unfinishedAttachment: DraftAttachment | null = null;
  /**
   * The reattach whose interval is open (ReconnectDraft written, the server's
   * answer not yet received). While it is, the current socket is the incumbent
   * and the server may already route the draft seat to the candidate.
   */
  private confirmingAttachment: DraftAttachment | null = null;
  /**
   * A match transition the incumbent saw while `confirmingAttachment` was open
   * and left to that reattach. If the reattach's setup turns out not to have
   * been written, the kept incumbent still owns the seat and sends it itself.
   */
  private deferredMatchReattach: DraftAttachment | null = null;
  private listeners: ServerDraftAdapterEventListener[] = [];
  private pingInterval: ReturnType<typeof setInterval> | null = null;
  private disposed = false;
  /**
   * The revision of the newest create, join or reconnect. Each allocates one
   * before awaiting the workspace policy; a newer attempt or `dispose`
   * supersedes it, and a superseded attempt never attaches.
   */
  private attachmentAttempt = 0;
  private _serverInfo: ServerInfo | null = null;
  /** Undefined uses the best-effort shared default; explicit providers prepare before dialing. */
  private readonly stateCodecProvider: StateCodecSessionProvider | null | undefined;
  /**
   * Application-bootstrap authority and recovery state for the current socket,
   * published when its attachment's socket is adopted. A new draft match resets
   * the bootstrap to pending; only an accepted GameStarted completes it.
   */
  private readonly stateCodec = new StateCodecAttachment();
  /** The socket the in-flight game command was sent on, if any. */
  private submissionSocket: PhaseSocketTransport | null = null;
  /** Full match lifetime owning the command, independent of later match bootstraps. */
  private submissionFullKey: FullSessionKey | null = null;
  /** True once this claim was handed to the transport for the owning match. */
  private submissionSent = false;

  constructor(
    private readonly serverUrl: string,
    options: ServerDraftAdapterOptions = {},
  ) {
    this.stateCodecProvider = options.stateCodecSessionProvider;
    this.commandEndpoint = canonicalNativeDraftEndpoint(serverUrl);
  }

  // ── Public accessors ───────────────────────────────────────────────

  get currentPhase(): DraftPhase {
    return this.phase;
  }

  get playerId(): PlayerId | null {
    return this._playerId;
  }

  get gameCode(): string | null {
    return this._gameCode;
  }

  get currentDraftView(): DraftPlayerView | null {
    return this.draftView;
  }

  get currentMatchId(): string | null {
    return this.activeMatchId;
  }

  /**
   * The match `DraftMatchStart` announced, once that match's own `GameStarted`
   * was accepted (its full key), with the game seat the server assigned; null
   * before then.
   */
  get currentMatchIdentity(): NativeDraftMatchIdentity | null {
    if (this.activeMatchId === null || this._playerId === null || this.activeFullKey === null
      || !fullSessionKeysEqual(this.acceptedFullKey, this.activeFullKey)) return null;
    return { matchId: this.activeMatchId, fullKey: this.activeFullKey, yourPlayer: this._playerId };
  }

  /**
   * The accepted match's Full key with the player token its `GameStarted`
   * carried: what the terminal bootstrap takes to return that match's result
   * after a lost delivery. Null while no match is accepted or none was sent.
   */
  get currentMatchCredential(): NativeDraftMatchCredential | null {
    const identity = this.currentMatchIdentity;
    if (identity === null || this.acceptedMatchToken === null) return null;
    return { fullKey: identity.fullKey, fullToken: this.acceptedMatchToken };
  }

  /** The seat this adapter holds, or null until it holds all of it. */
  get credential(): NativeDraftCredential | null {
    if (this.draftCode === null || this.draftToken === null || this.seatIndex === null) return null;
    return { draftCode: this.draftCode, playerToken: this.draftToken, seatIndex: this.seatIndex };
  }

  getServerInfo(): ServerInfo | null {
    return this._serverInfo;
  }

  // ── Event subscription ─────────────────────────────────────────────

  onEvent(listener: ServerDraftAdapterEventListener): () => void {
    this.listeners.push(listener);
    return () => {
      this.listeners = this.listeners.filter((l) => l !== listener);
    };
  }

  private emit(event: ServerDraftAdapterEvent): void {
    noteAdapterEvent(event);
    for (const listener of this.listeners) {
      listener(event);
    }
  }

  // ── EngineAdapter interface ────────────────────────────────────────

  async initialize(): Promise<void> {
    // No-op — draft lifecycle is driven by createDraft / joinDraft.
    return Promise.resolve();
  }

  async initializeGame(): Promise<SubmitResult> {
    // Server handles game initialization during DraftMatchStart.
    return { events: [] };
  }

  async submitAction(action: GameAction, _actor: PlayerId): Promise<SubmitResult> {
    this.assertNoPendingSubmission();
    if (this.phase !== "match") {
      throw new AdapterError("PHASE_ERROR", "Not in a match phase", false);
    }
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, "WebSocket not connected", false);
    }
    this.assertGameReady(this.ws, this.activeFullKey);

    return this.submitGameFrame(
      { type: "Action", data: { action } },
      new AdapterError("WS_CLOSED", "Failed to send action", true),
    );
  }

  async submitInteraction(
    submission: InteractionSubmission,
    _actor: PlayerId,
  ): Promise<SubmitResult> {
    this.assertNoPendingSubmission();
    if (this.phase !== "match") {
      throw new AdapterError("PHASE_ERROR", "Not in a match phase", false);
    }
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, "WebSocket not connected", false);
    }
    this.assertGameReady(this.ws, this.activeFullKey);

    return this.submitGameFrame(
      { type: "Interaction", data: { submission } },
      new AdapterError("WS_CLOSED", "Failed to send interaction", true),
    );
  }

  /** The match concession is the draft server's forfeit of the whole match, sent on the seat's game socket. */
  readonly supportsMatchConcede = true;

  /**
   * Concedes the accepted match: writes `ConcedeMatch` on the socket that
   * accepted it, once per match lifetime. Sends nothing when that socket may
   * not act for the match (no accepted `GameStarted`, a closed or replaced
   * socket, a reattach interval open). An `Error` from the server while that
   * match is still accepted, its answer to a concession it refused, lets the
   * next press send again.
   */
  sendMatchConcede(): void {
    const socket = this.ws;
    const key = this.acceptedFullKey;
    if (key === null || socket === null || socket.readyState !== WebSocket.OPEN
      || this.confirmingAttachment !== null || !this.isGameReady(socket, this.activeFullKey)) return;
    if (this.matchConcedeSentFor !== null && sameFullSessionKey(this.matchConcedeSentFor, key)) return;
    if (this.send({ type: "ConcedeMatch" }, socket)) this.matchConcedeSentFor = key;
  }

  /** Whether `socket` is the current socket and accepted the match `ownerKey` names, which is the announced one. */
  private isGameReady(
    socket: PhaseSocketTransport | null,
    ownerKey: FullSessionKey | null,
  ): boolean {
    return socket !== null && socket === this.ws && this.acceptedGameSocket === socket
      && fullSessionKeysEqual(ownerKey, this.activeFullKey)
      && fullSessionKeysEqual(this.acceptedFullKey, ownerKey);
  }

  private assertGameReady(
    socket: PhaseSocketTransport | null,
    ownerKey: FullSessionKey | null,
  ): void {
    if (this.isGameReady(socket, ownerKey)) return;
    throw new AdapterError(
      AdapterErrorCode.ACTION_NOT_SENT,
      "This connection has not accepted the current draft match; the request was not sent.",
      true,
    );
  }

  private assertNoPendingSubmission(): void {
    this.stateCodec.assertNotRecovering();
    this.assertNoReattachInterval();
    if (this.submission.occupied) {
      throw new AdapterError(
        AdapterErrorCode.ACTION_NOT_SENT,
        "Another game submission is pending; this submission was not sent.",
        true,
      );
    }
  }

  private submitGameFrame(frame: object, sendFailure: AdapterError): Promise<SubmitResult> {
    return new Promise<SubmitResult>((resolve, reject) => {
      // Claim before emitting: event listeners run synchronously and may submit
      // again while handling actionPendingChanged.
      const submission = this.submission.claim(
        resolve,
        reject,
        this._serverInfo?.commandCorrelation === "CommandIdV1",
      );
      // Bind the claimed socket and its owning match together BEFORE any
      // listener can run: a synchronous match change must not bless this
      // command with the replacement match.
      const claimedSocket = this.ws;
      const claimedKey = this.activeFullKey;
      this.submissionSocket = claimedSocket;
      this.submissionFullKey = claimedKey;
      this.submissionSent = false;
      try {
        this.emit({ type: "actionPendingChanged", pending: true });
      } catch (error) {
        if (this.submission.release(submission)) {
          this.submissionSocket = null;
          this.submissionFullKey = null;
          this.retireIdleSockets();
        }
        reject(error instanceof Error ? error : new Error(String(error)));
        return;
      }
      // A synchronous listener may close/dispose the adapter or otherwise
      // settle this slot. Do not send after that owner has been released.
      if (!this.submission.owns(submission)) return;
      try {
        // Pending notifications may synchronously announce another match.
        // Never stamp or send with authority revoked by that reentry.
        this.assertGameReady(claimedSocket, claimedKey);
      } catch (error) {
        // Only an owned slot is ours to release; a listener that already
        // settled it keeps its own outcome and notification.
        if (this.submission.release(submission)) {
          this.submissionSocket = null;
          this.submissionFullKey = null;
          this.submissionSent = false;
          this.retireIdleSockets();
          this.emit({ type: "actionPendingChanged", pending: false });
        }
        reject(error instanceof Error ? error : new Error(String(error)));
        return;
      }
      // From here the frame leaves this adapter, so a later match revocation
      // must settle the caller instead of leaving the slot fenced.
      this.submissionSent = true;
      const failure = this.trySend(this.submission.stamp(frame, submission));
      if (failure === null) return;
      // Settled before either announcement, so a throwing listener cannot
      // strand the slot or the pending indicator's owner.
      if (this.submission.release(submission)) {
        this.submissionSocket = null;
        this.submissionFullKey = null;
        this.submissionSent = false;
        this.retireIdleSockets();
        reject(sendFailure);
        this.emit({ type: "actionPendingChanged", pending: false });
      }
      this.emit({ type: "error", message: failure });
    });
  }

  async previewManaPayment(action: GameAction, _actor: PlayerId): Promise<ObjectId[]> {
    if (this.phase !== "match") {
      throw new AdapterError("PHASE_ERROR", "Not in a match phase", false);
    }
    const socket = this.ws;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      throw new AdapterError("WS_ERROR", "WebSocket not connected", false);
    }
    this.assertGameReady(socket, this.activeFullKey);

    const requestId = this.nextManaPaymentPreviewRequestId++;
    return new Promise<ObjectId[]>((resolve, reject) => {
      this.pendingManaPaymentPreviews.set(requestId, { socket, resolve, reject });
      if (!this.send({ type: "PreviewManaPayment", data: { request_id: requestId, action } })) {
        this.pendingManaPaymentPreviews.delete(requestId);
        reject(new AdapterError("WS_CLOSED", "Failed to send mana-payment preview", true));
        this.retireIdleSockets();
      }
    });
  }

  async previewInteraction(
    request: InteractionPreviewRequest,
    _actor: PlayerId,
  ): Promise<InteractionPreview> {
    if (this.phase !== "match") {
      throw new AdapterError("PHASE_ERROR", "Not in a match phase", false);
    }
    const socket = this.ws;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      throw new AdapterError("WS_ERROR", "WebSocket not connected", false);
    }
    this.assertGameReady(socket, this.activeFullKey);

    return new Promise<InteractionPreview>((resolve, reject) => {
      let previews = this.pendingInteractionPreviews.get(socket);
      if (!previews) {
        previews = new Map<string, PendingInteractionPreview>();
        this.pendingInteractionPreviews.set(socket, previews);
      }
      previews.set(request.requestId, { resolve, reject });
      // `request` is forwarded VERBATIM — no field is read, reshaped or rebuilt.
      if (!this.send({ type: "PreviewInteraction", data: { request } })) {
        this.takeInteractionPreview(socket, request.requestId);
        reject(new AdapterError("WS_CLOSED", "Failed to send interaction preview", true));
        this.retireIdleSockets();
      }
    });
  }

  async getState(): Promise<GameState> {
    if (!this.snapshot) {
      throw new AdapterError("WS_ERROR", "No game state available", false);
    }
    return this.snapshot.state;
  }

  async getLegalActions(): Promise<LegalActionsResult> {
    return this.snapshot?.legalResult ?? EMPTY_LEGAL_ACTIONS;
  }

  async getSnapshot(): Promise<EngineSnapshot> {
    if (!this.snapshot) {
      throw new AdapterError("WS_ERROR", "No game state available", false);
    }
    return this.snapshot;
  }

  /** Rebuild the cached pair from an inbound state-bearing message, stamping
   *  it with a fresh globally-monotonic seq at arrival. */
  private cacheSnapshot(
    state: GameState,
    legalResult: LegalActionsResult,
    source: PhaseSocketTransport,
  ): EngineSnapshot {
    this.snapshot = { state, legalResult, seq: nextSnapshotSeq() };
    this.snapshotSource = source;
    return this.snapshot;
  }

  /** Drop the cached pair together with the record of which transport produced it. */
  private clearSnapshot(): void {
    this.snapshot = null;
    this.snapshotSource = null;
    this.cachedStateRevision = null;
  }

  /** Turn a state-bearing payload into the pair {@link cacheSnapshot} stores. */
  private static snapshotPair(
    data: StateBearingPayload,
  ): { state: GameState; legalResult: LegalActionsResult } {
    return {
      state: { ...data.state, derived: data.derived ?? data.state.derived },
      legalResult: {
        actions: data.legal_actions ?? [],
        autoPassRecommended: data.auto_pass_recommended ?? false,
        endContinuousEffectOffers: data.end_continuous_effect_offers ?? [],
        manaPaymentShortcutActions: data.mana_payment_shortcut_actions ?? [],
        spellCosts: data.spell_costs,
        legalActionsByObject: data.legal_actions_by_object,
        activationBlockReasons: data.activation_block_reasons,
        viewerInteraction: data.viewer_interaction,
      },
    };
  }

  restoreState(): void {
    throw new AdapterError("WASM_ERROR", "Undo not supported in server draft", false);
  }

  // ── Draft lifecycle methods ────────────────────────────────────────

  /**
   * Prepare the draft engine's workspace policy before an attachment can
   * deliver its first view (awaiting only while it is unprepared). The
   * returned check is run synchronously with the attachment that follows: it
   * confirms this attempt is still the adapter's newest (a later attempt or
   * `dispose` supersedes it) and the caller's owner is still current. A stale attempt rejects there,
   * before it claims a request, writes a credential or opens a socket.
   */
  private beginAttachmentAttempt(isOwnerCurrent?: () => boolean): {
    prepared: Promise<void> | null;
    assertCurrent(): void;
  } {
    const attempt = ++this.attachmentAttempt;
    return {
      prepared: workspacePolicyPrepared() ? null : prepareWorkspacePolicy(),
      assertCurrent: () => {
        if (attempt !== this.attachmentAttempt || (isOwnerCurrent !== undefined && !isOwnerCurrent())) {
          throw new AdapterError("WS_CLOSED", "Draft attachment was superseded before it opened", true);
        }
      },
    };
  }

  async createDraft(settings: CreateDraftSettings, isOwnerCurrent?: () => boolean): Promise<void> {
    if (!isValidWebSocketUrl(this.serverUrl)) {
      throw new AdapterError("WS_ERROR", "Invalid WebSocket URL", false);
    }
    const attempt = this.beginAttachmentAttempt(isOwnerCurrent);
    if (attempt.prepared) await attempt.prepared;
    attempt.assertCurrent();
    return new Promise<void>((resolve, reject) => {
      const requestId = this.mintDraftRequestId();
      this.beginAttachment({ type: "init", init: { kind: "create", requestId, resolve, reject } }, { kind: "ready", frame: {
        type: "CreateDraftWithSettings",
        data: {
          display_name: settings.displayName,
          source: draftSourceIntent(settings),
          kind: settings.kind,
          public: settings.public,
          password: settings.password ?? null,
          timer_seconds: settings.timerSeconds ?? null,
          tournament_format: settings.tournamentFormat,
          pod_policy: settings.podPolicy,
          pod_size: settings.podSize,
          // Absent is the wire's one spelling of "no FIFO policy".
          ...(settings.fifoPolicy !== undefined ? { fifo_policy: settings.fifoPolicy } : {}),
          request_id: requestId,
        },
      } });
    });
  }

  /** Mints the next native draft command id: distinct and increasing per adapter. */
  private mintDraftRequestId(): number {
    return this.nextDraftRequestId++;
  }

  /**
   * The reattach interval is open: a seat-bound request on the incumbent would
   * meet the server's draft-seat authority refusal once the candidate owns the
   * seat, so it is not sent. Gated: game commands (`assertNoPendingSubmission`),
   * picks, shared-stack decisions and deck submissions (also rechecked when deck
   * preparation finishes). The same typed, localized refusal as during codec
   * recovery.
   */
  private assertNoReattachInterval(): void {
    if (this.confirmingAttachment !== null) {
      throw new AdapterError(
        AdapterErrorCode.ACTION_NOT_SENT,
        i18n.t("stateCodec.reconnectSubmissionNotSent"),
        true,
      );
    }
  }

  /**
   * Claim the single `draftResolve`/`draftReject` pair for one action.
   *
   * THE PAIR IS ONE SLOT, AND EVERY ACTION WANTED IT. `joinDraft`, `submitPick`,
   * `submitSharedStackDecision` and `submitDeck` each assigned straight into it.
   * A second action overwrote the first's callbacks, and the next
   * `DraftStateUpdate` resolved only the survivor and nulled both -- so the
   * first caller's promise never settled at all. Not a lost result: a
   * permanently pending `await`, with whatever UI awaited it stuck behind it.
   *
   * Still single-flight now that each action carries its own request id and
   * settles only on its own result: these actions are user-initiated and
   * mutually exclusive by phase, and one slot keeps one pending answer per
   * adapter. The refusal is explicit and immediate, which is the part that
   * matters -- the caller learns now instead of awaiting forever.
   *
   * The callback pair is the pending authority; settlement clears it together
   * with its socket owner before retiring an otherwise idle attachment.
   *
   * `replySocket` is the socket the action's reply can arrive on: the current
   * one for an action written there, none yet for a join, whose own candidate
   * binds it at its handshake (`attachSocket`), so no other socket's close or
   * error settles it.
   */
  private claimDraftAction(
    action: string,
    resolve: (view: DraftPlayerView) => void,
    reject: (error: Error) => void,
    stage: "PreparingDeck" | "AwaitingReply" = "AwaitingReply",
    replySocket: PhaseSocketTransport | null = this.ws,
  ): boolean {
    if (this.draftResolve !== null || this.draftReject !== null) {
      reject(new AdapterError(
        "PHASE_ERROR",
        `Another draft action is still in flight; ${action} was not sent`,
        false,
      ));
      return false;
    }
    this.draftResolve = resolve;
    this.draftReject = reject;
    this.draftActionStage = stage;
    this.draftActionSocket = replySocket;
    return true;
  }

  async joinDraft(
    draftCode: string,
    displayName: string,
    password?: string,
    isOwnerCurrent?: () => boolean,
  ): Promise<DraftPlayerView> {
    const attempt = this.beginAttachmentAttempt(isOwnerCurrent);
    if (attempt.prepared) await attempt.prepared;
    attempt.assertCurrent();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("JoinDraft", resolve, reject, "AwaitingReply", null)) return;

      if (!isValidWebSocketUrl(this.serverUrl)) {
        this.settleDraftAction(new AdapterError("WS_ERROR", "Invalid WebSocket URL", false));
        return;
      }

      const requestId = this.mintDraftRequestId();
      this.draftActionCommand = { requestId, answers: "Joined", prompt: null, saved: null, unsaved: null };
      this.beginAttachment({ type: "join", resolve, reject }, { kind: "ready", frame: {
        type: "JoinDraftWithPassword",
        data: {
          draft_code: draftCode,
          display_name: displayName,
          password: password ?? null,
          request_id: requestId,
        },
      } });
    });
  }

  /** One legacy pick step: every card it takes, in one `Pick`. */
  async submitPick(cardInstanceIds: readonly string[]): Promise<DraftPlayerView> {
    this.assertDraftActionReady();
    this.assertNoneAlreadyOwned(cardInstanceIds);
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("Pick", resolve, reject)) return;
      this.sendDraftAction(this.draftCode, {
        type: "Pick",
        data: { seat: this.seatIndex, card_instance_ids: [...cardInstanceIds] },
      });
    });
  }

  /**
   * One legacy pick that uses a draft-effect card (Cogwork Librarian: "As you
   * draft a card, you may draft an additional card from that booster pack. If
   * you do, put this card into that booster pack."). The legacy reducer's own
   * rule decides how many cards it takes.
   */
  async submitPickWithDraftEffect(
    effectCardInstanceId: string,
    cardInstanceIds: readonly string[],
  ): Promise<DraftPlayerView> {
    this.assertDraftActionReady();
    this.assertNoneAlreadyOwned(cardInstanceIds);
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("PickWithDraftEffect", resolve, reject)) return;
      this.sendDraftAction(this.draftCode, {
        type: "PickWithDraftEffect",
        data: {
          seat: this.seatIndex,
          effect_card_instance_id: effectCardInstanceId,
          card_instance_ids: [...cardInstanceIds],
        },
      });
    });
  }

  /** Starts the pod. The server authorizes its creator's seat only. */
  async startDraft(): Promise<DraftPlayerView> {
    this.assertDraftActionReady();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("StartDraft", resolve, reject)) return;
      this.sendDraftAction(this.draftCode, { type: "StartDraft" });
    });
  }

  /**
   * Seats a bot in `seat`. The server authorizes its creator's seat only;
   * core names the bot seat, so no name is sent.
   */
  async replaceSeatWithBot(seat: number): Promise<DraftPlayerView> {
    return this.sendHostCommand("ReplaceSeatWithBot", { type: "ReplaceSeatWithBot", data: { seat } });
  }

  /** Opens the next round of a Casual pod. */
  async advanceRound(): Promise<DraftPlayerView> {
    return this.sendHostCommand("AdvanceRound", { type: "AdvanceRound" });
  }

  /** Records `winnerSeat` (null for a draw) as the result of `matchId`. */
  async overrideMatchResult(matchId: string, winnerSeat: number | null): Promise<DraftPlayerView> {
    return this.sendHostCommand("ReportMatchResult", {
      type: "ReportMatchResult",
      data: { match_id: matchId, winner_seat: winnerSeat },
    });
  }

  /** Pauses a FIFO pod, as core's `Control`. */
  async requestPause(): Promise<DraftPlayerView> {
    return this.sendHostCommand("Control", {
      type: "Control",
      data: { control: { type: "Pause", reason: "PausedByHost" } },
    });
  }

  /** Resumes a paused FIFO pod, as core's `Control`. */
  async requestResume(): Promise<DraftPlayerView> {
    return this.sendHostCommand("Control", { type: "Control", data: { control: { type: "Resume" } } });
  }

  /** One host command on the draft action slot, with no prompt. */
  private sendHostCommand(name: string, action: unknown): Promise<DraftPlayerView> {
    this.assertDraftActionReady();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction(name, resolve, reject)) return;
      this.sendDraftAction(this.draftCode, action);
    });
  }

  /**
   * One FIFO selection on the prompt it was composed for: the four fields the
   * engine accepts, verbatim, for this seat. It settles only on an `Applied`
   * that echoes that prompt.
   */
  async select(selection: LocalFifoSelection): Promise<DraftPlayerView> {
    this.assertDraftActionReady();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("Select", resolve, reject)) return;
      this.sendDraftAction(this.draftCode, {
        type: "Select",
        data: {
          seat: this.seatIndex,
          prompt_id: selection.prompt_id,
          picked_card_instance_ids: selection.picked_card_instance_ids,
          burned_card_instance_ids: selection.burned_card_instance_ids,
          effect_card_instance_ids: selection.effect_card_instance_ids,
        },
      }, selection.prompt_id);
    });
  }

  /** A seat-bound draft action needs the whole seat and no open reattach interval. */
  private assertDraftActionReady(): void {
    if (this.seatIndex === null || this.draftCode === null) {
      throw new AdapterError("PHASE_ERROR", "Not in a draft session", false);
    }
    this.assertNoReattachInterval();
  }

  /**
   * An already-owned instance can never be the outcome of a pick, and the
   * server would refuse it. Refused before the slot is claimed, so nothing is sent.
   */
  private assertNoneAlreadyOwned(cardInstanceIds: readonly string[]): void {
    if (this.draftView?.pool.some((card) => cardInstanceIds.includes(card.instance_id))) {
      throw new AdapterError("PHASE_ERROR", "That card is already in your draft pool", false);
    }
  }

  /**
   * One whole shared-stack turn decision on the server-authoritative path.
   *
   * This exists because `CreateDraftSettings.kind` is
   * `Exclude<DraftKind, "Quick">`, which admits `"Winston"` the moment the
   * union widens — a creatable kind with no way to send its only action would
   * be a half-extension. No shipped UI drives this path today (a P2P pod is
   * where Winston is played), but a wire client and any future UI use it.
   *
   * `pile` is the optimistic-concurrency check against the engine's cursor;
   * legality is `shared_stack::refusal_for`'s, server-side.
   */
  async submitSharedStackDecision(
    pile: number,
    decision: SharedStackPileDecision,
  ): Promise<DraftPlayerView> {
    if (this.seatIndex === null || this.draftCode === null) {
      throw new AdapterError("PHASE_ERROR", "Not in a draft session", false);
    }
    this.assertNoReattachInterval();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("SharedStackDecision", resolve, reject)) return;
      this.sendDraftAction(this.draftCode, {
        type: "SharedStackDecision",
        data: { seat: this.seatIndex, pile, decision },
      });
    });
  }

  /**
   * Submit names with optional owner printings selected from one snapshot of
   * the submitter's pins/chain. Only main-deck cards are decorated, including
   * commander-labelled main cards; pool art is not an entry source. Empty or
   * timed-out decoration omits the sidecar, replacing previous submission art.
   * Preparation reserves the action slot and owns no request id until its
   * frame is written, so no result can settle it before then; once sent it
   * settles only on its own result.
   */
  async submitDeck(
    mainDeck: string[],
    commanders: string[],
    companion?: string | null,
    copySelection?: DraftDeckCopySelection,
  ): Promise<DraftPlayerView> {
    if (this.seatIndex === null || this.draftCode === null) {
      throw new AdapterError("PHASE_ERROR", "Not in a draft session", false);
    }
    this.assertNoReattachInterval();
    return new Promise<DraftPlayerView>((resolve, reject) => {
      if (!this.claimDraftAction("SubmitDeck", resolve, reject, "PreparingDeck")) return;
      const ws = this.ws;
      const draftCode = this.draftCode;
      const draftToken = this.draftToken;
      const seat = this.seatIndex;
      const prepare = async () => {
        const capturedMain = [...mainDeck];
        const capturedCommanders = [...commanders];
        const capturedCopies = copySelection === undefined ? undefined : [...copySelection];
        const snapshot = captureSubmissionArtPreferences();
        const deck = await submitDeckList({ main_deck: capturedMain, sideboard: [] }, snapshot);
        if (this.draftResolve !== resolve || this.draftReject !== reject) return;
        if (this.disposed || this.ws !== ws || !ws || ws.readyState !== WebSocket.OPEN
            || this.draftCode !== draftCode || this.draftToken !== draftToken || this.seatIndex !== seat) {
          throw new AdapterError("WS_CLOSED", "Draft session changed during deck preparation", true);
        }
        // A reattach written while the deck was being prepared gates it too.
        this.assertNoReattachInterval();
        this.draftActionStage = "AwaitingReply";
        this.sendDraftAction(draftCode, {
          type: "SubmitDeck",
          // Key order matches the Rust carrier (`seat`, `main_deck`,
          // `commanders`, `companion`, `copy_selection`, `printings`).
          data: {
            seat, main_deck: deck.main_deck, commanders: capturedCommanders,
            ...(companion !== undefined ? { companion } : {}),
            ...(capturedCopies !== undefined ? { copy_selection: capturedCopies } : {}),
            ...(deck.printings?.length ? { printings: deck.printings } : {}),
          },
        });
      };
      void prepare().catch((error: unknown) => {
        if (this.draftResolve !== resolve || this.draftReject !== reject) return;
        this.settleDraftAction(error instanceof Error ? error : new Error(String(error)));
      });
    });
  }

  /**
   * The one write site of a `DraftAction` frame. The id is minted and latched
   * on the action slot at the write, so the action settles only on the result
   * that carries it. A frame that cannot be written settles the action first
   * and is announced after, so a throwing listener cannot strand the slot.
   * `prompt` is the prompt a `Select` was sent for, which its `Applied` must echo.
   */
  private sendDraftAction(draftCode: string | null, action: unknown, prompt: FifoPromptId | null = null): void {
    const stream = this.seatStream;
    if (stream.kind === "granted") {
      void this.sendDurableDraftAction(draftCode, action, prompt, stream.generation);
      return;
    }
    const requestId = this.mintDraftRequestId();
    this.draftActionCommand = { requestId, answers: "Applied", prompt, saved: null, unsaved: null };
    const failure = this.trySend({ type: "DraftAction", data: { draft_code: draftCode, action, request_id: requestId } });
    if (failure === null) return;
    this.settleDraftAction(new AdapterError("WS_CLOSED", "Failed to send draft action", true));
    this.emit({ type: "error", message: failure });
  }

  /**
   * A seat holding a granted stream saves each action's exact frame, naming
   * the held generation, before its first send; a frame that could not be
   * saved is never sent. Nothing is saved or written while a reattach is
   * unanswered (the durable interval) or when the socket cannot carry the
   * frame. After the save, the frame is written only if its slot, its socket
   * and the held generation are unchanged and no reattach began meanwhile;
   * otherwise the saved record stays, never sent, and a later question about
   * it answers that it was never applied.
   */
  private async sendDurableDraftAction(
    draftCode: string | null,
    action: unknown,
    prompt: FifoPromptId | null,
    generation: number,
  ): Promise<void> {
    if (this.durableIntervalOpen()) {
      this.settleDraftAction(new AdapterError(
        AdapterErrorCode.ACTION_NOT_SENT,
        i18n.t("stateCodec.reconnectSubmissionNotSent"),
        true,
      ));
      return;
    }
    const socket = this.ws;
    if (socket === null || socket.readyState !== WebSocket.OPEN) {
      this.settleDraftAction(new AdapterError("WS_CLOSED", "Failed to send draft action", true));
      this.emit({ type: "error", message: "Cannot send message: WebSocket is not open." });
      return;
    }
    const playerToken = this.draftToken;
    const seatIndex = this.seatIndex;
    if (draftCode === null || playerToken === null || seatIndex === null) {
      this.settleDraftAction(new AdapterError("PHASE_ERROR", "Not in a draft session", false));
      return;
    }
    const requestId = this.mintDraftRequestId();
    const frame = JSON.stringify({
      type: "DraftAction",
      data: { draft_code: draftCode, action, request_id: requestId, stream_generation: generation },
    });
    const command = {
      requestId,
      answers: "Applied" as const,
      prompt,
      saved: null as NativeDraftCommand | null,
      unsaved: null as { displayed: DraftPlayerView | null } | null,
    };
    this.draftActionCommand = command;
    // Recorded before the save, so the socket's close settles a save that never ends.
    this.draftActionSocket = socket;
    this.draftActionStage = "SavingCommand";
    const saving: NativeDraftCommand = {
      endpoint: this.commandEndpoint, draftCode, seatIndex, playerToken, generation, requestId, frame,
    };
    let saved: "saved" | "superseded";
    try {
      saved = await savePendingNativeDraftCommand(saving);
    } catch {
      if (this.draftActionCommand === command) this.settleDraftAction(commandSaveError());
      return;
    }
    // Only the seat that saved it asks about it: another seat's attachment
    // never carries it, while the same seat keeps it across a newer grant.
    if (saved === "saved" && this.seatStream.kind === "granted" && this.holdsCommandSeat(saving)) {
      this.seatStream = { ...this.seatStream, unanswered: saving };
    }
    // A close, a dispose or another settlement already answered the caller.
    if (this.draftActionCommand !== command) return;
    if (saved === "superseded") {
      this.settleDraftAction(commandSaveError());
      return;
    }
    command.saved = saving;
    if (this.ws !== socket || socket.readyState !== WebSocket.OPEN) {
      this.settleDraftAction(new AdapterError("WS_CLOSED", "Failed to send draft action", true));
      return;
    }
    const held = this.seatStream;
    if (this.durableIntervalOpen() || held.kind !== "granted" || held.generation !== generation) {
      this.settleDraftAction(new AdapterError(
        AdapterErrorCode.ACTION_NOT_SENT,
        i18n.t("stateCodec.reconnectSubmissionNotSent"),
        true,
      ));
      return;
    }
    this.draftActionStage = "AwaitingReply";
    const failure = this.trySendText(frame, socket);
    if (failure === null) return;
    this.settleDraftAction(new AdapterError("WS_CLOSED", "Failed to send draft action", true));
    this.emit({ type: "error", message: failure });
  }

  /** Whether `seat` is the seat this adapter holds now: its endpoint, draft, seat index and token. */
  private holdsCommandSeat(seat: NativeDraftCommandSeat): boolean {
    return seat.endpoint === this.commandEndpoint
      && seat.draftCode === this.draftCode
      && seat.seatIndex === this.seatIndex
      && seat.playerToken === this.draftToken;
  }

  /**
   * The durable interval: from a reattach's call to its own result, and while
   * a match transition's reattach is unanswered. A durable action is neither
   * saved nor written during it, since the seat's generation is about to move.
   */
  private durableIntervalOpen(): boolean {
    return this.pendingInit?.kind === "reconnect"
      || this.confirmingAttachment !== null
      || this.matchReattach !== null;
  }

  /**
   * Writes a durable action's saved frame again after `ResultUnsaved`, on the
   * socket it was sent on, while that action's slot is unchanged. A resend is
   * the same command, so no reattach holds it back.
   */
  private scheduleResultUnsavedResend(): void {
    const command = this.draftActionCommand;
    const socket = this.draftActionSocket;
    const saved = command?.saved ?? null;
    if (command === null || socket === null || saved === null) return;
    const attempt = this.resultUnsavedResend === null ? 0 : this.resultUnsavedResend.attempt + 1;
    this.clearResultUnsavedResend();
    const delay = RESULT_UNSAVED_RESEND_MS[Math.min(attempt, RESULT_UNSAVED_RESEND_MS.length - 1)];
    const timer = setTimeout(() => {
      if (this.draftActionCommand !== command || this.draftActionSocket !== socket
        || this.draftActionStage !== "AwaitingReply") return;
      const failure = this.trySendText(saved.frame, socket);
      if (failure === null) return;
      this.settleDraftAction(new AdapterError("WS_CLOSED", "Failed to send draft action", true));
      this.emit({ type: "error", message: failure });
    }, delay);
    this.resultUnsavedResend = { timer, attempt };
  }

  private clearResultUnsavedResend(): void {
    if (this.resultUnsavedResend === null) return;
    clearTimeout(this.resultUnsavedResend.timer);
    this.resultUnsavedResend = null;
  }

  /**
   * The answer to a saved command, or to a reattach's question about it: its
   * record is cleared exactly, and so is this adapter's memory of it.
   */
  private answerSavedCommand(command: NativeDraftCommand): void {
    const stream = this.seatStream;
    if (stream.kind === "granted" && stream.unanswered !== null && sameNativeDraftCommand(stream.unanswered, command)) {
      this.seatStream = { ...stream, unanswered: null };
    }
    void clearPendingNativeDraftCommand(command);
  }

  /**
   * The one write site of a match transition's reattach, sent by the socket
   * that saw the transition or by an incumbent whose deferred reattach was
   * never written. Each write is its own command with a fresh id; a later
   * transition replaces it.
   */
  private sendMatchReattach(
    draftCode: string,
    playerToken: string,
    socket: PhaseSocketTransport | null = this.ws,
  ): boolean {
    const requestId = this.mintDraftRequestId();
    this.matchReattach = socket === null ? null : { requestId, socket };
    const sent = this.send({
      type: "ReconnectDraft",
      data: { draft_code: draftCode, player_token: playerToken, request_id: requestId },
    }, socket);
    if (!sent && this.matchReattach?.requestId === requestId) this.matchReattach = null;
    return sent;
  }

  // ── Socket management ──────────────────────────────────────────────

  /** Only actual pending work retains a retired transport, never a stale source pointer. */
  private ownsSocketReply(socket: PhaseSocketTransport): boolean {
    if (this.unfinishedAttachment?.socket === socket) return true;
    if (this.submission.occupied && this.submissionSocket === socket) return true;
    if (this.draftReject !== null && this.draftActionStage !== "PreparingDeck"
      && this.draftActionSocket === socket) return true;
    for (const pending of this.pendingManaPaymentPreviews.values()) {
      if (pending.socket === socket) return true;
    }
    return this.pendingInteractionPreviews.has(socket);
  }

  /** Remove ownership and callbacks before close: native close may synchronously reenter. */
  private releaseSocket(socket: PhaseSocketTransport, close = true): void {
    if (!this.sockets.delete(socket)) return;
    if (this.acceptedGameSocket === socket) this.acceptedGameSocket = null;
    socket.onmessage = null;
    socket.onerror = null;
    socket.onclose = null;
    if (close) socket.close();
  }

  private retireIdleSockets(): void {
    for (const socket of this.sockets) {
      if (socket !== this.ws && !this.ownsSocketReply(socket)) this.releaseSocket(socket);
    }
  }

  private settleDraftAction(result: DraftPlayerView | Error, onlySocket?: PhaseSocketTransport): boolean {
    if (!this.draftResolve || !this.draftReject
      || (onlySocket && this.draftActionSocket !== onlySocket)) return false;
    const resolve = this.draftResolve;
    const reject = this.draftReject;
    this.draftResolve = null;
    this.draftReject = null;
    this.draftActionSocket = null;
    this.draftActionCommand = null;
    this.clearResultUnsavedResend();
    if (result instanceof Error) reject(result);
    else resolve(result);
    this.retireIdleSockets();
    return true;
  }

  /**
   * The pending command a correlated result answers, or null. A result owns a
   * command only when it carries that command's id and arrives on the socket
   * the command was written on: the attachment's own initialization (bound to
   * this socket's handler), the action slot, or the match reattach. A
   * superseded or settled command, a deck still being prepared, or the same id
   * on another socket owns nothing.
   */
  private draftCommandOwner(
    requestId: unknown,
    initOwner: DraftInit | null,
    sourceSocket: PhaseSocketTransport,
  ): DraftCommandOwner | null {
    if (initOwner !== null && this.pendingInit === initOwner && initOwner.requestId === requestId) {
      return { kind: "init", init: initOwner };
    }
    const action = this.draftActionCommand;
    if (action !== null && this.draftResolve !== null && this.draftReject !== null
      && this.draftActionStage === "AwaitingReply" && action.requestId === requestId
      && this.draftActionSocket === sourceSocket) {
      return {
        kind: "action",
        answers: action.answers,
        prompt: action.prompt,
        saved: action.saved,
        unsaved: action.unsaved,
      };
    }
    const reattach = this.matchReattach;
    if (reattach !== null && reattach.requestId === requestId && reattach.socket === sourceSocket) {
      return { kind: "matchReattach" };
    }
    return null;
  }

  /** Settles one owned command: its view or error for a caller, a clear for the match reattach. */
  private settleDraftCommand(owner: DraftCommandOwner, outcome: DraftPlayerView | Error | null): void {
    switch (owner.kind) {
      case "init":
        this.settleInit(owner.init, outcome instanceof Error ? outcome : undefined);
        return;
      case "action":
        if (outcome !== null) this.settleDraftAction(outcome);
        return;
      case "matchReattach":
        this.matchReattach = null;
        return;
      default:
        assertNever(owner);
    }
  }

  /**
   * An owned command's accepted result. An `Applied` for a `Select` must echo
   * the prompt that selection was sent for, or the command is rejected and
   * nothing is written. A view a result carries is admitted with its readings
   * (`admitNativeDraftPublication`, for the authenticated seat) before any credential,
   * view or phase is written; from the current socket the display then takes
   * whichever of it and the displayed view is later (`laterNativeDraftView`).
   * The command settles with its own admitted view either way, so its caller
   * can check what the server accepted while a later view stays displayed.
   */
  private acceptDraftCommand(
    owner: DraftCommandOwner,
    result: DraftCommandResult,
    sourceSocket: PhaseSocketTransport,
  ): void {
    const current = this.ws === sourceSocket;
    switch (result.type) {
      case "Created": {
        const stream = this.grantedSeatStream(result.data.stream_generation);
        if (stream === null) {
          this.settleDraftCommand(owner, invalidSeatStreamError());
          return;
        }
        this.draftCode = result.data.draft_code;
        this.draftToken = result.data.player_token;
        this.seatIndex = result.data.seat_index;
        if (current) this.seatStream = stream;
        this.settleDraftCommand(owner, null);
        this.emit({ type: "waitingForPlayers" });
        return;
      }
      case "Joined":
      case "Reconnected":
      case "Applied": {
        if (result.type === "Applied" && owner.kind === "action"
          && !sameDraftPrompt(result.data.prompt_id ?? null, owner.prompt)) {
          this.settleDraftCommand(owner, new AdapterError(
            "ACTION_REJECTED",
            "The server answered a draft action for another prompt",
            false,
          ));
          return;
        }
        const stream = result.type === "Applied" ? undefined : this.grantedSeatStream(result.data.stream_generation);
        if (stream === null) {
          this.settleDraftCommand(owner, invalidSeatStreamError());
          return;
        }
        const seat = result.type === "Joined" ? result.data.seat_index : this.seatIndex;
        const admission = admitNativeDraftPublication(
          result.data.view,
          result.data.readings,
          result.data.server_now_ms,
          seat,
          this.seatAttachment,
        );
        if (!admission.ok) {
          this.refuseView(admission.error, sourceSocket, owner);
          return;
        }
        const view = admission.view;
        // A reattach that asked about a saved command hears what became of it.
        const asked = result.type === "Reconnected" && owner.kind === "init" && owner.init.kind === "reconnect"
          ? owner.init.asked
          : null;
        const outcome = asked !== null && result.type === "Reconnected" ? result.data.pending_command ?? null : null;
        // Its original result, when it answers the prompt the command did, is
        // admitted and displayed as any view is, with the reattach's clock
        // reading, which the server took when it sent both.
        let recovered: DraftPlayerView | null = null;
        let refusedRecovery: Draft27CompatibilityError | null = null;
        if (asked !== null && outcome?.type === "Committed"
          && sameDraftPrompt(outcome.data.prompt_id ?? null, savedFramePrompt(asked.frame))) {
          const recovery = admitNativeDraftPublication(
            outcome.data.view,
            outcome.data.readings,
            result.data.server_now_ms,
            seat,
            this.seatAttachment,
          );
          if (recovery.ok) recovered = recovery.view;
          else refusedRecovery = recovery.error;
        }
        if (current) {
          if (result.type === "Joined") {
            this.draftCode = result.data.draft_code;
            this.draftToken = result.data.player_token;
            this.seatIndex = result.data.seat_index;
          }
          if (stream !== undefined) this.seatStream = stream;
          // On either flow, a resend's original result settles its command
          // but is never displayed over a view received after the command's
          // unsaved answer: it carries the readings of its staging, and a
          // later view of the same revision may carry newer ones.
          const superseded = result.type === "Applied" && owner.kind === "action" && owner.unsaved !== null
            && this.draftView !== owner.unsaved.displayed;
          if (!superseded) {
            // The recovered result is folded before the reattach's own view, the
            // newest the server holds, so it never displaces that view.
            const displayed = recovered === null ? this.draftView : laterNativeDraftView(this.draftView, recovered);
            this.draftView = laterNativeDraftView(displayed, view);
            this.updatePhaseFromView(this.draftView);
          }
        }
        if (asked !== null) {
          if (outcome !== null) {
            this.answerSavedCommand(asked);
          } else if (this.seatStream.kind === "granted") {
            // No answer: the command stays this seat's to ask about.
            this.seatStream = { ...this.seatStream, unanswered: asked };
          }
        }
        this.settleDraftCommand(owner, view);
        // A reconnect's result is its only view, so it announces the displayed
        // one. A join announces nothing, and an applied action's view is
        // announced once by the pod's update that follows its result, as every
        // other seat's is.
        if (result.type === "Reconnected" && current && this.draftView !== null) {
          this.emit({ type: "draftViewUpdated", view: this.draftView });
        }
        // Each settled reattach is announced once, after any game it attached.
        if (result.type === "Reconnected" && current) this.emit({ type: "reconnected" });
        // A refused recovered result is reported as an unsolicited refused view is.
        if (refusedRecovery !== null) this.refuseView(refusedRecovery, sourceSocket, null);
        return;
      }
      default:
        assertNever(result);
    }
  }

  /**
   * The seat stream an accepted attachment result names: granted at its
   * `stream_generation`, keeping what this seat has not seen answered; legacy
   * when it names none; null for any value that is not a generation.
   */
  private grantedSeatStream(generation: unknown): NativeSeatStream | null {
    if (generation === undefined) return { kind: "legacy" };
    if (typeof generation !== "number" || !Number.isSafeInteger(generation) || generation <= 0) return null;
    const held = this.seatStream;
    return { kind: "granted", generation, unanswered: held.kind === "granted" ? held.unanswered : null };
  }

  /**
   * A view the shared classifier refused touches no seat, view or phase state.
   * The command whose result carried it, if any, settles first with the same
   * refusal, so a throwing listener cannot strand it; the typed event follows
   * in the same synchronous step, as on the P2P guest, so the awaiting
   * caller's continuation still runs after it. An unsolicited view rejects
   * nothing.
   */
  private refuseView(
    failure: Draft27CompatibilityError,
    sourceSocket: PhaseSocketTransport,
    owner: DraftCommandOwner | null,
  ): void {
    const current = this.ws === sourceSocket;
    if (owner !== null) this.settleDraftCommand(owner, new Draft27IncompatibilityError(failure));
    if (current) this.emit({ type: "incompatible", failure });
  }

  private takeInteractionPreview(socket: PhaseSocketTransport, requestId: string) {
    const previews = this.pendingInteractionPreviews.get(socket);
    if (!previews) return null;
    const pending = previews.get(requestId);
    if (pending) {
      previews.delete(requestId);
      if (previews.size === 0) this.pendingInteractionPreviews.delete(socket);
    }
    return pending ?? null;
  }

  /** Legacy current-stream replies still belong to the command's match. */
  private matchesSubmissionMatch(source: PhaseSocketTransport): boolean {
    return source !== this.ws || !this.submission.occupied
      || fullSessionKeysEqual(this.submissionFullKey, this.activeFullKey);
  }

  /** Preserve legacy current-stream acknowledgement while fencing stamped and retired sources. */
  private takeSubmission(source: PhaseSocketTransport, commandId: unknown) {
    if (!this.matchesSubmissionMatch(source)) return null;
    if (this.submissionSocket !== source && (this.submission.stamped || source !== this.ws)) return null;
    const pending = this.submission.take(commandId);
    if (pending) {
      this.submissionSocket = null;
      this.submissionFullKey = null;
      this.submissionSent = false;
    }
    return pending;
  }

  private settleInit(expected: DraftInit | null, error?: Error): boolean {
    if (expected === null || this.pendingInit !== expected) return false;
    this.pendingInit = null;
    if (error) expected.reject(error);
    else expected.resolve();
    return true;
  }

  private rejectAttachment(owner: AttachmentOwner, error: Error): void {
    switch (owner.type) {
      case "init":
        this.settleInit(owner.init, error);
        break;
      case "join":
        if (this.draftResolve === owner.resolve && this.draftReject === owner.reject) {
          this.settleDraftAction(error);
        }
        break;
    }
  }

  private cancelAttachment(error: Error): void {
    const attachment = this.unfinishedAttachment;
    if (!attachment) return;
    this.unfinishedAttachment = null;
    this.rejectAttachment(attachment.owner, error);
    attachment.controller.abort(error);
  }

  private beginAttachment(owner: AttachmentOwner, setup: AttachmentSetup): void {
    const superseded = new AdapterError("WS_CLOSED", "Draft attachment superseded by a new operation", true);
    this.settleInit(this.pendingInit, superseded);
    this.cancelAttachment(superseded);
    if (owner.type === "init") this.pendingInit = owner.init;
    const attachment: DraftAttachment = { owner, controller: new AbortController(), socket: null };
    this.unfinishedAttachment = attachment;
    // attachSocket settles the owner for transport/listener failures; this
    // final catch only keeps an exception thrown after settlement (e.g. by a
    // protocol-mismatch diagnostic listener) from becoming an unhandled
    // rejection.
    void this.attachSocket(attachment, setup).catch((error: unknown) => {
      this.rejectAttachment(owner, error instanceof Error ? error : new Error(String(error)));
    });
  }

  private ownsAttachment(attachment: DraftAttachment): boolean {
    return this.unfinishedAttachment === attachment
      && !attachment.controller.signal.aborted
      // A join writes only while it holds its claim, as an initialization
      // writes only while it is pending.
      && (attachment.owner.type === "join"
        ? this.draftResolve === attachment.owner.resolve && this.draftReject === attachment.owner.reject
        : this.pendingInit === attachment.owner.init);
  }

  /**
   * Drops the pending command slot for a codec recovery of the current socket
   * and rejects it with `error`. A stamped command that was claimed on a
   * still-open retired socket is not this recovery's to drop: that socket's
   * completion or close still settles it (see {@link settleRetiredCompletion}
   * and {@link settleSocketClose}). An unstamped (legacy) slot still accepts
   * the current stream's first completion, and a slot with no recorded socket
   * has no retired owner, so both are dropped as before.
   */
  private interruptPendingSubmission(error: AdapterError): void {
    const claimedOnRetiredSocket = this.submission.stamped
      && this.submissionSocket !== null
      && this.submissionSocket !== this.ws;
    if (claimedOnRetiredSocket) return;
    const dropped = this.submission.drop();
    this.submissionSocket = null;
    this.submissionFullKey = null;
    this.submissionSent = false;
    try {
      if (dropped) {
        dropped.reject(error);
        this.emit({ type: "actionPendingChanged", pending: false });
      }
    } finally {
      this.retireIdleSockets();
    }
  }

  /** A close settles only the command, previews and draft action sent on that source. */
  private settleSocketClose(source: PhaseSocketTransport): void {
    // Previews sent on the retired socket can no longer be answered; previews
    // sent on the current socket are not its to reject.
    this.rejectPendingManaPaymentPreviews(
      new AdapterError("WS_CLOSED", "Connection closed during mana-payment preview", true),
      source,
    );
    this.rejectPendingInteractionPreviews(
      new AdapterError("WS_CLOSED", "Connection closed during interaction preview", true),
      source,
    );
    this.settleDraftAction(
      new AdapterError("WS_CLOSED", "Connection closed during draft operation", true),
      source,
    );
    // A match reattach written on this source can no longer be answered.
    if (this.matchReattach?.socket === source) this.matchReattach = null;
    if (this.submissionSocket !== source) return;
    const dropped = this.submission.drop();
    this.submissionSocket = null;
    this.submissionFullKey = null;
    this.submissionSent = false;
    if (!dropped) return;
    dropped.reject(new AdapterError("WS_CLOSED", "Connection closed during action", true));
    this.emit({ type: "actionPendingChanged", pending: false });
  }

  /**
   * A retired socket's StateUpdate is withheld from game delivery, but it still
   * answers the command that was claimed on it, exactly as it did before the
   * replacement. Callers read the snapshot as soon as the command resolves, so
   * the reply's own state is cached first, but only for the same active match
   * while the replacement has delivered no game state. A later match must not
   * borrow this reply as its empty snapshot. The reply never emits a game event
   * and never touches the accepted Full-session key.
   */
  private settleRetiredCompletion(
    retired: PhaseSocketTransport,
    msg: { data?: unknown; command_id?: unknown },
  ): void {
    if (this.submissionSocket !== retired) return;
    const data = (msg.data ?? {}) as Partial<StateBearingPayload> & {
      events?: GameEvent[];
      log_entries?: GameLogEntry[];
      full_key?: FullSessionKey;
    };
    // Completion belongs to the command's match, not the replacement's current
    // bootstrap (which may be empty or already accepting another Full key).
    if (!fullSessionKeysEqual(data.full_key, this.submissionFullKey)) return;
    const pending = this.takeSubmission(retired, msg.command_id);
    if (!pending) return;
    // The retired reply answers its command either way, but its state joins the
    // applied-revision authority like any other snapshot: one older than the
    // applied revision is not applied, and one that is applied advances it.
    const revision = typeof data.state_revision === "number" ? data.state_revision : null;
    const regresses = this.cachedStateRevision !== null && revision !== null
      && revision < this.cachedStateRevision;
    if (data.state && !regresses && fullSessionKeysEqual(data.full_key, this.activeFullKey)
      && this.snapshotSource !== this.ws) {
      const { state, legalResult } = ServerDraftAdapter.snapshotPair(
        data as StateBearingPayload,
      );
      this.cacheSnapshot(state, legalResult, retired);
      this.cachedStateRevision = revision ?? this.cachedStateRevision;
    }
    pending.resolve({
      events: data.events ?? [],
      log_entries: data.log_entries,
      // A reply older than the applied revision is not applied: the board read is a newer one.
      ...(regresses ? { delivery: "advanced" as const, stale: true as const } : {}),
    });
    this.emit({ type: "actionPendingChanged", pending: false });
  }

  /**
   * The server replaces a seat's sender on `ReconnectDraft` and never closes
   * the predecessor, so after that frame is written the incumbent may no longer
   * receive the seat's broadcasts. A candidate that is cancelled, closes, is
   * refused or times out before the server answers on it must not leave the
   * incumbent as the current socket: the incumbent stops being current, the
   * work it owns is settled and it is released. Create and Join attach a different seat and
   * leave the incumbent's seat untouched.
   */
  private retireSwappedIncumbent(
    incumbent: PhaseSocketTransport | null,
    candidate: PhaseSocketTransport,
    owner: AttachmentOwner,
  ): void {
    if (owner.type !== "init" || owner.init.kind !== "reconnect") return;
    // Only the incumbent this candidate's setup replaced: a successor that
    // became current meanwhile owns the seat and is left alone.
    if (incumbent === null || incumbent === candidate || this.ws !== incumbent) return;
    this.ws = null;
    if (this.pingInterval) {
      clearInterval(this.pingInterval);
      this.pingInterval = null;
    }
    this.stateCodec.clearRecovery();
    // Its seat sender is gone: nothing it was owed can arrive, so settle it.
    // A join that superseded this reattach is not bound to it: the join's own
    // candidate binds its claim at its handshake.
    try {
      this.settleSocketClose(incumbent);
    } finally {
      this.releaseSocket(incumbent);
    }
  }

  /**
   * Retires a candidate this adapter never adopted. A terminal codec failure
   * it reported before adoption (during ClientHello, or after its setup frame
   * was written) still moves this adapter's sticky delivery policy, so the
   * next attachment is snapshot-only; `consumeFailure` leaves the incumbent's
   * or a newer attachment's binding, bootstrap status and recovery gate alone.
   */
  private abandonCandidate(socket: PhaseSocket, bootstrap: StateCodecBootstrapBinding): void {
    if (!this.disposed && bootstrap.failure !== null) this.stateCodec.consumeFailure(bootstrap);
    this.abandonSocket(socket);
  }

  private abandonSocket(socket: PhaseSocket): void {
    // Invalidate the candidate before notifications can reenter on a successor.
    if (this.ws === socket.ws) {
      this.ws = null;
      if (this.pingInterval) {
        clearInterval(this.pingInterval);
        this.pingInterval = null;
      }
    }
    try {
      this.settleSocketClose(socket.ws);
    } finally {
      // Source-scoped settlement must not strand the lease if a listener throws.
      this.releaseSocket(socket.ws);
    }
  }

  /**
   * Ownership spans codec preparation, handshake completion, setup send and
   * synchronous hello listeners; replaced sockets retain only permitted pending replies.
   */
  private async attachSocket(attachment: DraftAttachment, setup: AttachmentSetup): Promise<void> {
    let socket: PhaseSocket | null = null;
    let prepared: StateCodecSession | null = null;
    const initOwner = attachment.owner.type === "init" ? attachment.owner.init : null;
    const bootstrap = this.stateCodec.begin();
    // Published as the adapter's binding only when this attachment's socket is
    // adopted below: until then a still-current older socket keeps its own
    // binding and recovery gate, and `ownsAttachment` tracks supersession.
    try {
      let setupFrame: unknown;
      if (setup.kind === "freshReattach") {
        // A seat this adapter has not attached reads its saved command before
        // any socket: a store that cannot be read opens none.
        const saved = await loadPendingNativeDraftCommand(setup.seat);
        if (saved.type === "readFailure") {
          this.rejectAttachment(attachment.owner, commandSaveError());
          return;
        }
        if (!this.ownsAttachment(attachment)) return;
        // An invalid record is not asked about; it stays until a save replaces it.
        const asked = saved.type === "present" ? saved.record : null;
        if (initOwner?.kind === "reconnect") initOwner.asked = asked;
        setupFrame = reconnectDraftFrame(setup.seat.draftCode, setup.seat.playerToken, setup.requestId, asked);
      } else {
        setupFrame = setup.frame;
      }
      // Only explicit providers prepare before dialing. The shared default
      // races capability discovery without delaying socket creation.
      const provider = this.stateCodec.selectProvider(this.stateCodecProvider);
      if (provider) {
        try {
          prepared = await prepareBoundedStateCodecSession(
            provider,
            attachment.controller.signal,
            STATE_CODEC_PREPARATION_TIMEOUT_MS,
          );
        } catch (error) {
          if (error instanceof StateCodecPreparationAbortError) throw error;
          prepared = null;
        }
      }
      if (!this.ownsAttachment(attachment)) {
        prepared?.close();
        prepared = null;
        return;
      }
      // Ownership of the lease moves into the handshake helper, which releases
      // it on every failure path and on non-negotiation. A lease that arrives
      // after this adapter degraded is closed here and not offered.
      const handed = provider === undefined
        ? getSharedAdapter().openStateCodecSession("ifReady")
          .then((session) => this.stateCodec.selectLease(session))
        : this.stateCodec.selectLease(prepared);
      prepared = null;
      socket = await openPhaseSocket(this.serverUrl, {
        signal: attachment.controller.signal,
        stateCodecSession: handed,
        stateCodecBootstrap: () => this.stateCodec.status(bootstrap, this.ws, this.disposed),
        onStateCodecRecovery: (state) => this.stateCodec.handleRecovery(
          bootstrap, state, this.ws, this.disposed,
          (error) => this.interruptPendingSubmission(error),
        ),
      });
      attachment.socket = socket.ws;
      this.sockets.add(socket.ws);
      if (!this.ownsAttachment(attachment)) {
        this.abandonCandidate(socket, bootstrap);
        return;
      }
      // A server that hosts no drafts answers a draft command only with an
      // uncorrelated `Error`, so the command could never settle: refuse it
      // from the hello, before any handler or setup frame. The catch below
      // rejects the owner and retires the candidate; an incumbent stays.
      const hostRefusal = draftHostRefusal(socket.serverInfo);
      if (hostRefusal !== null) throw hostRefusal;
      const sourceSocket = socket.ws;
      // Do not publish a request-capable candidate until its setup is sent
      // (Create, Join) or, for a ReconnectDraft, until its positive bootstrap.
      // Raw transports can synchronously reenter during send; retain those
      // messages until both setup ordering and attachment ownership are safe.
      const setupMessages: Parameters<NonNullable<PhaseSocketTransport["onmessage"]>>[0][] = [];
      // The uncertain interval of a reattach (setup sent, bootstrap not yet
      // received) has one owner; Create and Join attach a different seat.
      // Created at the setup write, so no earlier return leaves its timer behind.
      let confirmation: SetupConfirmation | null = null;
      // Envelopes the confirmation interval already parsed, by frame: the
      // drain dispatches them without materializing the frame a second time.
      const parsedSetupFrames = new WeakMap<object, SetupFrameMessage>();
      const bufferBudget = new SetupBufferBudget("draft");
      // Set while an unconfirmed attachment waits for its setup receipt: a
      // frame the candidate receives then is the server's answer to that setup.
      let noteSetupAnswer: (() => void) | null = null;
      sourceSocket.onmessage = (event) => {
        setupMessages.push(event);
        if (noteSetupAnswer !== null) {
          // The answer to an unconfirmed attachment's setup settles its wait and
          // is drained next, so, like a confirmed interval's settling bootstrap
          // (which may be a large Full), it is not charged to the backlog.
          noteSetupAnswer();
          noteSetupAnswer = null;
          bufferBudget.waive(event.data);
          return;
        }
        // The positive bootstrap or the reattach's own correlated result
        // adopts (on a refusal the seat may already be this candidate's); an
        // `Error` ends the interval.
        const parsed = confirmation?.observe("draft", event.data, initOwner?.requestId);
        if (parsed !== undefined) {
          parsedSetupFrames.set(event, parsed);
          return;
        }
        // The buffer's own bound: the codec releases its receive charge once
        // this handler has the frame, and the text stays retained here until
        // the drain, so a peer that never settles the setup is cut off by size.
        if (confirmation !== null && confirmation.current !== null) return;
        if (bufferBudget.admit(event.data)) return;
        if (confirmation !== null) {
          confirmation.overflow();
        } else if (this.unfinishedAttachment === attachment) {
          this.cancelAttachment(new AdapterError(
            "WS_CLOSED", "The server sent too much before the setup was confirmed", true,
          ));
        }
      };
      const handleMessage: NonNullable<PhaseSocketTransport["onmessage"]> = (event) => {
        if (!this.sockets.has(sourceSocket)) return;
        try {
          const message: { type: string; data?: unknown; command_id?: unknown } = parsedSetupFrames.get(event)
            ?? JSON.parse(event.data);
          if (this.ws !== sourceSocket) {
            switch (message.type) {
              case "StateUpdate":
                this.settleRetiredCompletion(sourceSocket, message);
                return;
              case "ActionNoOp":
              case "ActionRejected":
              case "ActionFailed":
              case "StateWithheld":
                if (!this.submission.occupied || this.submissionSocket !== sourceSocket) return;
                break;
              // A retired socket's command results reach the owner lookup,
              // which settles only a command written on this socket.
              case "DraftCommandAccepted":
              case "DraftCommandRefused":
              case "ManaPaymentPreview":
              case "ManaPaymentPreviewRejected":
              case "ManaPaymentPreviewFailed":
              case "InteractionPreview":
              case "InteractionPreviewFailed":
                break;
              default:
                return;
            }
          }
          return this.handleMessage(message, initOwner, sourceSocket);
        } finally {
          this.retireIdleSockets();
        }
      };
      sourceSocket.onerror = () => {
        if (!this.sockets.has(sourceSocket)) return;
        try {
          const err = new AdapterError("WS_ERROR", "WebSocket connection failed", true);
          if (this.ws === sourceSocket || this.unfinishedAttachment === attachment) this.settleInit(initOwner, err);
          this.settleDraftAction(err, sourceSocket);
        } finally {
          this.retireIdleSockets();
        }
      };
      sourceSocket.onclose = () => {
        confirmation?.closed();
        if (!this.sockets.has(sourceSocket)) return;
        const current = this.ws === sourceSocket;
        // The transport already observed raw death; do not close the raw socket again.
        this.releaseSocket(sourceSocket, false);
        if (current && this.pingInterval) {
          clearInterval(this.pingInterval);
          this.pingInterval = null;
        }
        if (current) this.stateCodec.clearRecovery();
        // Settle initialization before synchronous notifications can throw.
        const settledOwn = (current || this.unfinishedAttachment === attachment)
          && this.settleInit(initOwner, new AdapterError("WS_CLOSED", "Connection closed before draft started", true));
        try {
          this.settleSocketClose(sourceSocket);
          if (current && !settledOwn && this.pendingInit === null && this.draftToken && !this.disposed) {
            // The seat's attachment ends here, before any continuation of a
            // command this close rejected can run: every view admitted under
            // it reads no readings from now on, and a later attachment takes
            // a new one.
            this.seatAttachment.ended = true;
            this.seatAttachment = { ended: false };
            this.emit({ type: "disconnected" });
          }
        } finally {
          this.retireIdleSockets();
        }
      };

      if (attachment.owner.type === "join"
        && this.draftResolve === attachment.owner.resolve && this.draftReject === attachment.owner.reject) {
        this.draftActionSocket = sourceSocket;
      }
      if (!this.ownsAttachment(attachment) || !this.sockets.has(sourceSocket)) {
        // A terminal codec failure may have arrived during ClientHello: this
        // candidate never owned a setup-capable attachment.
        this.abandonCandidate(socket, bootstrap);
        return;
      }
      // Same policy consumption for a live candidate; the incumbent socket and
      // its credentials stay current until this candidate's setup is on the wire
      // and, for a ReconnectDraft, until the server answers on the candidate.
      if (bootstrap.failure !== null) {
        this.stateCodec.consumeFailure(bootstrap);
      }
      // Address the local candidate, not the still-current previous socket.
      let written: boolean;
      // Why the interval after the write did not end in a positive bootstrap.
      let unconfirmed: SetupConfirmationOutcome | null = null;
      // Whether the incumbent left a match transition to this reattach.
      let deferredMatch = false;
      // The incumbent this setup replaces: only it is retired if the
      // candidate is not adopted (a successor may be current by then).
      const incumbent = this.ws;
      try {
        if (initOwner?.kind === "reconnect") {
          this.confirmingAttachment = attachment;
          confirmation = new SetupConfirmation(SETUP_CONFIRMATION_TIMEOUT_MS, () => (
            sourceSocket instanceof StateCodecSocket ? sourceSocket.decodeInFlight : null
          ));
        }
        // Armed before the transport is invoked, because its send may deliver
        // the answer synchronously. After the handshake the server speaks on
        // this socket only in answer to the setup, so a frame received since
        // the write proves it has the frame: the receipt, which the transport
        // may still hold, is then not waited for, as on a confirmed reconnect.
        let answered: Promise<true> | null = null;
        if (confirmation === null) {
          answered = new Promise<true>((resolve) => { noteSetupAnswer = () => resolve(true); });
        }
        const write = writeSetupFrame(
          sourceSocket, setupFrame, attachment.controller.signal, (frame, target) => this.send(frame, target),
        );
        if (confirmation === null) {
          // Every private candidate has an abort owner independent of the
          // write: a cancellation that lands while the receipt is pending
          // retires the candidate and its lease at once, not when the encoder
          // answers. The receipt's fate still decides the post-write paths.
          const candidate = socket!;
          const onAbort = () => this.abandonCandidate(candidate, bootstrap);
          attachment.controller.signal.addEventListener("abort", onAbort, { once: true });
          // The transport's send may itself have cancelled the attachment
          // (disposal or supersession inside the receipt callback), before the
          // listener above existed: an aborted signal fires no later event.
          if (attachment.controller.signal.aborted) onAbort();
          try {
            // The receipt belongs to the transport and may never settle on a
            // socket that stays open: past the bound the frame counts as unsent
            // and the candidate is retired with the failed attachment.
            // (A transport without a receipt wrote synchronously: nothing to bound.)
            written = sourceSocket.sendReceipt === undefined
              ? await write
              : await Promise.race([
                settledWithin(write, SETUP_CONFIRMATION_TIMEOUT_MS, false), answered!,
              ]);
          } finally {
            noteSetupAnswer = null;
            attachment.controller.signal.removeEventListener("abort", onAbort);
          }
        } else {
          // A receipt that never settles is bounded by the same owner. An abort
          // that lands while the receipt is pending releases the interval's
          // gate and retires the candidate at once, since the successor owns
          // the attachment now; the incumbent still waits for the receipt's
          // fate (the same bound applies), as an abort before it settles says
          // nothing about whether the frame went out.
          const first = await Promise.race([write, confirmation.settled, whenAborted(attachment.controller.signal)]);
          if (first === "abort") {
            if (this.confirmingAttachment === attachment) this.confirmingAttachment = null;
            this.abandonCandidate(socket, bootstrap);
            const fate = await Promise.race([write, confirmation.settled]);
            written = typeof fate === "boolean" ? fate : true;
            unconfirmed = written ? "aborted" : null;
          } else if (typeof first === "boolean") {
            written = first;
          } else if (first === "confirmed") {
            // The server answered the setup, so it has the frame: the receipt,
            // which the transport may still hold, is not waited for.
            written = true;
          } else {
            // The receipt is still pending, so the frame's fate is unknown.
            // The server may already have it and have moved the seat's sender,
            // so it counts as written: the incumbent is not kept as if current.
            written = true;
            unconfirmed = first;
          }
          if (written && unconfirmed === null) {
            confirmation.watchAbort(attachment.controller.signal);
            const outcome = await confirmation.settled;
            if (outcome !== "confirmed") unconfirmed = outcome;
          }
        }
      } finally {
        confirmation?.dispose();
        if (this.confirmingAttachment === attachment) this.confirmingAttachment = null;
        deferredMatch = this.deferredMatchReattach === attachment;
        if (deferredMatch) this.deferredMatchReattach = null;
      }
      if (!written) {
        // The setup never reached the wire, so the kept incumbent still owns the
        // seat: a match transition it left to this reattach is its own to attach.
        if (deferredMatch && incumbent !== null && this.ws === incumbent && this.draftCode && this.draftToken) {
          this.sendMatchReattach(this.draftCode, this.draftToken, incumbent);
        }
        throw new AdapterError("WS_CLOSED", "Failed to send setup frame", true);
      }
      if (unconfirmed !== null) {
        // Ownership of the seat is unknown: retire the incumbent (settling its
        // work) and the candidate. A close or an abort has already settled the
        // initialization; a timeout or a refusal settles it here. Nothing
        // retries a reattach: this adapter schedules no retry, and the lifecycle
        // store's native resume calls `reconnectDraft` once, on a fresh adapter
        // that it disposes when the reattach fails.
        this.retireSwappedIncumbent(incumbent, sourceSocket, attachment.owner);
        // The server's `Error`, surfaced as the `Error` handler surfaces it on
        // an adopted socket: the reattach rejects with its reason and the same
        // event follows. The reattach's own `DraftCommandRefused` never
        // reaches here: it may answer a candidate that holds the seat, so it
        // adopts.
        const refusal = unconfirmed === "refused" ? confirmation!.refusal : null;
        if (unconfirmed === "timeout") {
          this.rejectAttachment(attachment.owner, new AdapterError(
            "WS_CLOSED", "Reconnect was not confirmed in time", true,
          ));
        } else if (unconfirmed === "overflow") {
          this.rejectAttachment(attachment.owner, new AdapterError(
            "WS_CLOSED", "The server sent too much before the reattach was confirmed", true,
          ));
        } else if (refusal !== null) {
          this.rejectAttachment(attachment.owner, new AdapterError("WS_ERROR", refusal.message, true));
        }
        // Retired before any listener runs, so a throwing listener strands
        // nothing. A terminal codec failure that closed the candidate after
        // its setup was written stays with this adapter's next attachment.
        this.abandonCandidate(socket, bootstrap);
        if (this.disposed) return;
        if (refusal !== null) this.emit({ type: "error", message: refusal.message });
        return;
      }
      if (!this.ownsAttachment(attachment) || !this.sockets.has(sourceSocket)) {
        // The frame is on the wire: a ReconnectDraft may already have moved
        // the seat's sender to this candidate, so the incumbent may be deaf.
        this.retireSwappedIncumbent(incumbent, sourceSocket, attachment.owner);
        this.abandonCandidate(socket, bootstrap);
        return;
      }
      // Adoption retires the previous binding only after setup is on the wire
      // and, for a ReconnectDraft, after the server answered on the candidate.
      this.stateCodec.adopt(bootstrap, sourceSocket);
      this.ws = sourceSocket;
      this.acceptedGameSocket = null;
      // An action pending on the replaced socket keeps waiting for its own
      // result there, or that socket's close.
      if (initOwner?.kind !== "reconnect") {
        // Create/Join attach a new draft seat, not the previous draft's Full
        // game. Only replies on this attachment may establish its authority.
        // Pending A work keeps its captured source/key until its own reply.
        this.phase = "lobby";
        this.draftCode = null;
        this.draftToken = null;
        this.seatIndex = null;
        this.seatStream = { kind: "unattached" };
        this.draftView = null;
        this.clearSnapshot();
        this._playerId = null;
        this.activeMatchId = null;
        this._gameCode = null;
        this.activeFullKey = null;
        this.acceptedFullKey = null;
        this.acceptedMatchToken = null;
      }
      this._serverInfo = socket.serverInfo;
      this.retireIdleSockets();
      this.emit({ type: "serverHello", info: socket.serverInfo, compatible: true });
      // A setup reply may already have settled initialization. Attachment
      // identity, not an unsettled initializer, owns the remaining handoff.
      if (this.unfinishedAttachment !== attachment || attachment.controller.signal.aborted
        || this.ws !== sourceSocket) {
        this.abandonSocket(socket);
        return;
      }
      this.startPing();
      // The buffer stays installed through hello callbacks and this whole
      // drain: their synchronous replies must follow the frames admitted before
      // the candidate was published. Index, not an iterator, so appended
      // replies are drained in wire order.
      for (let index = 0; index < setupMessages.length; index++) {
        if (!this.sockets.has(sourceSocket)) return;
        // The buffered frames are the server's answers, which the merge base
        // delivered to the live socket handler. A throw there, or a frame that
        // does not parse, does not undo a committed attachment: it is reported
        // as an uncaught error (as a raw socket's handler reports it; the gzip
        // and codec transports swallow it on live delivery) and the socket and
        // the remaining frames carry on, so a settled initialization never
        // outlives its transport. The exception is a frame that settles the
        // initialization itself (a view, a rejection) throwing before it did:
        // nothing else would, so it fails the attachment.
        try {
          handleMessage(setupMessages[index]!);
        } catch (error) {
          // For a confirmed reattach, a `DraftMatchStart` confirms the candidate
          // but does not settle the reattach (its own result does), so a
          // subscriber that throws on it leaves the bootstrap's remaining frames
          // to settle it. An unconfirmed attachment has no confirming frame: its
          // pending initialization alone decides.
          const settling = parsedSetupFrames.get(setupMessages[index]!);
          const mayStillSettle = confirmation === null
            || (settling !== undefined && settling.type !== "DraftMatchStart");
          if (initOwner !== null && this.pendingInit === initOwner && mayStillSettle) {
            throw error;
          }
          reportUncaughtError(error);
        }
      }
      if (!this.sockets.has(sourceSocket)) return;
      sourceSocket.onmessage = handleMessage;
      // Drained: release the admitted frames (and their parsed envelopes).
      setupMessages.length = 0;
    } catch (error) {
      const failure = error instanceof HandshakeError
        ? new AdapterError("WS_ERROR", error.message, error.kind !== "protocol_mismatch" && error.kind !== "invalid_url")
        // Before a socket exists the failure is an acquisition failure, and the
        // caller gets the normalized WS_ERROR the base adapter produced.
        // After acquisition it is a listener/setup failure and keeps its
        // identity (the setup-send path already throws an AdapterError).
        : socket === null
          ? new AdapterError("WS_ERROR", error instanceof Error ? error.message : String(error), true)
          : error instanceof Error ? error : new Error(String(error));
      this.rejectAttachment(attachment.owner, failure);
      if (socket) this.abandonCandidate(socket, bootstrap);
      if (error instanceof HandshakeError
        && error.kind === "protocol_mismatch" && error.serverInfo
        && this.unfinishedAttachment === attachment && !attachment.controller.signal.aborted) {
        this._serverInfo = error.serverInfo;
        this.emit({ type: "serverHello", info: error.serverInfo, compatible: false });
      }
    } finally {
      if (this.unfinishedAttachment === attachment) this.unfinishedAttachment = null;
    }
  }

  // ── Message handling ───────────────────────────────────────────────

  private handleMessage(
    msg: { type: string; data?: unknown; command_id?: unknown },
    initOwner: DraftInit | null,
    sourceSocket: PhaseSocketTransport,
  ): true | void {
    switch (msg.type) {
      // ── Draft-phase messages ──────────────────────────────────────
      case "DraftCommandAccepted": {
        const data = msg.data as { request_id: unknown; result: DraftCommandResult };
        const owner = this.draftCommandOwner(data.request_id, initOwner, sourceSocket);
        // A result no pending command owns, or of a kind its command does not
        // expect, installs nothing and announces nothing.
        if (owner === null || data.result.type !== expectedResult(owner)) break;
        this.acceptDraftCommand(owner, data.result, sourceSocket);
        if (owner.kind === "action" && owner.saved !== null) this.answerSavedCommand(owner.saved);
        break;
      }

      case "DraftCommandRefused": {
        const data = msg.data as { request_id: unknown; refusal: DraftCommandRefusal };
        const owner = this.draftCommandOwner(data.request_id, initOwner, sourceSocket);
        if (owner === null) break;
        const saved = owner.kind === "action" ? owner.saved : null;
        if (saved !== null && data.refusal.type === "ResultUnsaved") {
          // A saved action's result is not saved yet: the same bytes are sent
          // again until it is, and nothing settles. The view displayed at the
          // first such answer is kept for the resend's result.
          const command = this.draftActionCommand;
          if (command !== null && command.unsaved === null) command.unsaved = { displayed: this.draftView };
          this.scheduleResultUnsavedResend();
          break;
        }
        const error = draftCommandRefusalError(data.refusal);
        this.settleDraftCommand(owner, error);
        if (saved !== null) this.answerSavedCommand(saved);
        this.emit({ type: "draftActionRejected", reason: error.message });
        break;
      }

      case "DraftStateUpdate": {
        // Unsolicited: the pod's fan-out after a change. It settles no
        // command, and is announced only when it became the displayed view.
        const data = msg.data as { view: DraftPlayerView; readings?: unknown; server_now_ms?: unknown };
        const admission = admitNativeDraftPublication(
          data.view,
          data.readings,
          data.server_now_ms,
          this.seatIndex,
          this.seatAttachment,
        );
        if (!admission.ok) {
          this.refuseView(admission.error, sourceSocket, null);
          break;
        }
        if (this.ws === sourceSocket
          && laterNativeDraftView(this.draftView, admission.view) === admission.view) {
          this.draftView = admission.view;
          this.updatePhaseFromView(admission.view);
          this.emit({ type: "draftViewUpdated", view: admission.view });
        }
        break;
      }

      case "DraftMatchStart": {
        const data = msg.data as {
          match_id: string;
          round: number;
          game_code: string;
          full_key?: FullSessionKey;
          player_token: string;
          your_player: PlayerId;
          opponent_name: string;
          opponent_player?: unknown;
        };
        // The opponent's game player is part of the match's identity: the
        // presenter seats the opponent by it, so a frame without a valid one
        // is refused as one without its Full session key is.
        const opponentPlayer = data.opponent_player;
        if (
          !data.full_key
          || data.full_key.game_code !== data.game_code
          || data.full_key.generation < 1
          || !isNonNegativeInteger(opponentPlayer)
          || opponentPlayer === data.your_player
        ) {
          this.emit({
            type: "error",
            message: "Server omitted a valid Full session identity for the draft match.",
          });
          break;
        }
        const sameMatch =
          this.activeMatchId === data.match_id
          && this._gameCode === data.game_code
          && this._playerId === data.your_player
          && fullSessionKeysEqual(this.activeFullKey, data.full_key);
        if (!sameMatch) {
          this.clearSnapshot();
          this.acceptedFullKey = null;
          this.acceptedMatchToken = null;
          this.acceptedGameSocket = null;
          // A new match needs its own GameStarted: reset before any listener
          // can observe the transition.
          this.stateCodec.reset(sourceSocket);
        }
        // Publish the new match authority BEFORE any listener can observe the
        // transition. A synchronous retry from the pending callback must not be
        // stamped for the outgoing match, whose addressed reply is fenced by
        // the new key published here.
        this.phase = "match";
        this.activeMatchId = data.match_id;
        this._playerId = data.your_player;
        this._gameCode = data.game_code;
        this.draftToken = data.player_token;
        this.activeFullKey = data.full_key;
        let releasedPending = false;
        if (!sameMatch) {
          // A command already SENT for the outgoing match on this same socket
          // can never complete: its addressed reply is fenced by the new match
          // key above. Release the slot before listeners can observe it; a
          // command still being claimed is released unsent by its own recheck.
          // The notification itself is deferred until this transition's own
          // setup frame is on the wire, so a throwing subscriber cannot skip it.
          if (this.submission.occupied && this.submissionSocket === sourceSocket
            && this.submissionSent) {
            const revoked = this.submission.drop();
            this.submissionSocket = null;
            this.submissionFullKey = null;
            this.submissionSent = false;
            if (revoked) {
              revoked.reject(new AdapterError(
                "REQUEST_FAILED",
                "The draft match changed before this command completed",
                true,
              ));
              releasedPending = true;
            }
          }
        }
        if (!sameMatch) {
          try {
            if (this.confirmingAttachment !== null) {
              // A reattach interval is open, so this frame came from the
              // incumbent (the candidate's frames are buffered). Once the
              // candidate's ReconnectDraft is on the wire the server attaches
              // the current match on it (`attach_current_draft_match`,
              // phase-server main.rs:2795-2815), and the same request on the
              // incumbent would meet the seat-authority refusal (:13042-13053).
              // The reattach sends it on the incumbent instead if its setup
              // turns out not to have been written.
              this.deferredMatchReattach = this.confirmingAttachment;
            } else if (this.draftCode && this.draftToken) {
              this.sendMatchReattach(this.draftCode, this.draftToken);
            } else {
              this.emit({
                type: "error",
                message: "Cannot attach draft match without draft credentials.",
              });
            }
            this.emit({
              type: "matchStarting",
              matchId: data.match_id,
              fullKey: data.full_key,
              yourPlayer: data.your_player,
              opponentPlayer,
              round: data.round,
              opponentName: data.opponent_name,
              gameCode: data.game_code,
            });
          } finally {
            // The pending clear is the transition's guaranteed completion: a
            // throwing matchStarting subscriber must not suppress it, and a
            // repeated announcement cannot replay it later.
            if (releasedPending) {
              this.emit({ type: "actionPendingChanged", pending: false });
            }
          }
        }
        break;
      }

      case "DraftTimerSync": {
        const data = msg.data as { remaining_ms: number };
        this.emit({ type: "timerSync", remainingMs: data.remaining_ms });
        break;
      }

      case "DraftOver": {
        this.phase = "complete";
        const data = msg.data as { standings: StandingEntry[] };
        this.emit({ type: "draftOver", standings: data.standings });
        break;
      }

      // ── Game-phase messages (mirrors WebSocketAdapter) ─────────────
      case "GameStarted": {
        const data = msg.data as {
          state: GameState;
          your_player: PlayerId;
          state_revision?: number;
          legal_actions?: GameAction[];
          auto_pass_recommended?: boolean;
          end_continuous_effect_offers?: LegalActionsResult["endContinuousEffectOffers"];
          mana_payment_shortcut_actions?: GameAction[];
          spell_costs?: Record<string, ManaCost>;
          legal_actions_by_object?: Record<string, ObjectAction[]>;
          activation_block_reasons?: Record<string, AbilityBlockEntry[]>;
          viewer_interaction?: LegalActionsResult["viewerInteraction"];
          derived?: GameState["derived"];
          full_key?: FullSessionKey;
          player_token?: string;
        };
        if (
          this.activeMatchId === null
          || this._gameCode === null
          || this._playerId !== data.your_player
          || !fullSessionKeysEqual(data.full_key, this.activeFullKey)
        ) {
          break;
        }
        const revision = typeof data.state_revision === "number" ? data.state_revision : null;
        this.acceptedFullKey = data.full_key ?? null;
        this.acceptedMatchToken = typeof data.player_token === "string" && data.player_token.length > 0
          ? data.player_token
          : null;
        if (this.cachedStateRevision !== null && revision !== null
          && revision < this.cachedStateRevision) {
          // A same-key bootstrap that regresses the applied revision must not
          // roll the snapshot back, release the codec's recovery gate, or be
          // announced. On a socket that has not yet been accepted (a
          // replacement whose predecessor's completion already applied a newer
          // revision) it is still the validated bootstrap, so it authorizes the
          // socket: the reattach would otherwise settle on a connection that
          // can never submit.
          if (this.acceptedGameSocket !== sourceSocket) {
            this._playerId = data.your_player;
            this.acceptedGameSocket = sourceSocket;
          }
          break;
        }
        const started = ServerDraftAdapter.snapshotPair(data);
        const startedSnapshot = this.cacheSnapshot(started.state, started.legalResult, sourceSocket);
        this.cachedStateRevision = revision ?? this.cachedStateRevision;
        this._playerId = data.your_player;
        this.acceptedGameSocket = sourceSocket;
        // Accepted after the match/player/full-key guards above and after the
        // snapshot is cached, but before the listener emit.
        this.stateCodec.accept(sourceSocket);
        this.emit({
          type: "gameStateUpdated",
          state: startedSnapshot.state,
          events: [],
          legalResult: startedSnapshot.legalResult,
        });
        return true;
      }

      case "StateUpdate": {
        const data = msg.data as {
          state: GameState;
          events: GameEvent[];
          state_revision?: number;
          legal_actions?: GameAction[];
          auto_pass_recommended?: boolean;
          end_continuous_effect_offers?: LegalActionsResult["endContinuousEffectOffers"];
          mana_payment_shortcut_actions?: GameAction[];
          spell_costs?: Record<string, ManaCost>;
          legal_actions_by_object?: Record<string, ObjectAction[]>;
          activation_block_reasons?: Record<string, AbilityBlockEntry[]>;
          viewer_interaction?: LegalActionsResult["viewerInteraction"];
          log_entries?: GameLogEntry[];
          derived?: GameState["derived"];
          full_key?: FullSessionKey;
        };
        if (!fullSessionKeysEqual(data.full_key, this.acceptedFullKey)) {
          break;
        }
        if (this.cachedStateRevision !== null && typeof data.state_revision === "number"
          && data.state_revision < this.cachedStateRevision) {
          // A decoded recovery Full older than the applied revision must not
          // replace it, and it is not an accepted bootstrap: the codec recovery
          // gate stays closed until a current revision arrives. It may still
          // answer this socket's own correlated command.
          const stale = this.takeSubmission(sourceSocket, msg.command_id);
          if (stale) {
            // The cached board is newer than this frame's: not this command's pair.
            stale.resolve({ events: data.events, log_entries: data.log_entries, delivery: "advanced", stale: true });
            this.emit({ type: "actionPendingChanged", pending: false });
          }
          break;
        }
        const updated = ServerDraftAdapter.snapshotPair(data);
        const updateSnapshot = this.cacheSnapshot(updated.state, updated.legalResult, sourceSocket);
        this.cachedStateRevision = data.state_revision ?? this.cachedStateRevision;
        // A peer's StateUpdate is not an acknowledgement of our command.
        const pending = this.takeSubmission(sourceSocket, msg.command_id);
        if (pending) {
          pending.resolve({ events: data.events, log_entries: data.log_entries });
          this.emit({ type: "actionPendingChanged", pending: false });
        } else {
          this.emit({
            type: "gameStateUpdated",
            state: updateSnapshot.state,
            events: data.events,
            legalResult: updateSnapshot.legalResult,
            logEntries: data.log_entries,
          });
        }
        return true;
      }

      case "ActionRejected": {
        if (!this.matchesSubmissionMatch(sourceSocket)) break;
        const data = msg.data as { rejection?: unknown };
        const pending = this.takeSubmission(sourceSocket, msg.command_id);
        if (pending) {
          // Game-phase action rejection. `ServerDraftAdapter` is a full
          // `EngineAdapter` once the pod's game starts, so it must classify the
          // engine's stale verdicts exactly as the WebSocket and P2P transports
          // do — otherwise a stale `ReorderHand` in a server-hosted draft game
          // still surfaces as the red recoverable error this PR removes
          // everywhere else.
          //
          // The mana-payment preview handler below routes through the same
          // classifier. Deliberately NOT applied to a draft command's
          // `DraftCommandRefused`: that carries a pick/pass refusal, which is
          // not a `GameAction` at all,
          // so no stale-action verdict is possible — it is a separate draft
          // protocol concern and stays a plain recoverable rejection.
          pending.reject(
            isActionRejection(data.rejection)
              ? actionRejectionError(data.rejection)
              : new AdapterError(AdapterErrorCode.WASM_ERROR, "Server sent an invalid action rejection.", false),
          );
          this.emit({ type: "actionPendingChanged", pending: false });
        } else if (this.submission.unmatched(msg.command_id).releasesIndicator) {
          // Legacy servers always released the pending indicator here.
          this.emit({ type: "actionPendingChanged", pending: false });
        }
        break;
      }

      case "ActionFailed": {
        if (!this.matchesSubmissionMatch(sourceSocket)) break;
        const data = msg.data as { message: string };
        const pending = this.takeSubmission(sourceSocket, msg.command_id);
        if (pending) {
          pending.reject(new AdapterError(AdapterErrorCode.REQUEST_FAILED, data.message, true));
          this.emit({ type: "actionPendingChanged", pending: false });
        } else if (this.submission.unmatched(msg.command_id).surfaces) {
          this.emit({ type: "error", message: data.message });
        }
        break;
      }

      case "StateWithheld": {
        if (!this.matchesSubmissionMatch(sourceSocket)) break;
        const data = msg.data as {
          full_key?: FullSessionKey;
          state_revision?: number;
          withheld: WithheldFrame;
          reason: string;
        };
        const completionKey = sourceSocket === this.ws ? this.acceptedFullKey : this.submissionFullKey;
        if (data.withheld.type === "StateUpdate" && fullSessionKeysEqual(data.full_key, completionKey)) {
          const pending = this.takeSubmission(sourceSocket, msg.command_id);
          if (pending) {
            // A notice older than the board already delivered answers its command, and
            // that board shows the command: only a newer revision is withheld.
            const covered = this.cachedStateRevision !== null && typeof data.state_revision === "number"
              && data.state_revision <= this.cachedStateRevision;
            pending.resolve(covered
              ? { events: [], log_entries: [] }
              : { events: [], log_entries: [], delivery: "withheld" });
            this.emit({ type: "actionPendingChanged", pending: false });
          } else if (this.submission.unmatched(msg.command_id).releasesIndicator) {
            this.emit({ type: "actionPendingChanged", pending: false });
          }
        }
        this.emit({ type: "error", message: data.reason });
        break;
      }

      case "ActionNoOp": {
        if (!this.matchesSubmissionMatch(sourceSocket)) break;
        const pending = this.takeSubmission(sourceSocket, msg.command_id);
        if (pending) {
          pending.resolve({ events: [], log_entries: [], delivery: "no-op" });
          this.emit({ type: "actionPendingChanged", pending: false });
        } else if (this.submission.unmatched(msg.command_id).releasesIndicator) {
          // Legacy servers always released the pending indicator here.
          this.emit({ type: "actionPendingChanged", pending: false });
        }
        break;
      }

      case "ManaPaymentPreview": {
        const data = msg.data as { request_id: number; source_ids: ObjectId[] };
        const pending = this.pendingManaPaymentPreviews.get(data.request_id);
        if (pending?.socket === sourceSocket) {
          this.pendingManaPaymentPreviews.delete(data.request_id);
          pending.resolve(data.source_ids);
        }
        break;
      }

      case "ManaPaymentPreviewRejected": {
        const data = msg.data as { request_id: number; rejection?: unknown };
        const pending = this.pendingManaPaymentPreviews.get(data.request_id);
        if (pending?.socket === sourceSocket) {
          this.pendingManaPaymentPreviews.delete(data.request_id);
          // Same shared classifier as the action path above. A preview is
          // answered against the same engine state an action would be, so it
          // can carry the same stale verdict when the state moves underneath
          // the request — and a stale preview is likewise void rather than
          // retryable. Non-stale reasons still classify as recoverable
          // ACTION_REJECTED, so existing surface/retry behavior is unchanged.
          pending.reject(
            isActionRejection(data.rejection)
              ? actionRejectionError(data.rejection)
              : new AdapterError(AdapterErrorCode.WASM_ERROR, "Server sent an invalid mana-payment rejection.", false),
          );
        }
        break;
      }

      case "ManaPaymentPreviewFailed": {
        const data = msg.data as { request_id: number; message: string };
        const pending = this.pendingManaPaymentPreviews.get(data.request_id);
        if (pending?.socket === sourceSocket) {
          this.pendingManaPaymentPreviews.delete(data.request_id);
          pending.reject(new AdapterError(AdapterErrorCode.REQUEST_FAILED, data.message, true));
        }
        break;
      }

      case "InteractionPreview": {
        const data = msg.data as { preview: InteractionPreview };
        const pending = this.takeInteractionPreview(sourceSocket, data.preview.requestId);
        if (pending) {
          pending.resolve(data.preview);
        }
        break;
      }

      case "InteractionPreviewFailed": {
        const data = msg.data as { request_id: string; message: string };
        const pending = this.takeInteractionPreview(sourceSocket, data.request_id);
        if (pending) {
          pending.reject(new AdapterError(AdapterErrorCode.REQUEST_FAILED, data.message, true));
        }
        break;
      }

      case "GameOver": {
        const data = msg.data as { winner: PlayerId | null; reason: string };
        this.endMatchGame(data.winner, data.reason, undefined, sourceSocket);
        break;
      }

      case "TerminalResult": {
        const delivery = ((msg.data ?? {}) as { delivery?: unknown }).delivery;
        // Only a well-formed delivery for the accepted match's exact Full key
        // ends the game. Any other is ignored before it can claim the ending,
        // so the live game keeps its submissions and its connection-loss path.
        if (!isValidFullTerminalDelivery(delivery) || this.acceptedFullKey === null
          || !sameFullSessionKey(this.acceptedFullKey, delivery.key)) break;
        // The recipient is read before the ending clears the accepted match's token.
        const recipient: FullTerminalRecipient = { endpoint: this.serverUrl, playerToken: this.acceptedMatchToken ?? "" };
        // The ending is claimed at admission, before any await.
        this.endMatchGame(delivery.display.winner, delivery.display.reason, delivery.finalView, sourceSocket);
        // The delivery is retained for this seat's Full token before it is
        // acknowledged: the server keeps it until then, and the seat's match
        // credential can retrieve it again.
        void (async () => {
          if (!(await commitFullTerminalDelivery(recipient, delivery))) return;
          if (await acknowledgeFullTerminalDelivery(this.serverUrl, delivery.deliveryId, delivery.credential)) {
            this.emit({ type: "terminalAcknowledged", fullKey: delivery.key });
          }
        })().catch(() => {});
        break;
      }

      case "OpponentDisconnected": {
        const data = msg.data as {
          grace_seconds: number;
          full_key?: FullSessionKey;
        };
        if (!fullSessionKeysEqual(data.full_key, this.acceptedFullKey)) {
          break;
        }
        this.emit({
          type: "opponentDisconnected",
          graceSeconds: data.grace_seconds,
        });
        break;
      }

      case "OpponentReconnected": {
        const data = (msg.data ?? {}) as { full_key?: FullSessionKey };
        if (fullSessionKeysEqual(data.full_key, this.acceptedFullKey)) {
          this.emit({ type: "opponentReconnected" });
        }
        break;
      }

      case "Pong": {
        // Silently consumed — latency tracking not needed for draft adapter.
        break;
      }

      case "Error": {
        // Uncorrelated: it answers no draft command this adapter sends to a
        // draft host, so it settles none and is only surfaced. It is also the
        // server's only answer to a match concession it refused while the game
        // goes on, so the accepted match may be conceded again.
        if (this.matchConcedeSentFor !== null && this.acceptedFullKey !== null
          && sameFullSessionKey(this.matchConcedeSentFor, this.acceptedFullKey)) {
          this.matchConcedeSentFor = null;
        }
        const data = msg.data as { message: string };
        this.emit({ type: "error", message: data.message });
        break;
      }

      case "RequestRejected": {
        // The refusal of a match attachment, sent after the reattach's own
        // `Reconnected`, which already settled the reattach and granted the
        // seat's stream. It settles nothing and is only surfaced, in the
        // server's words; a reason that is not text surfaces nothing.
        const { reason } = (msg.data ?? {}) as { reason?: unknown };
        if (typeof reason === "string") this.emit({ type: "error", message: reason });
        break;
      }
    }
  }

  /**
   * Ends the announced match, once: by the server's `GameOver`, or by its
   * admitted terminal delivery with that delivery's final view. A match
   * already ended, or never announced, ends nothing, so a game that receives
   * both frames ends once in either order. The server reports the match
   * result itself; the adapter sends no result.
   */
  private endMatchGame(
    winner: PlayerId | null,
    reason: string,
    finalView: GameState | undefined,
    sourceSocket: PhaseSocketTransport,
  ): void {
    const endedKey = this.activeFullKey;
    if (this.activeMatchId === null || endedKey === null) return;
    // A command already sent for the ending match on this socket can no
    // longer be answered by an exact completion: the match key it is
    // addressed to is cleared below. Settle it here, as a match transition
    // does, so its promise and slot do not outlive the match.
    if (this.submission.occupied && this.submissionSocket === sourceSocket && this.submissionSent) {
      const revoked = this.submission.drop();
      this.submissionSocket = null;
      this.submissionFullKey = null;
      this.submissionSent = false;
      revoked?.reject(new AdapterError(
        "REQUEST_FAILED",
        "The draft match ended before this command completed",
        true,
      ));
    }
    this.phase = "between_rounds";
    this.activeMatchId = null;
    this._gameCode = null;
    this.activeFullKey = null;
    this.acceptedFullKey = null;
    this.acceptedMatchToken = null;
    if (this.acceptedGameSocket === sourceSocket) this.acceptedGameSocket = null;
    this.clearSnapshot();
    this.emit({ type: "actionPendingChanged", pending: false });
    this.emit({
      type: "gameOver",
      winner,
      reason,
      fullKey: endedKey,
      ...(finalView === undefined ? {} : { finalView }),
    });
  }

  /**
   * Maps DraftPlayerView.status to the adapter's internal phase.
   * Called when a view from a command's result or a DraftStateUpdate is installed.
   */
  private updatePhaseFromView(view: DraftPlayerView): void {
    switch (draftViewPresentation(view).podPhase) {
      case "lobby":
        this.phase = "lobby";
        break;
      case "drafting":
        this.phase = "drafting";
        break;
      case "review":
        this.phase = "review";
        break;
      case "deckbuilding":
        this.phase = "deckbuilding";
        break;
      case "pairing":
      case "roundComplete":
        this.phase = "between_rounds";
        break;
      case "matchInProgress":
        // Don't override "match" — DraftMatchStart sets it with game details.
        if (this.phase !== "match") {
          this.phase = "between_rounds";
        }
        break;
      case "complete":
      case "error":
        this.phase = "complete";
        break;
    }
  }

  // ── Reconnect ──────────────────────────────────────────────────────

  /**
   * Reattaches this adapter's seat. A fresh adapter takes the seat from a
   * stored `credential`; one already holding a different seat refuses it
   * before opening anything.
   */
  async reconnectDraft(credential?: NativeDraftCredential, isOwnerCurrent?: () => boolean): Promise<void> {
    // The seat checks need nothing prepared: refuse at once, as before.
    const heldSeat = this.draftCode !== null || this.draftToken !== null;
    if (credential && heldSeat
      && (this.draftCode !== credential.draftCode || this.draftToken !== credential.playerToken)) {
      throw new AdapterError("PHASE_ERROR", "This adapter holds a different draft seat", false);
    }
    if (!(credential ?? (this.draftCode && this.draftToken))) {
      throw new AdapterError("WS_ERROR", "No draft session to reconnect to", false);
    }
    const attempt = this.beginAttachmentAttempt(isOwnerCurrent);
    if (attempt.prepared) await attempt.prepared;
    attempt.assertCurrent();
    if (credential) {
      if (this.draftCode === null && this.draftToken === null) {
        this.draftCode = credential.draftCode;
        this.draftToken = credential.playerToken;
        this.seatIndex = credential.seatIndex;
      } else if (this.draftCode !== credential.draftCode || this.draftToken !== credential.playerToken) {
        throw new AdapterError("PHASE_ERROR", "This adapter holds a different draft seat", false);
      }
    }
    const draftCode = this.draftCode;
    const playerToken = this.draftToken;
    if (!draftCode || !playerToken) {
      throw new AdapterError("WS_ERROR", "No draft session to reconnect to", false);
    }

    return new Promise<void>((resolve, reject) => {
      const requestId = this.mintDraftRequestId();
      const stream = this.seatStream;
      const seatIndex = this.seatIndex;
      // An attached seat asks about the command it saved and has not seen
      // answered, from its own memory; a seat this adapter has not attached
      // asks about the one its store holds, read inside the attachment.
      const asked = stream.kind === "granted" ? stream.unanswered : null;
      const init: DraftInit = { kind: "reconnect", draftCode, playerToken, requestId, resolve, reject, asked };
      this.beginAttachment(
        { type: "init", init },
        stream.kind === "unattached" && seatIndex !== null
          ? {
            kind: "freshReattach",
            seat: { endpoint: this.commandEndpoint, draftCode, seatIndex, playerToken },
            requestId,
          }
          : { kind: "ready", frame: reconnectDraftFrame(draftCode, playerToken, requestId, asked) },
      );
    });
  }

  // ── Utilities ──────────────────────────────────────────────────────

  private startPing(): void {
    if (this.pingInterval) {
      clearInterval(this.pingInterval);
    }
    this.pingInterval = setInterval(() => {
      this.send({ type: "Ping", data: { timestamp: Date.now() } });
    }, 5000);
  }

  /** Writes one frame on `ws`, announcing a failure as an `error` event. */
  private send(msg: unknown, ws: PhaseSocketTransport | null = this.ws): boolean {
    const failure = this.trySend(msg, ws);
    if (failure !== null) this.emit({ type: "error", message: failure });
    return failure === null;
  }

  /**
   * Writes one frame on `ws` and returns why it could not, announcing nothing:
   * a caller that holds a command settles it first and then announces the
   * failure, so a throwing `error` listener cannot strand it.
   */
  private trySend(msg: unknown, ws: PhaseSocketTransport | null = this.ws): string | null {
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      return "Cannot send message: WebSocket is not open.";
    }
    try {
      ws.send(JSON.stringify(msg));
      return null;
    } catch (err) {
      return `Failed to send message: ${
        err instanceof Error ? err.message : String(err)
      }`;
    }
  }

  /** Writes a saved frame's exact text on `ws`, as {@link trySend} writes a frame. */
  private trySendText(text: string, ws: PhaseSocketTransport): string | null {
    if (ws.readyState !== WebSocket.OPEN) {
      return "Cannot send message: WebSocket is not open.";
    }
    try {
      ws.send(text);
      return null;
    } catch (err) {
      return `Failed to send message: ${
        err instanceof Error ? err.message : String(err)
      }`;
    }
  }

  /** Rejects every pending preview, or only those sent on `onlySocket` when given. */
  private rejectPendingManaPaymentPreviews(error: Error, onlySocket?: PhaseSocketTransport): void {
    for (const [requestId, { socket, reject }] of this.pendingManaPaymentPreviews) {
      if (onlySocket && socket !== onlySocket) continue;
      this.pendingManaPaymentPreviews.delete(requestId);
      reject(error);
    }
  }

  private rejectPendingInteractionPreviews(error: Error, onlySocket?: PhaseSocketTransport): void {
    for (const [socket, previews] of this.pendingInteractionPreviews) {
      if (onlySocket && socket !== onlySocket) continue;
      this.pendingInteractionPreviews.delete(socket);
      for (const { reject } of previews.values()) reject(error);
    }
  }

  dispose(): void {
    this.disposed = true;
    this.attachmentAttempt += 1;
    if (this.pingInterval) {
      clearInterval(this.pingInterval);
      this.pingInterval = null;
    }
    // Publish disposal before closing any source; native close may synchronously reenter.
    this.ws = null;
    this.clearSnapshot();
    this._playerId = null;
    this._gameCode = null;
    this.draftCode = null;
    this.draftToken = null;
    this.draftView = null;
    this.seatIndex = null;
    this.activeMatchId = null;
    this.activeFullKey = null;
    this.acceptedFullKey = null;
    this.acceptedMatchToken = null;
    this.acceptedGameSocket = null;
    this.stateCodec.release();
    this.submission.drop()?.reject(
      new AdapterError("WS_CLOSED", "Adapter disposed during action", true),
    );
    this.submissionSocket = null;
    this.submissionFullKey = null;
    this.submissionSent = false;
    this.rejectPendingManaPaymentPreviews(
      new AdapterError("WS_CLOSED", "Adapter disposed during mana-payment preview", true),
    );
    this.rejectPendingInteractionPreviews(
      new AdapterError("WS_CLOSED", "Adapter disposed during interaction preview", true),
    );
    this.settleDraftAction(new AdapterError("WS_CLOSED", "Adapter disposed during draft operation", true));
    this.clearResultUnsavedResend();
    this.seatStream = { kind: "unattached" };
    this.matchReattach = null;
    const disposed = new AdapterError("WS_CLOSED", "Adapter disposed before draft started", true);
    this.settleInit(this.pendingInit, disposed);
    this.cancelAttachment(disposed);
    for (const socket of this.sockets) this.releaseSocket(socket);
    this._serverInfo = null;
    this.emit({ type: "actionPendingChanged", pending: false });
    this.listeners = [];
  }
}
