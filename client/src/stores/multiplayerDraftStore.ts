import { isDraftRoomHostEndpoint } from "../network/draftProtocol";
import { activateOwnGameSleeve } from "../services/gameSleeves";
/**
 * Zustand store for multiplayer P2P draft state.
 *
 * Separate from `draftStore` (Quick Draft, single-player) because the
 * multiplayer draft lifecycle is fundamentally different:
 * - Host/guest asymmetry (host runs WASM, guest is stateless receiver)
 * - Lobby phase with seat management before draft starts
 * - Network events (disconnect, reconnect, kick, pause/resume)
 * - Pairing and match handoff after deckbuilding
 *
 * The store wraps `DraftPodHostAdapter` or `DraftPodGuestAdapter` and
 * projects their events into reactive Zustand state for the React UI.
 */

import type { NavigateOptions } from "react-router";
import { create, type StateCreator } from "zustand";

import type {
  DeckRegistrationRoute,
  DraftCardInstance,
  DraftPlayerView,
  DraftViewPresentation,
  LocalFifoSelection,
  PairingView,
  SeatPublicView,
  SharedStackPileDecision,
  StandingEntry,
} from "../adapter/draft-adapter";
import { draftSelectionPickCount, draftViewPresentation, draftViewPrompt, sameDraftPrompt } from "../adapter/draft-adapter";
import type { EngineAdapter, GameAction, GameEvent, GameLogEntry, GameState, MatchScore, PlayerId, SubmitResult } from "../adapter/types";
import { AdapterError, AdapterErrorCode } from "../adapter/types";
import type { AcceptedDraftDeckOwner, DraftCommanderLaunch, DraftMatchDeckPayload, DraftMatchLaunch, DraftMatchSettlement, DraftPauseReason } from "../network/draftProtocol";
import type { DraftCardPlacement, DraftWorkspaceState, WorkspaceEditBaseline } from "../components/draft/workspace/types";
import { autosaveDraftDeck } from "../services/draftDeckAutosave";
import { ordinaryP2PDraftRoute, usesExactP2PDraftDecks } from "../adapter/p2p-draft-host";
import { captureSubmissionArtPreferences, captureSeatSleeve, submitDeckList } from "../services/deckSubmission";
import {
  addWorkspaceAddition,
  appendWorkspaceInstanceToResolvedDestination,
  applyWorkspaceSuggestion,
  createDraftWorkspaceState,
  DEFAULT_PHYSICAL_DRAFT_ZONE,
  placeArrivingPoolCards,
  projectWorkspaceRegistration,
  reconcileDraftWorkspace,
  registeredWorkspace,
  unplacedPoolIds,
  updateWorkspacePlacement,
} from "../components/draft/workspace/workspacePlacement";
import { getArrivingCardBoardPreferences } from "../components/draft/workspace/workspacePreferences";
import {
  countProjectedNames,
  makeVirtualBasicInstanceId,
  projectWorkspaceLandCounts,
  projectWorkspaceMainDeck,
  projectWorkspacePartition,
  projectWorkspaceSubmission,
  removeVirtualBasic,
  type DraftWorkspacePartition,
} from "../components/draft/workspace/workspaceProjection";
import type { AISeatBinding } from "../game/controllers/aiController";
import { createGameLoopController, type GameLoopController } from "../game/controllers/gameLoopController";
import { dispatchAction, processRemoteUpdate } from "../game/dispatch";
import { clearPromptOverlayState } from "../game/sessionCleanup";
import { recoverFullTerminal } from "../services/fullTerminalRecovery";
import { sameFullSessionKey } from "../services/fullSessionKey";
import type { P2PGuestAdapter, P2PHostAdapter } from "../adapter/p2p-adapter";
import type { SeatKind, SeatMutation } from "../multiplayer/seatTypes";
import type { HostResult, JoinResult } from "../network/connection";
import { assertDraftRoomHostBinding, hasRetainedDraftRoomClosure, loadDraftRoomHostSessionStrict } from "../services/gamePersistence";
import { clearP2PSession, loadP2PSessionStrict } from "../services/p2pSession";
import { loadP2PTerminalResult } from "../services/p2pTerminalResult";
import { debugLog } from "../game/debugLog";
import { reportStructuredActionRejection } from "../game/actionRejectionReporter";
import { resyncFromAdapterSafely } from "../game/staleStateWatchdog";
import { nextGameSessionGeneration, useGameStore } from "./gameStore";
import { presentTerminalResult } from "./terminalResult";
import { adoptLoadedReturnMode, priorityModeAtLoadStart, type PriorityModeAtLoad } from "./loadedReturnMode";
import {
  DraftPodHostAdapter,
  preflightDraftPodHostRecovery,
  UnreadableSavedDraftError,
  type DraftPodHostConfig,
  type DraftPodHostEvent,
  type DraftPodHostInstallation,
  type DraftPodHostPublication,
  type DraftPodHostStatus,
} from "../adapter/draftPodHostAdapter";
import { Draft27IncompatibilityError, type Draft27CompatibilityError } from "../adapter/draft-compatibility";
import {
  DraftPodGuestAdapter,
  type DraftPodGuestConfig,
  type DraftPodGuestEvent,
  type DraftPodGuestStatus,
} from "../adapter/draftPodGuestAdapter";
import type { DraftGuestRecoveryFailure, DraftGuestRecoveryPointer } from "../adapter/p2p-draft-guest";
import {
  ServerDraftAdapter,
  nativeDraftAttachmentEnded,
  nativeDraftReadingsOf,
  type CreateDraftSettings,
  type NativeDraftMatchIdentity,
  type NativeDraftReadings,
  type ServerDraftAdapterEvent,
} from "../adapter/server-draft-adapter";
import type { FullSessionKey } from "../adapter/ws-adapter";
import {
  bindNativeDraftMatch,
  canonicalNativeDraftEndpoint,
  captureDraftHostLocator,
  clearActiveDraftPodFor,
  clearActiveDraftGuest,
  clearActiveDraftGuestIfCurrent,
  clearDraftSettlementOutbox,
  clearDraftRoomLaunch,
  clearNativeDraftCapability,
  clearUnusableNativeDraft,
  inspectActiveNativeDraft,
  loadDraftIntergameCommands,
  loadDraftHostSession,
  loadDraftRoomLaunch,
  draftMatchGameId,
  isDraftRoomLaunchForRoute,
  isDraftRoomLaunchForSeat,
  loadActiveDraftPod,
  inspectActiveDraftGuest,
  loadDraftGuestSession,
  loadDraftSettlementOutbox,
  loadNativeDraftCapability,
  loadNativeDraftMatch,
  prepareDraftHostLocator,
  releaseNativeDraftMatch,
  resolveActiveDraftPod,
  resolveDraftHostLocatorPredecessor,
  sameActiveDraftGuestCapture,
  saveActiveDraftPod,
  saveDraftIntergameCommands,
  saveDraftSettlementOutbox,
  saveDraftRoomLaunch,
  saveNativeDraftCapability,
  withActiveDraftPointer,
  type ActiveDraftGuestMetaCapture,
  type ActiveDraftPodMeta,
  type ActiveDraftPodPhase,
  type ActiveDraftPointerTxn,
  type ActiveNativeDraftPointer,
  type DraftHostLocatorPublication,
  type NativeDraftCapabilityHold,
  type PersistedDraftGuestSession,
  type NativeDraftRepublication,
} from "../services/draftPersistence";
import { getEffectiveOffline } from "./connectivityStore";
import { assertNever } from "../utils/assertNever";
import {
  commandAcknowledgement,
  consumeIntergamePermit,
  draftIntergameDigest,
  IntergameCommandController,
  type DraftIntergameCommand,
  type DraftIntergameCommandAck,
  type DraftIntergameCommandPayload,
} from "../services/intergameCommandLedger";
import { acknowledgesSelection, poolMultiplicity } from "./draftPickAcknowledgement";
import type {
  DraftAutoPickPlacementHints,
  DraftInteractionGenerationCause,
  DraftPickDestination,
  DraftPickOutcome,
  DraftPickPlacementHint,
  PendingDraftPickIntent,
} from "./draftStore";
import { DRAFT_DECK_SESSION_KEY } from "./draftStore";
import { FORMAT_DEFAULTS } from "./multiplayerStore";
import { draftSessionFormatConfig } from "../services/draftFormatConfig";

// ── Types ──────────────────────────────────────────────────────────────

export type DraftRole = "host" | "guest";

/** Which transport carries the published session: a P2P pod or a server-hosted draft. */
export type DraftTransport = "p2p" | "native";

export const DRAFT_OFFLINE_ERROR = "offline.startUnavailable";
/**
 * A native start the server refused while the readings beside the displayed
 * view say it waits for seats: the lobby reads it as the published filled count.
 */
export const DRAFT_START_SEATS_UNFILLED = "lobby.seatsFilled";
/** The pod store's error key for a saved pod the draft engine refuses. */
export const DRAFT_RECOVERY_INCOMPATIBLE_ERROR = "podError.incompatible";
/** The pod store's error key for a recovery that could not connect or start. */
export const DRAFT_RECOVERY_CONNECTION_ERROR = "podError.connection";
/** The pod store's error key for a saved pod the draft engine cannot read. */
export const DRAFT_RECOVERY_UNREADABLE_ERROR = "podError.unreadable";
/** The pod store's error key for a native seat whose private record could not be written. */
export const DRAFT_RECOVERY_SAVE_ERROR = "podError.recoverySave";
/** The lifecycle store's error key for a start asked of a pod that is still being closed. */
export const DRAFT_ENDING_ERROR = "podError.ending";

export type GuestDraftResumeOutcome = "resumed" | "absent" | "invalid" | "failed" | "offline" | "superseded";

export interface DraftRoomLeaveReference {
  readonly capabilityId: string;
  readonly gameId: string;
  readonly lifetime: string;
}

type ClosedDraftMatch = {
  readonly status: "closed";
  readonly cleanup?: DraftRoomLeaveReference;
  readonly destinationVisit?: string;
};

type DraftMatchHostDeparture = {
  readonly status: "hostLeft";
  readonly destinationVisit: string;
  readonly cleanup?: never;
};

export type DraftMatchPodReturn = ClosedDraftMatch | DraftMatchHostDeparture;

export type DraftMatchRecoveryOutcome =
  | { readonly status: "started"; readonly gameId: string }
  | DraftMatchPodReturn
  | { readonly status: "unavailable" };

/** The pod store owns the capture; this store owns preflight and adapter life. */
export interface HostedDraftRecoveryAttempt {
  config: DraftPodHostConfig;
  isCurrent: () => boolean;
  /**
   * Ends the committed host, as `config.signal` does for `hostDraft`.
   * `config.signal` here ends only the attempt, before its commit.
   */
  routeSignal?: AbortSignal;
  /**
   * Called once, synchronously, inside the fenced commit: after the recovering
   * host is installed and before its buffered events are delivered.
   */
  onCommitted?: () => void;
}

/** A deck confirmation the store declined to submit; the deck dialog reads a rejection as a failure. */
export class DraftDeckNotSubmittedError extends Error {
  constructor() {
    super("Draft deck was not submitted");
    this.name = "DraftDeckNotSubmittedError";
  }
}

/** Every value `resumeHostedDraft` returns, and nothing else. */
export type HostedDraftRecoveryOutcome =
  | "resumed"
  /** This tab still holds the pod, but its Leave or teardown has begun and is not finished: nothing opened. */
  | "ending"
  | "incompatible"
  | "unreadable"
  | "initializationFailure"
  | "aborted"
  | "offline"
  | "superseded";

/**
 * A new host's configuration. It carries no recovery: a saved host recovers
 * through `resumeHostedDraft`.
 */
export type NewDraftPodHostConfig = DraftPodHostConfig & { readonly recovery?: never };

/**
 * How a `hostDraft` / `joinDraft` attempt settled. `"superseded"`: the attempt
 * no longer owned the pod session when it settled, so the store's state is not
 * its result and the caller must not act on it. `"failed"` carries the
 * attempt's own error, `null` when it recorded none, and, for a guest's
 * compatibility refusal, that refusal's code.
 */
export type DraftSessionOpenOutcome =
  | { readonly status: "opened" }
  | { readonly status: "failed"; readonly error: string | null; readonly code?: Draft27CompatibilityError["code"] }
  | { readonly status: "superseded" };

/**
 * Who reports a failed `joinDraft`. `"store"`: the attempt's state stays in the
 * store for the pod page to render. `"caller"`: the caller reports the outcome's
 * `error`, and the store keeps none of the attempt's state.
 */
export type DraftJoinFailureReport = "store" | "caller";

/**
 * How a native resume settled. Only `"resumed"` writes the store; a refusal's
 * code travels in the outcome, never through published state.
 */
export type NativeDraftResumeOutcome =
  | { readonly status: "resumed" | "absent" | "invalid" | "offline" | "superseded" }
  | { readonly status: "failed"; readonly error: string | null; readonly code?: Draft27CompatibilityError["code"] };

/**
 * The pod SESSION's phase.
 *
 * Every member is the projection of an engine or adapter session status — the
 * union of the ranges of `draftViewPresentation`, `hostStatusToPhase` and
 * `guestStatusToPhase`. Nothing else belongs here.
 *
 * The Bo3 intergame window is deliberately NOT a member: the pod session is
 * `MatchInProgress` for the whole match, individual games included. See
 * {@link DraftPodScreen} and {@link draftPodScreen}.
 */
export type MultiplayerDraftPhase =
  | "idle"
  | "connecting"
  | "lobby"
  | "drafting"
  | "review"
  | "deckbuilding"
  | "pairing"
  | "matchInProgress"
  | "roundComplete"
  | "complete"
  | "error"
  | "kicked"
  | "hostLeft";

/** True only while a connected pod role has a live draft-session phase. */
export function isMultiplayerDraftPodLive(
  state: { role: DraftRole | null; phase: MultiplayerDraftPhase },
): boolean {
  return state.role !== null && (
    state.phase === "connecting"
    || state.phase === "lobby"
    || state.phase === "drafting"
    || state.phase === "review"
    || state.phase === "deckbuilding"
    || state.phase === "pairing"
    || state.phase === "matchInProgress"
    || state.phase === "roundComplete"
  );
}

/** The phases the pod page shows on its drafting workspace. */
/**
 * How a pod seat's deck submission registers, and so what its sideboard is
 * (CR 100.4b): a P2P seat on a names-only route (`submitDeck`'s branch on
 * `usesExactP2PDraftDecks`) registers by name; a native seat and an exact P2P
 * route register their exact drafted copies.
 */
export function podDeckRegistrationRoute(native: boolean, view: DraftPlayerView): DeckRegistrationRoute {
  return native || usesExactP2PDraftDecks(view) ? "exact-copies" : "names";
}

export function isDraftPodWorkspacePhase(phase: MultiplayerDraftPhase): boolean {
  return phase === "drafting" || phase === "review";
}

/**
 * The screen the pod UI shows.
 *
 * Every member but `betweenGames` is a `MultiplayerDraftPhase` — the projection
 * of the pod session's engine/adapter status. `betweenGames` is not a sibling of
 * `matchInProgress`: the pod session is `MatchInProgress` for the whole match,
 * individual games included, so the Bo3 intergame window is a refinement *within*
 * that phase, not an alternative to it. Keeping it out of `MultiplayerDraftPhase`
 * is what stops the five status writers (`statusChanged`, `viewUpdated`,
 * `draftStarted` on the host; `statusChanged`, `viewUpdated` on the guest) from
 * overwriting it — the clobber is no longer a rule to remember, it is a value
 * `tsc` refuses to accept.
 */
export type DraftPodScreen = MultiplayerDraftPhase | "betweenGames";

/**
 * Single authority for which pod screen the store's state calls for.
 *
 * The overlay is called for exactly while BOTH hold:
 *   1. the pod session is still in a match (`phase === "matchInProgress"`), and
 *   2. an intergame prompt is live (`sideboardPrompt !== null`).
 *
 * Conjunct 1 is released by every writer that moves the pod session on — round
 * boundary, tournament end, `Abandoned`, adapter error, `kicked`, `hostLeft`,
 * `leave`, `reset`. Conjunct 2 is released by the four writers that end the
 * window: `bo3GameStarted`, host `bo3GameStart`, guest `bo3GameStart`, and
 * `disposeMatchAdapter`.
 *
 * Conjunct 2 is an inference from a proxy, and the proxy's lifecycle has a hole:
 * nothing closes the window when the pod host's intergame orchestration
 * deadlocks. Do NOT "fix" that by latching a flag — a latch is what the phase
 * member was and what stranded the user. The deadlock's release is the viewer's,
 * via `DraftPodPage`'s local overlay dismissal, which suppresses the *rendering*
 * without touching this state.
 *
 * Keyed on `sideboardPrompt` alone, not `sideboardPrompt || playDrawPrompt`,
 * because `playDrawPrompt` is strictly nested inside it: the writers that set it
 * (`bo3ChoosePlayDraw`, host and guest) leave `sideboardPrompt` untouched, all
 * three writers that set `sideboardPrompt` null `playDrawPrompt`, and every
 * writer that clears one clears both. A `playDrawPrompt !== null` disjunct would
 * be unreachable, so no test could discriminate it. The nesting is pinned
 * directly instead — see the store tests.
 */
export function draftPodScreen(
  state: Pick<MultiplayerDraftState, "phase" | "sideboardPrompt">,
): DraftPodScreen {
  return state.phase === "matchInProgress" && state.sideboardPrompt !== null
    ? "betweenGames"
    : state.phase;
}

/**
 * Stable identity of the live intergame prompt, or `null` when none is live.
 *
 * Exists so a viewer's decision to hide the overlay can be scoped to the prompt
 * it was made about. Returning a primitive keeps it usable as a zustand selector
 * without `useShallow`.
 *
 * The third component is not redundant. One intergame window delivers TWO
 * prompts, and they carry the same `matchId` and the same `gameNumber`:
 * `transitionToPlayDraw` (`p2p-draft-host.ts`) sends the play/draw prompt with
 * `gameNumber: state.gameNumber`, and `bo3ChoosePlayDraw` sets `playDrawPrompt`
 * while leaving `sideboardPrompt` set. Without the discriminator a dismissal
 * made about sideboarding would carry straight over and suppress the play/draw
 * decision — a different decision, on a 10-second timer that auto-chooses
 * (`startPlayDrawTimer` -> `autoChoosePlayDraw`).
 *
 * Note that `playDrawPrompt`'s nesting inside `sideboardPrompt` has OPPOSITE
 * consequences at the two layers, and both are deliberate: `draftPodScreen`
 * keys on `sideboardPrompt` alone because the nesting means there is only one
 * screen answer, while this key must discriminate the prompt type precisely
 * because the nesting means the two prompts otherwise share an identity.
 */
export function intergamePromptKey(
  state: Pick<MultiplayerDraftState, "sideboardPrompt" | "playDrawPrompt">,
): string | null {
  return state.sideboardPrompt
    ? `${state.sideboardPrompt.matchId}#${state.sideboardPrompt.gameNumber}#${state.playDrawPrompt ? "pd" : "sb"}`
    : null;
}

/** Whether the socket a native seat's game runs on is still the seat's: `lost` once it closed. */
export type NativeMatchConnection = "open" | "lost";

/** The game a native seat plays for one draft match, as the server announced and started it. */
export interface NativeMatchSeat {
  gameId: string;
  matchId: string;
  fullKey: FullSessionKey;
  yourPlayer: PlayerId;
  /** The opponent's player in the game, as the server assigned it. */
  opponentPlayer: PlayerId;
  opponentName: string;
  /** Whether the socket this seat's game runs on is still the seat's. */
  connection: NativeMatchConnection;
}

export interface PairingInfo {
  round: number;
  table: number;
  opponentName: string;
  matchHostPeerId: string;
  matchId: string;
}

interface MultiplayerDraftState {
  role: DraftRole | null;
  /** The installed owner's transport; null while no session is published. */
  transport: DraftTransport | null;
  phase: MultiplayerDraftPhase;
  roomCode: string | null;
  /** Existing host-lifecycle identity; never infer ownership from room code. */
  hostPersistenceId: string | null;
  draftCode: string | null;
  seatIndex: number | null;
  view: DraftPlayerView | null;
  /**
   * The readings the server published beside `view`, written with it; null
   * for a view that arrived without them, for every P2P view, and once the
   * native attachment that published them has ended or its view was refused.
   */
  nativeReadings: NativeDraftReadings | null;
  seats: SeatPublicView[];
  joined: number;
  total: number;
  paused: boolean;
  pauseReason: DraftPauseReason | null;
  pairing: PairingInfo | null;
  error: string | null;
  /** Recovery-only failure semantics, retained for an explicit retry CTA. */
  guestRecoveryFailure: DraftGuestRecoveryFailure | null;
  selectedCard: string | null;
  workspaceState: DraftWorkspaceState | null;
  pendingPickIntent: PendingDraftPickIntent | null;
  interactionGeneration: number;
  /**
   * What issued `interactionGeneration`, published in the same update as it:
   * `"lifecycle"` when an owner's install, a leave or a reset replaced the
   * session; `"accepted-selection"` when a pick's own accepted view moved the
   * engine's prompt; `"engine-prompt"` when any other view moved it.
   */
  interactionGenerationCause: DraftInteractionGenerationCause;
  pickInteractionLocked: boolean;
  workspaceSyncError: string | null;
  mainDeck: string[];
  landCounts: Record<string, number>;
  timerRemainingMs: number | null;
  standings: StandingEntry[];
  currentRound: number;
  nextPairingRound: number;
  pairings: PairingView[];
  /** Full deck submitted during deckbuilding (mainDeck + lands). */
  submittedDeck: string[];
  submittedWorkspaceState: DraftWorkspaceState | null;
  /**
   * CR 702.139a: the companion the player's last accepted submission
   * designated, or null. A later resubmission (between rounds) starts from it,
   * so only an explicit removal in the builder clears the designation.
   */
  submittedCompanion: string | null;
  submittedPartition: DraftWorkspacePartition | null;
  intergameWorkspaceState: DraftWorkspaceState | null;
  matchPairing: DraftMatchLaunch | null;
  matchAdapter: unknown | null;
  /**
   * A native seat's game for the current draft match, bound once the server
   * accepted that match's `GameStarted`; null before then and on every other
   * transport. Its seat is the server's `your_player`.
   */
  nativeMatchSeat: NativeMatchSeat | null;
  /**
   * The Commander pod's launch into ONE shared N-seat game.
   *
   * `commanderLaunch` is written to a NON-NULL value only from a
   * `commanderLaunch` event arm — the host's in `handleHostEvent` and the
   * guest's in `handleGuestEvent` — never directly by `launchCommanderGame` or
   * `joinCommanderGame`. Three writers clear it DELIBERATELY:
   * `disposeMatchAdapter`, but ONLY when a `matchAdapter` exists (its opening
   * guard); `cancelCommanderLaunch`; and `launchCommanderGame`'s failure arm
   * (the `set({ error })` in its catch). The last two must clear it explicitly
   * BECAUSE that guard excludes both paths — the store's `matchAdapter` is not
   * assigned until the success path, after `installMatchRuntime` returns.
   *
   * It is ALSO cleared by every new-session write — `replaceDraftSession`, and
   * the `set(initialState)` writes of the route-owner aborts and `ownFailure` —
   * not only `leave`/`reset`. Do not read the deliberate list above as
   * exhaustive; grep `replaceDraftSession\|set(initialState)` for the full set.
   */
  commanderLaunch: DraftCommanderLaunch | null;
  /** This client's own seat in the launched Commander game. */
  commanderSeat: number | null;
  /**
   * Guest: a `joinCommanderGame` is bringing its adapter up right now.
   *
   * The OBSERVABLE half of `commanderJoinInFlight`, which is module-local and
   * so cannot be selected from. The guest's join parks on `initializeGame()`
   * until every live seat has joined AND the host has called
   * `startPregameGame` — minutes, at a full table — and without this the Join
   * button is indistinguishable from a dead one for that whole span. The host
   * already had an observable for the same wait in `commanderLaunch`; this is
   * the guest's.
   *
   * A boolean rather than a narrowing type because the axis really is binary
   * and carries nothing: the room code, deck and game id all live on
   * `commanderLaunch`, which stays set for the whole join. Same shape as this
   * store's other in-flight flags (`paused`, `pickInteractionLocked`).
   */
  commanderJoinPending: boolean;
  /** Bo3: sideboard prompt state between games. */
  sideboardPrompt: {
    matchId: string;
    gameNumber: number;
    score: MatchScore;
    loserSeat: number | null;
    timerMs: number;
  } | null;
  /** Bo3: play/draw choice prompt. */
  playDrawPrompt: {
    matchId: string;
    gameNumber: number;
    score: MatchScore;
    timerMs: number;
  } | null;
  /** Bo3: whether this player has submitted their sideboard. */
  sideboardSubmitted: boolean;
}

interface MultiplayerDraftActions {
  /** Dismiss the current phase-scoped error banner. */
  clearError: () => void;
  /** Host: create a new draft pod and start accepting guests. */
  /** `"opened"` only after the current adapter initialized and remains owned. */
  hostDraft: (config: NewDraftPodHostConfig) => Promise<DraftSessionOpenOutcome>;
  /**
   * Typed host-recovery handoff. It verifies the carried source before the
   * ordinary host lifecycle can detach an installed adapter.
   */
  resumeHostedDraft: (attempt: HostedDraftRecoveryAttempt) => Promise<HostedDraftRecoveryOutcome>;
  /** Guest: join an existing draft pod by room code. */
  joinDraft: (
    config: DraftPodGuestConfig,
    options?: {
      failureReport?: DraftJoinFailureReport;
      /** The stored pointer a reconnect's seat stands on; null for a new seat. */
      standsOn?: ActiveDraftGuestMetaCapture | null;
      ownerSignal?: AbortSignal;
    },
  ) => Promise<DraftSessionOpenOutcome>;
  /** Reconnect exclusively through the persisted capability, never `draft_join`. */
  resumeDraft: (options?: { routeToken?: number; signal?: AbortSignal; ownerSignal?: AbortSignal; capabilityId?: string }) => Promise<GuestDraftResumeOutcome>;
  /**
   * Server-hosted draft: create a pod on `endpoint`. `signal` ends the attempt
   * before its install and the owner after it.
   */
  createNativeDraft: (options: {
    endpoint: string;
    settings: CreateDraftSettings;
    signal?: AbortSignal;
  }) => Promise<DraftSessionOpenOutcome>;
  /** Server-hosted draft: join the pod `draftCode` on `endpoint`; `signal` as for create. */
  joinNativeDraft: (options: {
    endpoint: string;
    draftCode: string;
    displayName: string;
    password?: string;
    signal?: AbortSignal;
  }) => Promise<DraftSessionOpenOutcome>;
  /**
   * Server-hosted draft: reclaim the seat the stored native capability names.
   * Provisional until one synchronous handoff; `signal` ends it before the
   * handoff and the resumed owner after it.
   */
  resumeNativeDraft: (options?: { signal?: AbortSignal }) => Promise<NativeDraftResumeOutcome>;
  /** Host: start the draft once the pod is ready. */
  startDraft: (botFillEmptySeats?: boolean) => Promise<void>;
  /** Both: submit a pick. */
  submitPick: (cardInstanceId: string, destination?: DraftPickDestination, placementHint?: DraftPickPlacementHint) => Promise<DraftPickOutcome>;
  /** Both: submit one complete engine-defined pick step. */
  submitPickStep: (cardInstanceIds: readonly string[], destination?: DraftPickDestination, placementHint?: DraftPickPlacementHint) => Promise<DraftPickOutcome>;
  /** Both: submit a pick using a drafted card's draft-time effect. */
  submitPickWithDraftEffect: (effectCardInstanceId: string, cardInstanceIds: readonly string[], destination?: DraftPickDestination, placementHint?: DraftPickPlacementHint) => Promise<DraftPickOutcome>;
  /**
   * One whole shared-stack turn decision. No destination and no placement
   * hint: a decision names no cards, so there is nothing to place.
   */
  submitSharedStackDecision: (pile: number, decision: SharedStackPileDecision) => Promise<DraftPickOutcome>;
  /** Both: select a card (UI highlight before confirming pick). */
  selectCard: (cardInstanceId: string | null) => void;
  /** Both: confirm the currently selected card as pick. */
  confirmPick: (destination?: DraftPickDestination, placementHint?: DraftPickPlacementHint) => Promise<DraftPickOutcome>;
  /** Both: pick a card from the current pack using a deterministic draft heuristic. */
  autoPickCard: (placementHints?: DraftAutoPickPlacementHints) => Promise<DraftPickOutcome>;
  /** Ask the authoritative pod host to suggest basics for the current deckbuilding workspace. */
  autoSuggestLands: () => Promise<void>;
  setWorkspaceState: (next: DraftWorkspaceState, baseline?: WorkspaceEditBaseline) => boolean;
  setWorkspacePlacement: (instanceId: string, placement: DraftCardPlacement) => void;
  /** Add one authorized copy; `false` when the store or the engine refused it. */
  addBasicLand: (name: string, stack?: Pick<DraftCardPlacement, "row" | "column">) => boolean;
  removeBasicLand: (name: string) => void;
  retryWorkspaceSync: () => Promise<void>;
  /** Returns false when the between-games editor is no longer open. */
  setIntergameWorkspaceState: (next: DraftWorkspaceState) => boolean;
  /** Both: submit the built deck. Rejects when the submission did not commit. */
  submitDeck: (commanders?: string[], companion?: string | null) => Promise<void>;
  /** Host: kick a player from the pod. */
  kickPlayer: (seat: number, reason?: string) => void;
  /** Host: pause the draft. */
  requestPause: () => void;
  /** Host: resume the draft. */
  requestResume: () => void;
  /** Both: tear down the connection and reset state. Lifecycle callers retain
   * recovery; an explicit leave revokes it only after host acknowledgement.
   * It moves the draft owner generation as it begins, before any await. */
  leave: (preserveRecovery?: boolean, cleanup?: DraftRoomLeaveReference) => Promise<void>;
  /** Reset store to initial state (without network cleanup). */
  reset: () => void;
  /** Both: start the match for the current pairing. */
  startMatch: (signal?: AbortSignal) => Promise<string | null>;
  startMatchAttempt: (signal?: AbortSignal, recovery?: {
    seat: PersistedDraftGuestSession;
    source: "retainedGuest" | "reconnectAck";
  }) => Promise<DraftMatchRecoveryOutcome>;
  recoverDraftMatch: (gameId: string, signal: AbortSignal) => Promise<DraftMatchRecoveryOutcome>;
  /**
   * CR 903.13a: host the completed Commander pod's ONE shared N-seat game.
   *
   * Opens a per-launch P2P room, brings a `P2PHostAdapter` up on it with the
   * engine-piloted seats already claimed, puts a `draft_commander_launch` on
   * every live human seat (the host's own included), and navigates to
   * `?mode=draft-match`. It computes no game state. The seat count comes from
   * `view.seats`, never from the literal 4 — CR 903.13 fixes no pod size
   * (CR 800.1 only requires more than two), so the pod's own seat list is the
   * authority, bounded by the transport's own six-seat ceiling.
   */
  launchCommanderGame: (navigate: (path: string, options?: NavigateOptions) => void) => Promise<void>;
  /**
   * CR 903.13a: join the Commander game this seat was invited to.
   *
   * The mirror of `launchCommanderGame` on a guest. Dials the room named by
   * this client's own `commanderLaunch`, brings a `P2PGuestAdapter` up on the
   * deck that launch carries, installs the runtime under the SHARED game id and
   * navigates to `?mode=draft-match`. The seat is never derived here — it
   * arrives on the wire as `playerIdentity` and is recorded in `commanderSeat`.
   */
  joinCommanderGame: (navigate: (path: string) => void) => Promise<void>;
  /**
   * Host: abandon a launch that is still coming up.
   *
   * Aborts the in-flight launch, tears the room down through `terminateGame()`
   * so every connected guest is told rather than left reconnecting, and clears
   * the launch state. A no-op when no launch is in flight.
   */
  cancelCommanderLaunch: () => Promise<void>;
  /**
   * Both: end the pod session iff the game being left was the pod's LAST act.
   *
   * THE single gate for "does leaving this `mode=draft-match` game end the
   * pod?", shared by every affordance that leaves one. It resolves when the
   * teardown has settled, so a caller navigates after awaiting it.
   */
  endCommanderSession: () => Promise<void>;
  /** Both: report a match result back to the pod host. */
  reportMatchResult: (matchId: string, winnerSeat: number | null) => Promise<void>;
  /** Both: report the active game result using the current draft match pairing. */
  reportActiveMatchGameResult: (gameWinner: number | null) => Promise<void>;
  /** Settles a bound match concession for the authenticated game seat. */
  reportActiveMatchConcession: (concedingGamePlayer?: number) => Promise<void>;
  /** Host: advance to the next round (Casual mode). */
  advanceRound: () => void;
  /** Host: override a match result (a Casual pod's pairings; natively also a pairing that holds a bot seat). */
  overrideMatchResult: (matchId: string, winnerSeat: number | null) => void;
  /** Host: replace a seat's player with a bot (natively, any seat but the host's own). */
  replaceSeatWithBot: (seat: number) => void;
  /** Both: submit sideboard between Bo3 games. */
  submitSideboard: (matchId: string, mainDeck: string[], sideboard: Array<{ name: string; count: number }>) => void;
  /** Both: choose play or draw (loser of previous game). */
  choosePlayDraw: (matchId: string, playFirst: boolean) => void;
  /** Both: handle between-games prompt from match adapter. */
  handleBetweenGamesPrompt: (prompt: { matchId: string; gameNumber: number; score: MatchScore; loserSeat: number | null; timerMs: number }) => void;
  /** Durable ingress; raw sideboard/play-draw transport is intentionally not exposed. */
  submitIntergameCommand: (payload: DraftIntergameCommandPayload) => Promise<void>;
  /** Executes only a pod-issued authorization after re-checking its immutable ack. */
  submitAuthorized: (command: DraftIntergameCommand, acknowledgement: DraftIntergameCommandAck) => Promise<void>;
}

// ── Module-level adapter refs ──────────────────────────────────────────

/** What an installed owner holds beside its adapter, for as long as it is installed. */
interface OwnerLifetime {
  /** The adapter's lifecycle signal; aborted when this owner is detached. */
  readonly controller: AbortController;
  /** The draft lifecycle this owner's install began. */
  readonly generation: number;
  /** Ends the event gate, which delivers only while this owner is installed. */
  readonly unsubscribe: () => void;
  /**
   * The route abort binding for this owner: the route signal whose abort ends
   * it, and its listener; null for an owner no route ends: one opened with no
   * route, and a native owner Start Match handed to its match.
   */
  route: { readonly signal: AbortSignal; readonly listener: () => void } | null;
}

/** The tab's one installed draft owner. Each install is a new object, so identity says whether it is still installed. */
type InstalledDraftOwner =
  | {
    readonly role: "host";
    readonly adapter: DraftPodHostAdapter;
    readonly persistenceId: string | null;
    readonly lifetime: OwnerLifetime;
  }
  | {
    readonly role: "guest";
    readonly adapter: DraftPodGuestAdapter;
    readonly lifetime: OwnerLifetime;
    /**
     * The stored pointer this seat's recovery stands on: its resume's captured
     * locator, then each pointer it publishes; null for a new seat until its
     * welcome's pointer is stored.
     */
    standsOn: ActiveDraftGuestMetaCapture | null;
  }
  | {
    readonly role: "native";
    readonly adapter: ServerDraftAdapter;
    /** The side of the server-hosted draft this seat took: its creator hosts. */
    readonly participant: DraftRole;
    readonly lifetime: OwnerLifetime;
    /** Set once, by the installed owner, when its private record commits. */
    capability: NativeDraftCapabilityHold | null;
  };

type InstalledGuestOwner = Extract<InstalledDraftOwner, { readonly role: "guest" }>;

/** Written non-null only by `installDraftOwner`, and null only by `detachInstalledDraftOwner`. */
let installedDraftOwner: InstalledDraftOwner | null = null;

function installedHost(): DraftPodHostAdapter | null {
  const owner = installedDraftOwner;
  return owner?.role === "host" ? owner.adapter : null;
}

function installedGuest(): DraftPodGuestAdapter | null {
  const owner = installedDraftOwner;
  return owner?.role === "guest" ? owner.adapter : null;
}

type InstalledNativeOwner = Extract<InstalledDraftOwner, { readonly role: "native" }>;

function installedNative(): InstalledNativeOwner | null {
  const owner = installedDraftOwner;
  return owner?.role === "native" ? owner : null;
}

/**
 * Whether a native command's continuation may still write: its owner is still
 * installed (the route's end detaches it before the disposed adapter's
 * rejection arrives) and its lifecycle is still the store's (a reset ends the
 * lifecycle without detaching the owner, so a pending result still resolves).
 * Checked after every await of a native command, before any write.
 */
function isCurrentNativeOwner(owner: InstalledNativeOwner): boolean {
  return installedDraftOwner === owner && owner.lifetime.generation === lifecycleGeneration;
}

/**
 * The Commander launch currently bringing its room up.
 *
 * Sits beside the installed owner's lifetime controller because it is the same
 * shape: a module-local
 * `AbortController` that discriminates a deliberate teardown from a failure.
 * `hostDraft` (below) is the complete precedent — it already carries all three
 * parts used here: the module-local controller, a deliberately silent catch for
 * a superseded attempt, and an identity-guarded `finally`. It differs only in
 * discriminating on adapter/epoch identity where this reads `signal.aborted`,
 * itself this file's idiom. Deliberately NOT modelled on
 * `resumeGuestDraftAttempt`, which is a dedupe/coalesce record rather than an
 * abort handle.
 *
 * Two jobs. It is the in-flight guard for `launchCommanderGame`. The button's
 * own `disabled` (`DraftPodPage`'s `launchDisabled`) cannot do that job alone:
 * it keys on `commanderLaunch`, which is not written until the host's own
 * seat-0 launch is delivered, so it does not cover the window from the press to
 * that write — which is the whole `hostRoom` round-trip.
 * And it is the only handle on the adapter while the host is parked on
 * `await roomFull` — `matchAdapter` is not `set` until after that await —
 * which is exactly the window `cancelCommanderLaunch` exists for.
 *
 * `adapter` is NULLABLE because the slot is claimed BEFORE the adapter exists.
 * It has to be: `hostRoom` does real PeerJS signalling, hundreds of
 * milliseconds to seconds, and a guard that only takes effect after the
 * constructor lets a second press through that whole window — opening a second
 * room and a second adapter, sending every live seat a second launch, and
 * leaking the first adapter. Claiming the slot first also makes that window
 * CANCELLABLE, which is what `cancelCommanderLaunch` acts on.
 *
 * `AbortController` rather than a stored reject callback, because the catch arm
 * has to tell a CANCEL apart from a FAILURE: a failure banners and disposes, a
 * cancel does neither (`cancelCommanderLaunch` owns teardown through
 * `terminateGame()`, which flushes `host_left` before closing — `dispose()`
 * would race that).
 */
let commanderLaunchInFlight: { adapter: P2PHostAdapter | null; abort: AbortController; teardown?: Promise<void> } | null = null;
/**
 * The Commander JOIN currently bringing its adapter up, on a guest.
 *
 * Same shape and the same two jobs as `commanderLaunchInFlight` above, for the
 * mirror-image path. The re-entry half is what matters at N players: a second
 * press opens a second `joinRoom`, the host's `handleNewGuest` hands it the
 * NEXT waiting seat, and the human who was going to take that seat is kicked
 * "Lobby full" while `roomFull` fires on a ghost. `startMatch`'s guest arm has
 * the same shape and is harmless only because a 1v1 match has no third player
 * to displace.
 *
 * Claimed BEFORE the first `await` for the same reason the launch's is: the
 * `await import()` plus a full `joinRoom` signalling round-trip is exactly the
 * window a double-press sails through.
 */
let commanderJoinInFlight: { abort: AbortController } | null = null;
type MatchStart = {
  launch: DraftMatchLaunch;
  abort: AbortController;
  route?: AbortSignal;
  podIdentity: ReturnType<typeof responderPodIdentity>;
  coordinatorDeparted?: boolean;
  finishClose?: () => void;
  terminate?: () => Promise<void>;
};
/** Claimed before the first await so session teardown can cancel startup. */
let matchStartInFlight: MatchStart | null = null;
/** Confirmed closed redirects transfer startup here until the endpoint registers. */
const pendingCloseResponders = new Set<MatchStart>();
function responderPodIdentity(owner: InstalledDraftOwner | null): string | AbortSignal | undefined {
  if (owner?.role === "host") {
    return owner.persistenceId ? `host:${owner.persistenceId}` : owner.lifetime.controller.signal;
  }
  if (owner?.role === "guest") {
    const capabilityId = owner.standsOn?.capabilityId;
    return capabilityId ? `guest:${capabilityId}` : owner.lifetime.controller.signal;
  }
  return undefined;
}

// A confirmed closed room keeps its authenticated endpoint until delivery settles.
const draftCloseResponders = new Map<string, {
  lifetime: string;
  podIdentity: ReturnType<typeof responderPodIdentity>;
  outcome: ClosedDraftMatch;
  finish: () => void;
}>();

// Only a frame actually received by the outgoing game route can populate this
// presentation. The destination consumes it once using its navigation visit ID.
const draftMatchDestinations = new WeakMap<AbortSignal, {
  visit: string;
  onHostLeft?: () => void;
  onGuestReconnected?: (owner: InstalledGuestOwner) => void;
}>();
let redirectedHostDeparture: { visit: string; reason: string } | null = null;
const joinedPodVisits = new WeakMap<AbortSignal, string>();
let draftPodVisit: AbortSignal | undefined;
let terminalPresentation: { ownerLifetime?: AbortSignal; signal?: AbortSignal; unbind: () => void } | null = null;

export function bindJoinedDraftPodVisit(signal: AbortSignal): string {
  const visit = crypto.randomUUID();
  joinedPodVisits.set(signal, visit);
  return visit;
}

function clearTerminalPresentation(): void {
  terminalPresentation?.unbind();
  terminalPresentation = null;
}

function bindTerminalPresentation(set: SetFn, signal?: AbortSignal, ownerLifetime?: AbortSignal): void {
  clearTerminalPresentation();
  const clear = () => {
    if (terminalPresentation !== presentation) return;
    clearTerminalPresentation();
    // The match runtime can outlive the coordinator that left this view.
    if (!useMultiplayerDraftStore.getState().matchAdapter) set(initialState);
  };
  const presentation = { ownerLifetime, signal, unbind: () => signal?.removeEventListener("abort", clear) };
  terminalPresentation = presentation;
  if (signal?.aborted) clear();
  else signal?.addEventListener("abort", clear, { once: true });
}

/** Also scopes presentations from guests who joined before entering this route. */
export function scopeDraftPodTerminalPresentation(signal: AbortSignal, joinedVisit?: string): void {
  draftPodVisit = signal;
  signal.addEventListener("abort", () => {
    if (draftPodVisit === signal) draftPodVisit = undefined;
  }, { once: true });
  if (!installedDraftOwner && terminalPresentation) {
    const set = useMultiplayerDraftStore.setState;
    const inheritedVisit = terminalPresentation.signal && joinedPodVisits.get(terminalPresentation.signal);
    if (terminalPresentation.signal && (inheritedVisit === undefined || inheritedVisit === joinedVisit)) {
      bindTerminalPresentation(set, signal, terminalPresentation.ownerLifetime);
    } else {
      clearTerminalPresentation();
      if (!useMultiplayerDraftStore.getState().matchAdapter) set(initialState);
    }
  }
}

export function takeRedirectedHostDeparture(visit: string): string | undefined {
  if (redirectedHostDeparture?.visit !== visit) return undefined;
  const { reason } = redirectedHostDeparture;
  redirectedHostDeparture = null;
  return reason;
}

export function presentRedirectedHostDeparture(reason: string, signal: AbortSignal): boolean {
  if (installedDraftOwner || signal.aborted) return false;
  const set = useMultiplayerDraftStore.setState;
  set({ ...initialState, phase: "hostLeft", error: reason });
  bindTerminalPresentation(set, signal);
  return true;
}

/** Observe the route's guest from its first live coordinator frame. */
async function captureDraftMatchDeparture(
  signal: AbortSignal,
  recover: (rememberLaunch: (launch: DraftMatchLaunch | null) => void) => Promise<DraftMatchRecoveryOutcome>,
): Promise<DraftMatchRecoveryOutcome> {
  let room: Extract<DraftMatchLaunch, { type: "HumanHost" }> | undefined;
  const rememberLaunch = (launch: DraftMatchLaunch | null) => {
    if (launch?.type === "HumanHost" && launch.roomAdmission) room = launch;
  };
  const visit = crypto.randomUUID();
  const hostLeft: DraftMatchHostDeparture = { status: "hostLeft", destinationVisit: visit };
  let reportDeparture!: () => void;
  const departure = new Promise<DraftMatchHostDeparture>((resolve) => {
    reportDeparture = () => resolve(hostLeft);
  });
  const destination = { visit, onHostLeft: reportDeparture };
  draftMatchDestinations.set(signal, destination);
  try {
    const recovery = recover(rememberLaunch);
    const result = await Promise.race([recovery, departure]);
    if (redirectedHostDeparture?.visit === visit) {
      const attempt = matchStartInFlight;
      const admitted = attempt?.route === signal && attempt.coordinatorDeparted ? attempt : null;
      const admission = room?.roomAdmission;
      const closed = room && admission && (hasRetainedDraftRoomClosure(draftMatchGameId(room), admission.binding.lifetime)
        || (await loadDraftGameHost(room).catch(() => null))?.draftRoom?.closed);
      if (closed && !signal.aborted && redirectedHostDeparture?.visit === visit) {
        if (admitted && matchStartInFlight === admitted && admitted.launch === room && !admitted.abort.signal.aborted) {
          // The redirect releases the game route. The confirmed closed
          // endpoint can finish starting under the responder's own lifetime.
          pendingCloseResponders.add(admitted);
          matchStartInFlight = null;
        }
        return hostLeft;
      }
      if (redirectedHostDeparture?.visit === visit) redirectedHostDeparture = null;
      return admitted || result.status === "started" ? recovery : { status: "unavailable" };
    }
    if (result.status === "closed" && !signal.aborted && draftMatchDestinations.get(signal) === destination
      && installedDraftOwner?.role === "guest" && installedDraftOwner.lifetime.route?.signal === signal) {
      draftMatchDestinations.set(signal, { visit });
      return { ...result, destinationVisit: visit };
    }
    return result;
  } finally {
    if (draftMatchDestinations.get(signal) === destination) draftMatchDestinations.delete(signal);
  }
}

function sameMatchAttempt(first: DraftMatchLaunch, second: DraftMatchLaunch): boolean {
  return draftMatchGameId(first) === draftMatchGameId(second);
}

function abandonMatchStart(): void {
  matchStartInFlight?.abort.abort();
}

/** Settles as `pending` does, or rejects once `signal` aborts: a wait on another party's reply that the abort alone would never end. */
function settleOnAbort<T>(pending: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    if (signal.aborted) reject(signal.reason);
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    pending.then(resolve, reject);
  });
}

/**
 * Settles as `wait` does, or resolves as soon as `replaced` aborts: a leave
 * whose owner a successor took over has nothing left to wait for, and the
 * wait's later rejection is dropped rather than reported against the successor.
 */
function settleUnlessReplaced(wait: Promise<void>, replaced: AbortSignal): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const onReplaced = () => resolve();
    if (replaced.aborted) resolve();
    else replaced.addEventListener("abort", onReplaced, { once: true });
    wait.then(
      () => {
        replaced.removeEventListener("abort", onReplaced);
        resolve();
      },
      (error: unknown) => {
        replaced.removeEventListener("abort", onReplaced);
        reject(error);
      },
    );
  });
}

/**
 * THE single authority for abandoning a Commander bring-up still in flight.
 *
 * Both handles above are module-local and are released ONLY by their owner's
 * `finally`, which cannot run while that owner is parked — the host on
 * `await roomFull`, the guest on `joinRoom`'s PeerJS round-trip. Aborting the
 * signal is what unparks them, and it is the ONLY thing that does:
 * `disposeMatchAdapter` cannot help, because its whole body is fenced on a
 * `matchAdapter` the store does not hold until the launch has already
 * succeeded.
 *
 * So every path that ends a pod session has to come through here. Left parked,
 * the launch's re-entry guard stays claimed for the lifetime of the tab and
 * silently refuses every later launch — a new pod, a pressed button, and
 * nothing happens, with no error to explain it — while the `P2PHostAdapter`,
 * its Peer and the registered room leak.
 *
 * The two roles need different amounts of help, which is why this is one
 * function and not two call sites:
 *   - the GUEST's join needs only the abort. `joinCommanderGame`'s own catch
 *     owns its cleanup, disposing the adapter or destroying the bare peer.
 *   - the HOST's launch needs the abort AND `terminateGame()`, never
 *     `dispose()`: guests already seated must be told rather than left burning
 *     the reconnect backoff against a Peer that is gone. With no sessions it
 *     degrades to a dispose, so it is correct on both sides of that line.
 *
 * Returns the host teardown so a caller that can await it does; the aborts
 * themselves are synchronous, so a synchronous caller still gets the whole
 * unparking effect without awaiting.
 */
function abandonCommanderBringUp(): Promise<void> {
  commanderJoinInFlight?.abort.abort();
  const handle = commanderLaunchInFlight;
  if (!handle) return Promise.resolve();
  handle.abort.abort();
  // Once per handle: a launch parked on an await that ignores the abort keeps its handle across several session ends.
  // The `.catch` is not decoration: `send` has no rejection handling, so a
  // rejecting `host_left` would otherwise reject this whole teardown.
  handle.teardown ??= handle.adapter?.terminateGame().catch(() => {}) ?? Promise.resolve();
  return handle.teardown;
}

/**
 * A setup, join or recovery attempt that has not installed an owner. Only these
 * are replaceable while an owner is installed: a later attempt or `leave`
 * aborts the controller, and the attempt's own currency checks read it.
 */
interface ProvisionalDraftOwner {
  readonly controller: AbortController;
}
const provisionalDraftOwners = new Set<ProvisionalDraftOwner>();

/** Registers an attempt where its work begins. It supersedes nobody. */
function registerProvisionalOwner(): ProvisionalDraftOwner {
  const provisional: ProvisionalDraftOwner = { controller: new AbortController() };
  provisionalDraftOwners.add(provisional);
  return provisional;
}

/** Supersedes every registered attempt but `self`; called where an attempt begins to act. Never touches the installed owner. */
function supersedeOtherProvisionalOwners(self: ProvisionalDraftOwner): void {
  for (const provisional of [...provisionalDraftOwners]) {
    if (provisional === self) continue;
    provisionalDraftOwners.delete(provisional);
    provisional.controller.abort();
  }
}

/** For an attempt whose registration and first action coincide. */
function beginProvisionalOwner(): ProvisionalDraftOwner {
  const provisional = registerProvisionalOwner();
  supersedeOtherProvisionalOwners(provisional);
  return provisional;
}

/** Supersedes every registered attempt. */
function supersedeProvisionalOwners(): void {
  for (const provisional of [...provisionalDraftOwners]) {
    provisionalDraftOwners.delete(provisional);
    provisional.controller.abort();
  }
}

/** Supersession always aborts, so a settled attempt stays current for its own later checks. */
function isCurrentProvisional(provisional: ProvisionalDraftOwner): boolean {
  return !provisional.controller.signal.aborted;
}

function settleProvisional(provisional: ProvisionalDraftOwner): void {
  provisionalDraftOwners.delete(provisional);
  // It may have given up beside a pod whose Leave a start overtook.
  if (installedDraftOwner) settleClosingOwner(installedDraftOwner);
}

/**
 * Why the installed owner's succession moved: a successor's start or handoff
 * replaced it, or it ended with no successor (its route, a failed restore, a
 * leave with nothing installed).
 */
type DraftOwnerSuccession = "replaced" | "ended";
let draftAdapterEpoch = 0;
/** Aborted, then renewed, whenever a successor replaces the owner, so a `leave` still waiting for it settles. */
let ownerReplaced = new AbortController();
/**
 * The generation a pod-page exit compares. Only an owner's install (the
 * retirement a successor's start or handoff performs included), a leave and a
 * reset move it, so nothing a session publishes reads as a change of owner.
 */
let draftOwnerGeneration = 0;

/** The current {@link draftOwnerGeneration}, which a pod-page exit reads once its leave has begun and again once that leave has settled. */
export function currentDraftOwnerGeneration(): number {
  return draftOwnerGeneration;
}

function advanceDraftAdapterEpoch(succession: DraftOwnerSuccession): number;
function advanceDraftAdapterEpoch(
  succession: DraftOwnerSuccession,
  options: { readonly abortMode: "deferred" },
): { readonly epoch: number; readonly replacedController: AbortController | null };
function advanceDraftAdapterEpoch(
  succession: DraftOwnerSuccession,
  options?: { readonly abortMode?: "immediate" | "deferred" },
): number | { readonly epoch: number; readonly replacedController: AbortController | null } {
  draftAdapterEpoch += 1;
  let replacedController: AbortController | null = null;
  switch (succession) {
    case "replaced": {
      const replaced = ownerReplaced;
      ownerReplaced = new AbortController();
      // Before the abort that settles a waiting leave, so its exit sees the move.
      draftOwnerGeneration += 1;
      if (options?.abortMode === "deferred") {
        replacedController = replaced;
      } else {
        replaced.abort();
      }
      break;
    }
    case "ended":
      break;
    default:
      assertNever(succession);
  }
  return options?.abortMode === "deferred"
    ? { epoch: draftAdapterEpoch, replacedController }
    : draftAdapterEpoch;
}
let resumeGuestDraftAttempt: {
  routeToken: number;
  signal: AbortSignal | undefined;
  ownerSignal: AbortSignal | undefined;
  capabilityId: string | undefined;
  promise: Promise<GuestDraftResumeOutcome>;
} | null = null;
const hostAdapterTeardowns = new WeakMap<DraftPodHostAdapter, Promise<void>>();
/**
 * Hosts the player has left with `leave(false)`, keyed to the persistence id
 * each owned when the leave began. `disposeHostAdapter` reads this map at the
 * moment it creates a host's (memoized, once-per-adapter) teardown, so
 * marking a host here before that teardown exists is what makes
 * `tearDownHostAdapter` end it.
 */
const leftHostAdapters = new WeakMap<DraftPodHostAdapter, string | null>();
/**
 * Refused Leaves whose hosts try again to delete the record, by persistence id,
 * each settled once its outcome was carried out. A host goes on trying after its
 * page was left, when no owner is installed for it any more.
 */
const retriedEnds = new Map<string, Promise<void>>();

/** Settles once no refused Leave of this pod is tried again. */
export async function retriedEndSettled(persistenceId: string): Promise<void> {
  await retriedEnds.get(persistenceId);
}
const disposedGuestAdapters = new WeakSet<DraftPodGuestAdapter>();
type RoomLeaveIntent = { room: DraftRoomLeaveReference; validated: Promise<boolean> };
type GuestLeave = {
  departed: boolean;
  rooms: Map<string, RoomLeaveIntent>;
  wait?: Promise<void>;
  completion?: Promise<void>;
};
const pendingGuestLeaves = new WeakMap<InstalledGuestOwner, GuestLeave>();
const completingRoomLeaves = new Map<string, Promise<void>>();

function roomLeaveKey({ capabilityId, gameId, lifetime }: DraftRoomLeaveReference): string {
  return `${capabilityId}:${gameId}:${lifetime}`;
}

function completeGuestLeaveRooms(leave: GuestLeave): Promise<void> {
  return leave.completion ??= Promise.all([...leave.rooms].map(([key, { room, validated }]) => {
    const completing = completingRoomLeaves.get(key);
    if (completing) return completing;
    const completion = validated.then(async (valid) => {
      if (!valid) return;
      await clearDraftRoomLaunch(room, room.gameId, room.lifetime).catch(console.warn);
      await clearP2PSession(key);
    }).catch(console.warn).finally(() => completingRoomLeaves.delete(key));
    completingRoomLeaves.set(key, completion);
    return completion;
  })).then(() => undefined);
}
/** A native adapter is disposed once: a leave disposes it in its wait and a successor's retire again. */
const disposedNativeAdapters = new WeakSet<ServerDraftAdapter>();
const retainedDraftSessionTeardowns = new Map<string, Promise<void>>();
let activeMatchController: GameLoopController | null = null;
const intergameControllers = new Map<string, IntergameCommandController>();
const DRAFT_MATCH_FORMAT_CONFIG = FORMAT_DEFAULTS.Limited;
/**
 * The largest Commander pod this TRANSPORT can host, not the largest the rules
 * or the engine allow. `P2PHostAdapter`'s constructor throws `P2P_PLAYER_COUNT`
 * outside 2..6, while the engine's Commander Draft format allows
 * `max_players: 8` (`crates/engine/src/types/format.rs`). Mirrored here rather
 * than imported because `p2p-adapter` exports no such constant and the launch
 * must refuse BEFORE it loads that module.
 */
export const COMMANDER_P2P_SEAT_CEILING = 6;
let lifecycleGeneration = 0;
/**
 * Moves only when the session is reset. A resume that registered before a reset ends with it;
 * another attempt's commit moves `lifecycleGeneration` but not this, so it leaves the resume alone.
 */
let resetCount = 0;
/**
 * Source of every published `interactionGeneration`: one monotone counter for
 * an owner's install, a leave, a reset and every prompt move alike, so no
 * value is issued twice. Separate from `lifecycleGeneration`, which gates
 * in-flight operations and must not move when the engine's prompt does, and
 * from `draftOwnerGeneration`, which a pod-page exit compares.
 */
let interactionGenerationCounter = 0;
let workspaceRevision = 0;
let exclusivePickToken: symbol | null = null;
let activeHostInstallations = 0;
let hostInstallationSettlement: Promise<void> = Promise.resolve();
let hostInstallationToken: symbol | null = null;
let blockedHostInstallation: { readonly ownerGeneration: number | null } | null = null;
let startingHostSettlement: {
  readonly epoch: number;
  readonly generation: number;
  readonly dispose: (preserveRecovery: boolean) => Promise<void>;
} | null = null;
const hostWorkspaceWrites = new Set<Promise<void>>();
const hostPicks = new Set<Promise<DraftPickOutcome>>();

/**
 * Whether the installed draft owner has lost its storage authority: its host
 * installation is blocked, or a failed replacement left a block recorded
 * against it (with no owner installed, the block a failed installation left).
 * The lifecycle store's entries read this one predicate rather than deriving
 * their own.
 */
function isCurrentOwnerBlocked(): boolean {
  if (installedDraftOwner?.role === "host" && installedDraftOwner.adapter.isInstallationBlocked) return true;
  return blockedHostInstallation !== null
    && (installedDraftOwner?.lifetime.generation ?? null) === blockedHostInstallation.ownerGeneration;
}

interface ClosingOwner {
  /** Its Leaves, set-downs included, that are under way. */
  leaves: number;
  /** Runs the last Leave again, when a start or a reset overtook it and its owner is still installed. */
  overtaken: (() => Promise<void>) | null;
}

/** The owners that are closing. An entry alone means closing (`whileOwnerCloses`). */
const closingOwners = new Map<InstalledDraftOwner, ClosingOwner>();

/**
 * Runs a Leave with the installed owner marked as closing, from before the
 * Leave's first await until it settles. After a Leave that failed, what the
 * owner's host says of itself stands again, and the message of a refused start
 * goes. An owner that is still installed after a Leave that did not fail was
 * overtaken: it stays marked until it is replaced or its Leave is finished.
 */
async function whileOwnerCloses(leave: () => Promise<void>, again: () => Promise<void>): Promise<void> {
  const owner = installedDraftOwner;
  if (!owner) return leave();
  const closing = closingOwners.get(owner) ?? { leaves: 0, overtaken: null };
  closingOwners.set(owner, closing);
  closing.leaves += 1;
  try {
    await leave();
    closing.overtaken = again;
  } catch (error) {
    closing.overtaken = null;
    throw error;
  } finally {
    closing.leaves -= 1;
    settleClosingOwner(owner);
  }
}

/** Takes the mark off an owner that no Leave is closing any more, or sees to it that an overtaken Leave is finished. */
function settleClosingOwner(owner: InstalledDraftOwner): void {
  const closing = closingOwners.get(owner);
  if (!closing || closing.leaves > 0) return;
  if (installedDraftOwner === owner && closing.overtaken) {
    void finishOvertakenLeave(owner);
    return;
  }
  closingOwners.delete(owner);
  clearSettledClosingError();
}

/**
 * Finishes an overtaken Leave whose owner nothing replaced. While an attempt
 * that may still replace the owner is pending it does nothing: that attempt
 * comes back here as it settles (`settleProvisional`).
 */
async function finishOvertakenLeave(owner: InstalledDraftOwner): Promise<void> {
  // The attempt that settled may hand over in this same turn, and an
  // installation under way still reads the owner it found.
  do await hostInstallationSettlement; while (activeHostInstallations > 0);
  const closing = closingOwners.get(owner);
  if (installedDraftOwner !== owner || !closing?.overtaken || closing.leaves > 0 || provisionalDraftOwners.size > 0) return;
  const leave = closing.overtaken;
  closing.overtaken = null;
  const { error } = useMultiplayerDraftStore.getState();
  await leave().catch(console.warn);
  // A start that went offline has said so; the end of the pod does not take that back.
  if (error === DRAFT_OFFLINE_ERROR && installedDraftOwner === null && useMultiplayerDraftStore.getState().phase === "idle") {
    useMultiplayerDraftStore.setState({ error });
  }
}

/** Takes back the message of a refused start once the pod it spoke of is no longer closing. */
function clearSettledClosingError(): void {
  if (useMultiplayerDraftStore.getState().error === DRAFT_ENDING_ERROR && currentOwnerResumeOutcome() !== "ending") {
    useMultiplayerDraftStore.setState({ error: null });
  }
}

/** Whether a Leave of this guest seat is under way, also once its route has ended and no owner is installed. */
function isGuestSeatClosing(seat: ActiveDraftGuestMetaCapture): boolean {
  return [...closingOwners.keys()].some((owner) => owner.role === "guest" && owner.standsOn !== null
    && sameActiveDraftGuestCapture(owner.standsOn, seat));
}

/**
 * What a resume of the pod this tab already holds answers. Once a Leave or a
 * teardown of its owner has begun the pod is ending: a host whose record could
 * not be deleted stays installed while it tries again, but accepts nothing.
 * That comes before the block, because a guest's command cut off by an end
 * blocks its host too. A blocked owner cannot be resumed. Both stores'
 * resumes of an installed host and every start of a game read this one state;
 * a guest's or a native seat's own resume does not.
 */
export function currentOwnerResumeOutcome(): "resumed" | "ending" | "initializationFailure" {
  const owner = installedDraftOwner;
  const host = owner?.role === "host" ? owner.adapter : null;
  if ((owner && closingOwners.has(owner)) || host?.isRetryingEnd) return "ending";
  if (isCurrentOwnerBlocked()) return "initializationFailure";
  return host?.isDisposed ? "ending" : "resumed";
}

/** Refuses to start a draft or a game on an installed pod that is being closed, and stores why. */
function refusesStartOnClosingPod(): boolean {
  if (currentOwnerResumeOutcome() !== "ending") return false;
  useMultiplayerDraftStore.setState({ error: DRAFT_ENDING_ERROR });
  return true;
}

/** A deck confirmation is refused while recovery holds the draft or its owner has lost storage authority. */
function deckConfirmationRefused(): boolean {
  return useMultiplayerDraftStore.getState().pickInteractionLocked
    || hostInstallationToken !== null
    || isCurrentOwnerBlocked();
}
// Reset by the same lifecycle generation that fences installed owner events.
const submittedNamesOnlyWorkspaces = new Map<string, DraftWorkspaceState>();
let installedDeckRevision: AcceptedDraftDeckOwner | null = null;
let restoredWorkspace: { generation: number; state: DraftWorkspaceState | null } | null = null;
const terminatedGuestPick = Symbol("terminated guest pick");
type GuestPickReceipt = DraftPlayerView | null | typeof terminatedGuestPick;
let pendingGuestPick: {
  generation: number;
  resolve: (receipt: GuestPickReceipt) => void;
} | null = null;

function cloneWorkspace(state: DraftWorkspaceState): DraftWorkspaceState {
  return {
    ...state,
    placements: Object.fromEntries(
      Object.entries(state.placements).map(([instanceId, placement]) => [instanceId, { ...placement }]),
    ),
    virtualBasics: state.virtualBasics.map((basic) => ({ ...basic })),
  };
}

function nextInteractionGeneration(): number {
  interactionGenerationCounter += 1;
  return interactionGenerationCounter;
}

function beginDraftLifecycle(): number {
  lifecycleGeneration += 1;
  clearTerminalPresentation();
  workspaceRevision = 0;
  exclusivePickToken = null;
  restoredWorkspace = null;
  installedDeckRevision = null;
  submittedNamesOnlyWorkspaces.clear();
  pendingGuestPick?.resolve(null);
  pendingGuestPick = null;
  return lifecycleGeneration;
}

function workspaceFacades(workspace: DraftWorkspaceState, view: DraftPlayerView) {
  return {
    mainDeck: projectWorkspaceMainDeck(workspace, view.pool),
    landCounts: projectWorkspaceLandCounts(workspace),
  };
}

function activeWorkspaceAdapter(): DraftPodHostAdapter | DraftPodGuestAdapter | null {
  const owner = installedDraftOwner;
  if (!owner || owner.role !== useMultiplayerDraftStore.getState().role) return null;
  switch (owner.role) {
    case "host":
      return owner.adapter;
    case "guest":
      return owner.adapter;
    default:
      return assertNever(owner);
  }
}

function publishWorkspace(workspace: DraftWorkspaceState): Promise<void> {
  const adapter = activeWorkspaceAdapter();
  if (!adapter) return Promise.resolve();
  const generation = lifecycleGeneration;
  const revision = ++workspaceRevision;
  const write = adapter.updateWorkspace(workspace).then(
    () => {
      if (generation === lifecycleGeneration && revision === workspaceRevision
        && activeWorkspaceAdapter() === adapter) {
        useMultiplayerDraftStore.setState({ workspaceSyncError: null });
      }
    },
    (error: unknown) => {
      if (generation === lifecycleGeneration && revision === workspaceRevision
        && activeWorkspaceAdapter() === adapter) {
        useMultiplayerDraftStore.setState({
          workspaceSyncError: error instanceof Error ? error.message : String(error),
        });
      }
    },
  );
  if (installedHost() === adapter) {
    hostWorkspaceWrites.add(write);
    void write.finally(() => {
      hostWorkspaceWrites.delete(write);
    });
  }
  return write;
}

/**
 * Installs a view with its workspace. The interaction generation follows the
 * engine's prompt, never card ids: when the view moves the prompt (session,
 * seat, generation), the same update publishes a new `interactionGeneration`,
 * its `cause`, and clears `selectedCard`, so the pack's choices reset with it.
 * A tail arrival (same prompt) and every legacy view (no prompt) keep all
 * three.
 */
function installWorkspace(input: {
  view: DraftPlayerView;
  base: DraftWorkspaceState;
  publish: boolean;
  patch?: Partial<MultiplayerDraftState>;
  cause?: Exclude<DraftInteractionGenerationCause, "lifecycle">;
}): DraftWorkspaceState {
  const workspace = reconcileDraftWorkspace(input.base, input.view).workspace;
  const current = useMultiplayerDraftStore.getState();
  const promptMoved = !sameDraftPrompt(
    current.view === null ? null : draftViewPrompt(current.view),
    draftViewPrompt(input.view),
  );
  const next = {
    ...input.patch,
    ...workspaceFacades(workspace, input.view),
    view: input.view,
    nativeReadings: nativeDraftReadingsOf(input.view),
    workspaceState: workspace,
    ...(promptMoved
      ? {
        interactionGeneration: nextInteractionGeneration(),
        interactionGenerationCause: input.cause ?? "engine-prompt",
        selectedCard: null,
      }
      : {}),
  };
  useMultiplayerDraftStore.setState(
    next.phase !== undefined && next.phase !== current.phase
      ? { error: null, ...next }
      : next,
  );
  if (input.publish) void publishWorkspace(workspace);
  return workspace;
}

function applyDestination(
  workspace: DraftWorkspaceState,
  pool: DraftPlayerView["pool"],
  instanceIds: readonly string[],
  destination: DraftPickDestination,
  placementHint?: DraftPickPlacementHint,
): DraftWorkspaceState {
  let next = workspace;
  for (const instanceId of instanceIds) {
    const placement = next.placements[instanceId];
    if (!placement) continue;
    next = appendWorkspaceInstanceToResolvedDestination(next, pool, instanceId, {
      zone: destination,
      column: placementHint?.column ?? placement.column,
      row: placementHint?.row ?? placement.row,
    });
  }
  return next;
}

type MultiplayerPickRequest =
  | { kind: "pick"; instanceIds: readonly string[]; destination: DraftPickDestination; placementHint?: DraftPickPlacementHint }
  | { kind: "draft-effect"; effectCardInstanceId: string; instanceIds: readonly string[]; destination: DraftPickDestination; placementHint?: DraftPickPlacementHint }
  | {
      kind: "auto-pick";
      instanceIds: readonly string[];
      destination: typeof DEFAULT_PHYSICAL_DRAFT_ZONE;
      placementHints?: DraftAutoPickPlacementHints;
    };

function intentForPick(request: MultiplayerPickRequest): PendingDraftPickIntent {
  switch (request.kind) {
    case "pick":
      return { kind: "pick", instanceIds: request.instanceIds, destination: request.destination, placementHint: request.placementHint };
    case "draft-effect":
      return { kind: "draft-effect", instanceIds: request.instanceIds, destination: request.destination, placementHint: request.placementHint };
    case "auto-pick":
      return { kind: "auto-pick", destination: DEFAULT_PHYSICAL_DRAFT_ZONE };
  }
}

function performPick(request: MultiplayerPickRequest): Promise<DraftPickOutcome> {
  if (
    hostInstallationToken !== null
    || exclusivePickToken !== null
    || useMultiplayerDraftStore.getState().pickInteractionLocked
    || isCurrentOwnerBlocked()
  ) {
    return Promise.resolve({ status: "ignored", reason: "busy" });
  }
  if (request.kind === "pick" && (request.instanceIds.length === 0 || request.instanceIds.some((instanceId) => instanceId.length === 0))) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  if (request.kind === "auto-pick" && request.instanceIds.length === 0) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  if (request.kind === "draft-effect" && (request.instanceIds.length === 0
    || request.instanceIds.some((instanceId) => instanceId.length === 0)
    || new Set(request.instanceIds).size !== request.instanceIds.length)) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  const state = useMultiplayerDraftStore.getState();
  const native = installedNative();
  const adapter = native === null ? activeWorkspaceAdapter() : null;
  if ((!native && !adapter) || !state.view || !state.workspaceState) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  if (draftViewPresentation(state.view).isReadOnly) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  // The draft-effect cards this selection uses, which leave the pool when it is accepted.
  const returned = request.kind === "draft-effect" ? [request.effectCardInstanceId] : [];
  // A native FIFO view takes one selection on the prompt it was composed on.
  // Its size is the engine's count for that selection, effect included, and
  // expiry belongs to core's clock, so no client heuristic sizes one.
  let selection: LocalFifoSelection | null = null;
  if (native && state.view.flow === "FifoAsync") {
    const prompt = draftViewPrompt(state.view);
    if (request.kind === "auto-pick" || prompt === null) {
      return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    }
    const count = draftSelectionPickCount(state.view, returned[0] ?? null);
    if (count === null || request.instanceIds.length !== count) {
      return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    }
    // Burns: this route composes none yet; core refuses a prompt that requires them.
    selection = {
      prompt_id: prompt,
      picked_card_instance_ids: [...request.instanceIds],
      burned_card_instance_ids: [],
      effect_card_instance_ids: returned,
    };
  }

  const token = Symbol("pick");
  exclusivePickToken = token;
  const generation = lifecycleGeneration;
  const before = poolMultiplicity(state.view.pool);
  const intent = intentForPick(request);
  useMultiplayerDraftStore.setState({ pendingPickIntent: intent, pickInteractionLocked: true });
  const isFresh = () => generation === lifecycleGeneration
    && exclusivePickToken === token
    && (native ? installedDraftOwner === native : activeWorkspaceAdapter() === adapter);
  const cleanup = () => {
    if (exclusivePickToken !== token) return;
    exclusivePickToken = null;
    pendingGuestPick = null;
    useMultiplayerDraftStore.setState({
      pendingPickIntent: null,
      pickInteractionLocked: hostInstallationToken !== null || isCurrentOwnerBlocked(),
    });
  };
  // Whatever the command's outcome, the native display may have moved past
  // the view this store holds while the pick held the token.
  const settled = (outcome: DraftPickOutcome): DraftPickOutcome => {
    if (native) installSettledNativeView(native);
    return outcome;
  };

  const isLocalHostPick = !native && state.role === "host" && adapter !== null && installedHost() === adapter;
  const run = (async (): Promise<DraftPickOutcome> => {
    try {
      let acknowledgedView: GuestPickReceipt;
      if (native) {
        acknowledgedView = selection
          ? await native.adapter.select(selection)
          : request.kind === "draft-effect"
            ? await native.adapter.submitPickWithDraftEffect(request.effectCardInstanceId, request.instanceIds)
            : await native.adapter.submitPick(request.instanceIds);
      } else if (!adapter) {
        acknowledgedView = null;
      } else if (state.role === "host" && installedHost() === adapter) {
        acknowledgedView = request.kind === "draft-effect"
          ? await adapter.submitPickWithDraftEffect(request.effectCardInstanceId, [...request.instanceIds])
          : await adapter.submitPick([...request.instanceIds]);
      } else if (state.role === "guest" && installedGuest() === adapter) {
        const acknowledgement = new Promise<GuestPickReceipt>((resolve) => {
          pendingGuestPick = { generation, resolve };
        });
        if (request.kind === "draft-effect") {
          await adapter.submitPickWithDraftEffect(request.effectCardInstanceId, [...request.instanceIds]);
        } else {
          await adapter.submitPick([...request.instanceIds]);
        }
        acknowledgedView = await acknowledgement;
      } else {
        acknowledgedView = null;
      }
      if (acknowledgedView === terminatedGuestPick) return { status: "rejected", reason: "adapter" };
      if (!isFresh()) return { status: "ignored", reason: "stale" };
      if (!acknowledgedView) {
        cleanup();
        return settled({ status: "rejected", reason: "adapter" });
      }
      // The picked cards enter the pool and the draft-effect cards it used leave it.
      const expected = request.instanceIds;
      const valid = new Set(expected).size === expected.length
        && acknowledgesSelection(before, poolMultiplicity(acknowledgedView.pool), expected, returned);
      if (!valid) {
        cleanup();
        return settled({ status: "rejected", reason: "unacknowledged" });
      }
      // An answer the transport delivers together with its socket's close
      // settles after the close: the connection-lost screen stands and nothing
      // of the answer is installed (`installNativeDraftView`).
      if (nativeDraftAttachmentEnded(acknowledgedView)) {
        cleanup();
        return settled({ status: "acknowledged" });
      }
      // Explicit destinations and hints own their geometry, including omitted rows.
      const ownPlacement = request.kind === "auto-pick"
        ? request.instanceIds.filter((instanceId) => request.placementHints?.[instanceId] !== undefined)
        : request.placementHint !== undefined || request.destination !== DEFAULT_PHYSICAL_DRAFT_ZONE
          ? request.instanceIds
          : [];
      // Sort hint-less Pool arrivals before applying the request's exact copy order.
      let workspace = placeArrivingPoolCards(
        reconcileDraftWorkspace(state.workspaceState!, acknowledgedView).workspace,
        // Against the PRE-reconcile workspace, so the cards this pick just added
        // still count as arriving; asked afterwards they would already hold
        // reconcile's column-0 default and be filtered out.
        unplacedPoolIds(state.workspaceState!, acknowledgedView.pool)
          .filter((instanceId) => !ownPlacement.includes(instanceId)),
        acknowledgedView.pool,
        acknowledgedView.pool_groups,
        getArrivingCardBoardPreferences(),
      );
      workspace = request.kind === "auto-pick"
        ? request.instanceIds.reduce(
          (next, instanceId) => applyDestination(
            next,
            acknowledgedView.pool,
            [instanceId],
            request.destination,
            request.placementHints?.[instanceId],
          ),
          workspace,
        )
        : applyDestination(
          workspace,
          acknowledgedView.pool,
          request.instanceIds,
          request.destination,
          request.placementHint,
        );
      exclusivePickToken = null;
      pendingGuestPick = null;
      installWorkspace({
        view: acknowledgedView,
        base: workspace,
        publish: true,
        patch: {
          phase: draftViewPresentation(acknowledgedView).podPhase,
          selectedCard: null,
          pendingPickIntent: null,
          pickInteractionLocked: hostInstallationToken !== null || isCurrentOwnerBlocked(),
        },
        cause: "accepted-selection",
      });
      return settled({ status: "acknowledged" });
    } catch {
      if (!isFresh()) return { status: "ignored", reason: "stale" };
      cleanup();
      return settled({ status: "rejected", reason: "adapter" });
    }
  })();
  if (isLocalHostPick) {
    hostPicks.add(run);
    void run.finally(() => {
      hostPicks.delete(run);
    });
  }
  return run;
}

/**
 * One whole shared-stack turn decision.
 *
 * A SIBLING of `performPick`, deliberately, and it must stay one — do not
 * "simplify" it back into `performPick`. `performPick` acknowledges on
 * `acknowledgesSelection`: each requested id goes from absent to one copy in
 * the pool, each draft-effect card it used leaves it, and nothing else moves.
 * A shared-stack DECLINE adds ZERO cards to the pool and names no ids at all,
 * so `performPick` refuses its zero-length id list outright, and a pool delta
 * could not tell an applied decline from a refused one. The engine publishes
 * `shared_stack.decisions` for precisely this
 * reason: it is a monotone counter of APPLIED decisions, so
 * `after > before` acknowledges a decline and a take alike.
 *
 * Everything else is `performPick`'s machinery unchanged — the read-only
 * refusal, the `exclusivePickToken` mutual exclusion, the `lifecycleGeneration` /
 * adapter-identity `isFresh` guard, and `installWorkspace`. The one further
 * difference: reconciliation is `reconcileDraftWorkspace` ALONE, with no
 * `applyDestination`. A decision names no cards, so there is no instance to
 * place into a workspace zone; a take's new pool cards are picked up by
 * reconciliation as unplaced, exactly as a restored pool is.
 *
 * Legality is not consulted here. The engine publishes a per-pile, per-decision
 * `legality` vector and refuses an illegal decision in the reducer; a client
 * that re-derived "may this seat take pile 2" from pile sizes would be a second
 * authority, which Fork 4 forbids.
 */
function performSharedStackDecision(
  pile: number,
  decision: SharedStackPileDecision,
): Promise<DraftPickOutcome> {
  if (
    hostInstallationToken !== null
    || exclusivePickToken !== null
    || useMultiplayerDraftStore.getState().pickInteractionLocked
    || isCurrentOwnerBlocked()
  ) {
    return Promise.resolve({ status: "ignored", reason: "busy" });
  }
  if (!Number.isInteger(pile) || pile < 0) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  const state = useMultiplayerDraftStore.getState();
  const native = installedNative();
  const adapter = native === null ? activeWorkspaceAdapter() : null;
  if ((!native && !adapter) || !state.view || !state.workspaceState) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  if (draftViewPresentation(state.view).isReadOnly) {
    return Promise.resolve({ status: "rejected", reason: "invalid-request" });
  }
  // No live pile turn means no decision to make. This is the ENGINE's
  // discriminator (`shared_stack` is `Some` exactly while a pile turn is
  // live), not a kind check.
  const before = state.view.shared_stack;
  if (!before) return Promise.resolve({ status: "rejected", reason: "invalid-request" });

  const token = Symbol("shared-stack-decision");
  exclusivePickToken = token;
  const generation = lifecycleGeneration;
  useMultiplayerDraftStore.setState({ pickInteractionLocked: true });
  const isFresh = () => generation === lifecycleGeneration
    && exclusivePickToken === token
    && (native ? installedDraftOwner === native : activeWorkspaceAdapter() === adapter);
  const cleanup = () => {
    if (exclusivePickToken !== token) return;
    exclusivePickToken = null;
    pendingGuestPick = null;
    useMultiplayerDraftStore.setState({
      pendingPickIntent: null,
      pickInteractionLocked: hostInstallationToken !== null || isCurrentOwnerBlocked(),
    });
  };
  // As `performPick`'s: the native display may have moved while the decision held the token.
  const settled = (outcome: DraftPickOutcome): DraftPickOutcome => {
    if (native) installSettledNativeView(native);
    return outcome;
  };

  const isLocalHostDecision = !native && state.role === "host" && adapter !== null && installedHost() === adapter;
  const run = (async (): Promise<DraftPickOutcome> => {
    try {
      let acknowledgedView: GuestPickReceipt;
      if (native) {
        acknowledgedView = await native.adapter.submitSharedStackDecision(pile, decision);
      } else if (!adapter) {
        acknowledgedView = null;
      } else if (state.role === "host" && installedHost() === adapter) {
        acknowledgedView = await adapter.submitSharedStackDecision(pile, decision);
      } else if (state.role === "guest" && installedGuest() === adapter) {
        // The host answers with `draft_pick_ack`, which the guest adapter emits
        // as `pickAcknowledged` — the same correlation slot a pick uses, because
        // the exclusive token makes at most one of the two outstanding.
        const acknowledgement = new Promise<GuestPickReceipt>((resolve) => {
          pendingGuestPick = { generation, resolve };
        });
        await adapter.submitSharedStackDecision(pile, decision);
        acknowledgedView = await acknowledgement;
      } else {
        acknowledgedView = null;
      }
      if (acknowledgedView === terminatedGuestPick) return { status: "rejected", reason: "adapter" };
      if (!isFresh()) return { status: "ignored", reason: "stale" };
      if (!acknowledgedView) {
        cleanup();
        return settled({ status: "rejected", reason: "adapter" });
      }
      const after = acknowledgedView.shared_stack;
      const applied = after
        ? after.decisions > before.decisions
        // The decision that empties the stack also ends the draft, and
        // `shared_stack` is status-gated to `Drafting` — so the view that
        // acknowledges the FINAL decision publishes no counter to compare.
        // A view still in `Drafting` with no shared stack is a genuine failure
        // and stays one.
        : acknowledgedView.status !== "Drafting";
      if (!applied) {
        cleanup();
        return settled({ status: "rejected", reason: "unacknowledged" });
      }
      // As `performPick`'s: an answer settled after its socket's close installs nothing.
      if (nativeDraftAttachmentEnded(acknowledgedView)) {
        cleanup();
        return settled({ status: "acknowledged" });
      }
      exclusivePickToken = null;
      pendingGuestPick = null;
      // A take collects a WHOLE PILE the engine chose the contents of, so unlike a
      // pick there was no card to resolve a placement for before dispatching.
      // Placed here, or every card this format delivers would stack in the
      // board's first column.
      installWorkspace({
        view: acknowledgedView,
        base: placeArrivingPoolCards(
          reconcileDraftWorkspace(state.workspaceState!, acknowledgedView).workspace,
          unplacedPoolIds(state.workspaceState!, acknowledgedView.pool),
          acknowledgedView.pool,
          acknowledgedView.pool_groups,
          getArrivingCardBoardPreferences(),
        ),
        publish: true,
        patch: {
          phase: draftViewPresentation(acknowledgedView).podPhase,
          selectedCard: null,
          pendingPickIntent: null,
          pickInteractionLocked: hostInstallationToken !== null || isCurrentOwnerBlocked(),
        },
      });
      return settled({ status: "acknowledged" });
    } catch {
      if (!isFresh()) return { status: "ignored", reason: "stale" };
      cleanup();
      return settled({ status: "rejected", reason: "adapter" });
    }
  })();
  if (isLocalHostDecision) {
    hostPicks.add(run);
    void run.finally(() => {
      hostPicks.delete(run);
    });
  }
  return run;
}

function releaseDetachedOwnerEffects(
  detached: InstalledDraftOwner | null,
  scope: "session" | "coordinator" = "session",
): void {
  if (scope === "session") abandonMatchStart();
  void abandonCommanderBringUp();
  retireNativeMatch();
  if (detached) {
    detached.lifetime.controller.abort();
  }
}

/**
 * Detaches the installed owner, if any, and returns it for
 * `disposeDetachedOwner`. It writes no state.
 */
function detachInstalledDraftOwner(
  scope: "session" | "coordinator" = "session",
  options?: { readonly releaseMode?: "immediate" | "deferred" },
): InstalledDraftOwner | null {
  const detached = installedDraftOwner;
  installedDraftOwner = null;
  blockedHostInstallation = null;
  if (detached) {
    const { route, unsubscribe } = detached.lifetime;
    route?.signal.removeEventListener("abort", route.listener);
    unsubscribe();
    // An overtaken Leave kept the mark only while its pod was installed.
    if (closingOwners.get(detached)?.leaves === 0) closingOwners.delete(detached);
  }
  if (options?.releaseMode !== "deferred") {
    releaseDetachedOwnerEffects(detached, scope);
  }
  return detached;
}

/** The persistence id whose next owner waits for this detached owner's teardown. */
function detachedPersistenceId(detached: InstalledDraftOwner | null): string | null {
  if (!detached) return null;
  switch (detached.role) {
    case "host":
      return detached.persistenceId;
    case "guest":
    case "native":
      return null;
    default:
      return assertNever(detached);
  }
}

function retireInstalledDraftOwner(scope?: "coordinator"): void {
  advanceDraftAdapterEpoch("ended");
  const detached = detachInstalledDraftOwner(scope);
  const teardown = disposeDetachedOwner(detached, true);
  retainDraftSessionTeardown(detachedPersistenceId(detached), teardown);
}

/**
 * Disposes a host adapter once: memoized per adapter, so a later caller for
 * the same adapter gets the SAME teardown back instead of starting a second
 * one — whichever caller's `preserveSession` reaches here FIRST for a given
 * adapter is the one `tearDownHostAdapter` runs with.
 *
 * A host `leave(false)` marked in `leftHostAdapters` before this call creates
 * its teardown is retained here under its captured persistence id
 * (`retainDraftSessionTeardown`), so a `hostDraft` reusing that id
 * (`claimDraftSessionOwner`) waits for `tearDownHostAdapter`'s
 * `clearActiveDraftPodFor` before it opens and saves its own locator —
 * whichever of this file's dispose call sites is the first to reach this
 * function for that adapter.
 */
function disposeHostAdapter(adapter: DraftPodHostAdapter, preserveSession: boolean): Promise<void> {
  const inFlight = hostAdapterTeardowns.get(adapter);
  if (inFlight) return inFlight;
  const teardown = tearDownHostAdapter(adapter, preserveSession);
  hostAdapterTeardowns.set(adapter, teardown);
  void teardown.catch(() => {
    if (hostAdapterTeardowns.get(adapter) === teardown) {
      hostAdapterTeardowns.delete(adapter);
    }
  });
  const leftPersistenceId = leftHostAdapters.get(adapter);
  if (leftPersistenceId) retainDraftSessionTeardown(leftPersistenceId, teardown);
  return teardown;
}

/**
 * Ends a host marked in `leftHostAdapters`: overrides the caller's
 * `preserveSession` to `false`, then clears the active-pod locator for the
 * persistence id captured when `leave` marked it (`clearActiveDraftPodFor`),
 * so a locator this player's own left pod saved does not outlive it. A host
 * that lost its storage authority is only set down: its mark is dropped and it
 * is disposed with `preserveSession` true, so its record and locator stay.
 */
async function tearDownHostAdapter(adapter: DraftPodHostAdapter, preserveSession: boolean): Promise<void> {
  if (adapter.isInstallationBlocked) {
    leftHostAdapters.delete(adapter);
    await adapter.dispose({ preserveSession: true });
    return;
  }
  if (!leftHostAdapters.has(adapter)) {
    await adapter.dispose({ preserveSession });
    return;
  }
  const persistenceId = leftHostAdapters.get(adapter) ?? null;
  try {
    await adapter.dispose({ preserveSession: false });
  } catch (error) {
    leftHostAdapters.delete(adapter);
    // An earlier refused Leave of this pod may be the one that carries the outcome out.
    const earlier = persistenceId ? retriedEnds.get(persistenceId) : undefined;
    const ended = finishLeftHost(adapter, persistenceId).catch(console.warn).then(() => earlier).finally(() => {
      if (persistenceId && retriedEnds.get(persistenceId) === ended) retriedEnds.delete(persistenceId);
    });
    if (persistenceId) retriedEnds.set(persistenceId, ended);
    throw error;
  }
  if (persistenceId) clearActiveDraftPodFor(persistenceId);
}

/**
 * Carries the outcome of the tries a host makes after its Leave was refused
 * through the same teardown. A deleted record ends the pod as that Leave would
 * have; a record the host gave up on leaves the pod set down, with its record
 * and locator, so it can be opened again. A pod whose record another tab took
 * stays as its Leave left it.
 */
async function finishLeftHost(adapter: DraftPodHostAdapter, persistenceId: string | null): Promise<void> {
  const outcome = await adapter.settleRetriedEnd();
  if (outcome === null || outcome === "takenOver") {
    clearSettledClosingError();
    return;
  }
  // Another Leave has begun and is still waiting to end this pod. It finds the
  // record kept, reports that, and its own follow-up sets the pod down.
  if (outcome === "kept" && leftHostAdapters.has(adapter)) return;
  if (outcome === "deleted") {
    leftHostAdapters.set(adapter, persistenceId);
    // A teardown that only set the pod down left its locator.
    hostAdapterTeardowns.delete(adapter);
  }
  const owner = installedDraftOwner;
  if (owner?.role === "host" && owner.adapter === adapter) {
    const set = useMultiplayerDraftStore.setState;
    disposeMatchAdapter(set);
    // Nothing replaces this pod and no route ends it, so the epoch stays: a start
    // or a resume that is still waiting or reading beside it goes on.
    const teardown = disposeDetachedOwner(detachInstalledDraftOwner(), true);
    retainDraftSessionTeardown(owner.persistenceId, teardown);
    // The pod page reads the locator as it renders, so a deleted pod's goes
    // before the state that renders the page.
    if (outcome === "deleted" && persistenceId) clearActiveDraftPodFor(persistenceId);
    set(initialState);
  } else {
    // A pod being installed meanwhile publishes only over the locator it read, so
    // this pod's stays until that installation has settled.
    while (activeHostInstallations > 0) await hostInstallationSettlement;
    await disposeHostAdapter(adapter, true);
  }
}

async function disposeGuestAdapter(adapter: DraftPodGuestAdapter, preserveRecovery = true): Promise<void> {
  if (disposedGuestAdapters.has(adapter)) return;
  disposedGuestAdapters.add(adapter);
  await adapter.dispose({ preserveRecovery });
}

/** Disposes a native adapter once; its dispose is synchronous and sends nothing. */
function disposeNativeAdapter(adapter: ServerDraftAdapter): Promise<void> {
  if (!disposedNativeAdapters.has(adapter)) {
    disposedNativeAdapters.add(adapter);
    adapter.dispose();
  }
  return Promise.resolve();
}

/** Settles once the detached owner's teardown has, whatever its outcome; at once for none. */
async function disposeDetachedOwner(
  detached: InstalledDraftOwner | null,
  preserveSession: boolean,
): Promise<void> {
  await Promise.allSettled(detached ? [disposeOwnerAdapter(detached, preserveSession)] : []);
}

function disposeOwnerAdapter(owner: InstalledDraftOwner, preserveSession: boolean): Promise<void> {
  switch (owner.role) {
    case "host":
      return disposeHostAdapter(owner.adapter, preserveSession);
    case "guest":
      return disposeGuestAdapter(owner.adapter, preserveSession);
    case "native":
      return disposeNativeAdapter(owner.adapter);
    default:
      return assertNever(owner);
  }
}

/**
 * What a leave of `owner` waits for: a host's teardown, or a guest's
 * host-acknowledged leave. A guest whose own failure detached it while the
 * leave was ending its bring-ups is not installed, and leaves nothing to wait for.
 * A native seat has no leave message: its leave is its adapter's dispose and,
 * for a leave that keeps no recovery, its capability's exact clear.
 */
function leaveWait(
  owner: InstalledDraftOwner | null,
  preserveRecovery: boolean,
  cleanup: DraftRoomLeaveReference | undefined,
): Promise<void> | null {
  if (!owner) return null;
  switch (owner.role) {
    case "host":
      return disposeHostAdapter(owner.adapter, preserveRecovery);
    case "guest": {
      if (installedDraftOwner !== owner) return null;
      const pending = pendingGuestLeaves.get(owner);
      if (preserveRecovery || !pending) return owner.adapter.dispose({ preserveRecovery }).then(() => undefined);
      return pending.wait ??= owner.adapter.dispose({
        preserveRecovery,
        onDisconnected: cleanup ? "retain" : "dispose",
      }).then(async (outcome) => {
        if (outcome === "disconnected") {
          // Keep the validated room intent and allow a fresh Leave after reconnect.
          pending.wait = undefined;
          throw new Error("Draft host disconnected before sending leave");
        }
        try {
          await (outcome === "acknowledged" ? completeGuestLeaveRooms(pending) : pending.completion);
        } finally {
          pendingGuestLeaves.delete(owner);
        }
      }, (error: unknown) => {
        // A failed Leave can be retried even after the active locator changes.
        pending.wait = undefined;
        throw error;
      });
    }
    case "native":
      if (installedDraftOwner !== owner) return null;
      void disposeNativeAdapter(owner.adapter);
      return !preserveRecovery && owner.capability ? clearNativeDraftCapability(owner.capability) : null;
    default:
      return assertNever(owner);
  }
}

/** Retains teardown after the active adapter ref has been detached on route abort. */
function retainDraftSessionTeardown(
  persistenceId: string | null,
  teardown: Promise<void>,
): void {
  if (!persistenceId) return;
  const previous = retainedDraftSessionTeardowns.get(persistenceId);
  const retained = previous
    ? previous.then(() => teardown, () => teardown)
    : teardown;
  retainedDraftSessionTeardowns.set(persistenceId, retained);
  void retained.then(
    () => {
      if (retainedDraftSessionTeardowns.get(persistenceId) === retained) {
        retainedDraftSessionTeardowns.delete(persistenceId);
      }
    },
    () => {
      if (retainedDraftSessionTeardowns.get(persistenceId) === retained) {
        retainedDraftSessionTeardowns.delete(persistenceId);
      }
    },
  );
}

/** Waits for the previous local owner of this persisted draft session to finish. */
async function claimDraftSessionOwner(persistenceId: string | undefined): Promise<void> {
  if (!persistenceId) return;
  await retainedDraftSessionTeardowns.get(persistenceId);
}

function lifecycleSignal(controller: AbortController): AbortSignal {
  return controller.signal;
}

function intergameAction(payload: DraftIntergameCommandPayload): GameAction {
  switch (payload.type) {
    case "SubmitSideboard":
      return { type: "SubmitSideboard", data: { main: payload.main, sideboard: payload.sideboard } };
    case "ChoosePlayDraw":
      return { type: "ChoosePlayDraw", data: { play_first: payload.playFirst } };
  }
}

const RARITY_SCORE: Record<string, number> = {
  mythic: 4,
  rare: 3,
  uncommon: 2,
  common: 1,
};

function preferredColors(pool: DraftCardInstance[]): Set<string> {
  const counts = new Map<string, number>();
  for (const card of pool) {
    for (const color of card.colors) {
      counts.set(color, (counts.get(color) ?? 0) + 1);
    }
  }

  return new Set(
    [...counts.entries()]
      .sort(([, a], [, b]) => b - a)
      .slice(0, 2)
      .map(([color]) => color),
  );
}

function curveScore(cmc: number, poolSize: number): number {
  if (poolSize < 5) {
    if (cmc <= 2) return 1;
    if (cmc >= 6) return -1;
    return 0;
  }

  if (cmc >= 2 && cmc <= 4) return 2;
  if (cmc >= 6) return -1;
  return 0;
}

function scoreDraftCard(card: DraftCardInstance, colors: Set<string>, poolSize: number): number {
  const rarityScore = (RARITY_SCORE[card.rarity.toLowerCase()] ?? 0) * 2;
  let colorScore = 0;
  if (card.colors.length === 0) {
    colorScore = 1;
  } else if (colors.size > 0) {
    colorScore = card.colors.some((color) => colors.has(color)) ? 3 : -1;
  }

  return rarityScore + colorScore + curveScore(card.cmc, poolSize);
}

/**
 * One whole CR 903.13b pick step: the top `view.required_pick_count` cards of
 * the current pack by the existing `scoreDraftCard` heuristic.
 *
 * The count is the engine's — never re-derived from `view.kind`, which cannot
 * see an odd pack's final one-card step. `Array.prototype.sort` is stable in
 * ES2019+ and sorts a COPY, so ties keep pack order and the N = 1 result is
 * identical to the previous first-best-wins linear scan. `preferredColors` and
 * the pool size are computed once, outside the comparator, exactly as before.
 *
 * Pick *quality* for a multi-card step is out of scope: these are the top N
 * independently scored cards, not a good pair.
 */
function chooseAutoPickCards(view: DraftPlayerView | null): string[] {
  const pack = view?.current_pack;
  if (!pack || pack.length === 0) return [];

  const colors = preferredColors(view.pool);
  const poolSize = view.pool.length;
  const scored = pack.map((card) => ({
    instanceId: card.instance_id,
    score: scoreDraftCard(card, colors, poolSize),
  }));
  scored.sort((a, b) => b.score - a.score);

  return scored.slice(0, view.required_pick_count).map((entry) => entry.instanceId);
}

function seatForLaunchGamePlayer(launch: DraftMatchLaunch, gamePlayer: number): number {
  if (launch.type !== "Bot" && launch.roomAdmission) {
    return launch.roomAdmission.binding.gameToPod[gamePlayer];
  }
  switch (launch.type) {
    case "HumanHost":
      return gamePlayer === 0 ? launch.localSeat : launch.opponentSeat;
    case "HumanGuest":
      return gamePlayer === 1 ? launch.localSeat : launch.opponentSeat;
    case "Bot":
      return gamePlayer === 0 ? launch.localSeat : launch.botSeat;
  }
}

function winnerSeatForLaunch(launch: DraftMatchLaunch, gameWinner: number | null): number | null {
  return gameWinner === null ? null : seatForLaunchGamePlayer(launch, gameWinner);
}

function winnerSeatForGameResult(launch: DraftMatchLaunch, gameWinner: number | null): number | null {
  return gameWinner === null ? null : seatForLaunchGamePlayer(launch, gameWinner);
}

function localLaunchDeck(launch: DraftMatchLaunch) {
  switch (launch.type) {
    case "HumanHost":
    case "Bot":
      return launch.deckPayload.player;
    case "HumanGuest":
      return launch.localDeck;
  }
}

/**
 * The pod-level state a match launch installs. The between-games seed is
 * per-match: a new match's game-2 sideboarding starts from the deck
 * registered for THAT match (the latest accepted submission, which a Casual
 * pod may have revised between rounds — MTR 7.3), never from a prior match's
 * sideboard configuration. A re-delivered start for the SAME match
 * (reconnect) keeps the in-match configuration for the next game.
 */
function matchStartState(
  state: MultiplayerDraftState,
  launch: DraftMatchLaunch,
  phase: MultiplayerDraftPhase = "matchInProgress",
): Partial<MultiplayerDraftState> {
  return {
    matchPairing: launch,
    phase,
    intergameWorkspaceState: state.matchPairing?.matchId === launch.matchId
      ? state.intergameWorkspaceState
      : null,
  };
}

function nameMultiset(names: readonly string[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return counts;
}

function sameNameMultiset(left: readonly string[], right: readonly string[]): boolean {
  const leftCounts = nameMultiset(left);
  const rightCounts = nameMultiset(right);
  return leftCounts.size === rightCounts.size
    && [...leftCounts].every(([name, count]) => rightCounts.get(name) === count);
}

interface AcceptedSubmission {
  view: DraftPlayerView;
  mainDeck: readonly string[];
  /** The registration's partition (`projectWorkspaceRegistration` on `registration`). */
  partition: DraftWorkspacePartition | null;
  workspace: DraftWorkspaceState | null;
  commanders: readonly string[];
  companion: string | null;
  /** How the accepted deck registered: by exact drafted copy, or by name. */
  registration: DeckRegistrationRoute;
}

function acceptedSubmissionPatch(input: AcceptedSubmission): Partial<MultiplayerDraftState> {
  return {
    submittedDeck: [...input.mainDeck],
    submittedPartition: input.partition,
    submittedCompanion: input.companion,
    // What the submission registered, arranged as its registration reads it: a
    // Bo3 match's sideboarding starts from it, so its zones match the deck the
    // host registered (CR 100.4b).
    submittedWorkspaceState: input.workspace
      ? registeredWorkspace(cloneWorkspace(input.workspace), input.view.pool, input.registration)
      : null,
  };
}

function saveAcceptedSubmission(input: AcceptedSubmission): void {
  if (!input.partition) return;
  void autosaveDraftDeck({
    view: input.view,
    setCode: null,
    partition: input.partition,
    commanders: input.commanders,
    companion: input.companion,
  });
}

function recordAcceptedSubmission(input: AcceptedSubmission): void {
  const generation = lifecycleGeneration;
  useMultiplayerDraftStore.setState(acceptedSubmissionPatch(input));
  if (generation === lifecycleGeneration) saveAcceptedSubmission(input);
}

function computeAcceptedDeckOwner(
  record: AcceptedDraftDeckOwner | undefined,
  view: DraftPlayerView,
  base: DraftWorkspaceState,
  options: {
    readonly seatIndex: number | null;
    readonly currentDeckRevision: AcceptedDraftDeckOwner | null;
    readonly isNative: boolean;
    readonly consumePendingNamesOnly: boolean;
  },
): AcceptedSubmission | null {
  if (!record || options.isNative) return null;
  if (record.seat !== options.seatIndex) return null;
  if (options.currentDeckRevision && record.revision <= options.currentDeckRevision.revision) return null;

  let workspace: DraftWorkspaceState | null = null;
  let partition: DraftWorkspacePartition | null = null;
  if (record.copySelection !== undefined) {
    const poolById = new Map(view.pool.map((card) => [card.instance_id, card]));
    if (record.copySelection.some((id, index) => id !== null
      && poolById.get(id)?.name !== record.mainDeck[index])) return null;
    const mainIds = new Set(record.copySelection);
    if (record.sideboardCopyIds === undefined) return null;
    const sideboardIds = new Set(record.sideboardCopyIds);
    if ([...sideboardIds].some((id) => !poolById.has(id))) return null;
    workspace = createDraftWorkspaceState();
    workspace.placements = Object.fromEntries(view.pool.flatMap<[string, DraftCardPlacement]>((card, order) => {
      const zone = mainIds.has(card.instance_id) ? "deck" : sideboardIds.has(card.instance_id) ? "sideboard" : null;
      return zone === null ? [] : [[card.instance_id, {
        ...(base.placements[card.instance_id] ?? { row: 0, column: 0, order }),
        zone,
      }]];
    }));
    for (const [index, id] of record.copySelection.entries()) {
      if (id !== null) continue;
      const instanceId = makeVirtualBasicInstanceId(`accepted:${record.revision}:${index}`);
      workspace.virtualBasics.push({ instanceId, name: record.mainDeck[index] });
      workspace.placements[instanceId] = { zone: "deck", row: 0, column: 0, order: view.pool.length + index };
    }
    partition = projectWorkspacePartition(workspace, view.pool);
  } else if (options.currentDeckRevision?.copySelection === undefined) {
    // A legacy revision can confirm a matching layout without claiming physical IDs from an exact revision.
    const captured = record.submissionId === undefined
      ? undefined
      : submittedNamesOnlyWorkspaces.get(record.submissionId);
    if (options.consumePendingNamesOnly && record.submissionId !== undefined) {
      submittedNamesOnlyWorkspaces.delete(record.submissionId);
    }
    const submitted = captured ?? base;
    // CR 100.4b: a revision without copies registered its main deck by name,
    // so its sideboard is the engine's names registration -- the one the host
    // launches with -- never an addition staged in the Pool. Unresolvable
    // while the engine is not prepared: then nothing is recorded or seeded.
    const projected = projectWorkspaceRegistration(submitted, view.pool, "names");
    if (projected !== null && sameNameMultiset(projected.mainDeck, record.mainDeck)) {
      workspace = submitted;
      partition = projected;
    }
  }

  return {
    view, workspace, partition,
    mainDeck: record.mainDeck,
    commanders: record.commanders,
    companion: record.companion,
    registration: record.copySelection === undefined ? "names" : "exact-copies",
  };
}

function prepareEventViewPublication(input: {
  readonly view: DraftPlayerView;
  readonly acceptedDeckOwner?: AcceptedDraftDeckOwner;
  readonly baseState: DraftWorkspaceState | null;
  readonly restoredState?: DraftWorkspaceState | null;
  readonly currentDeckRevision: AcceptedDraftDeckOwner | null;
  readonly seatIndex: number | null;
  readonly isNative: boolean;
  readonly consumePendingNamesOnly: boolean;
}): {
  readonly workspace: DraftWorkspaceState;
  readonly accepted: AcceptedSubmission | null;
  readonly publish: boolean;
  readonly patch: Partial<MultiplayerDraftState> & { readonly phase: MultiplayerDraftPhase };
} {
  const {
    view,
    acceptedDeckOwner,
    baseState,
    restoredState,
    currentDeckRevision,
    seatIndex,
    isNative,
    consumePendingNamesOnly,
  } = input;
  const presentation = draftViewPresentation(view);
  const retained = Boolean(
    currentDeckRevision?.copySelection !== undefined
    && acceptedDeckOwner
    && acceptedDeckOwner.revision <= currentDeckRevision.revision,
  );
  const hasRestored = restoredState !== undefined;
  const base = (retained ? baseState : hasRestored ? (restoredState ?? baseState) : baseState)
    ?? createDraftWorkspaceState();
  // Cards can arrive on this path with no placement resolved for them: the host
  // decides for a timed-out seat and broadcasts the result, a guest receives
  // every one of its own shared-stack takes this way, and a reconnect or a
  // resume arrives holding a whole pool at once. Same treatment as the decision
  // path, for the same reason — otherwise they land in column 0.
  const workspace = placeArrivingPoolCards(
    reconcileDraftWorkspace(base, view).workspace,
    unplacedPoolIds(base, view.pool),
    view.pool,
    view.pool_groups,
    getArrivingCardBoardPreferences(),
  );
  const accepted = computeAcceptedDeckOwner(acceptedDeckOwner, view, workspace, {
    seatIndex,
    currentDeckRevision,
    isNative,
    consumePendingNamesOnly,
  });
  const exactWorkspace = acceptedDeckOwner?.copySelection !== undefined ? accepted?.workspace ?? null : null;
  const finalWorkspace = reconcileDraftWorkspace(exactWorkspace ?? workspace, view).workspace;
  const publish = !exactWorkspace && !retained && !presentation.isReadOnly && (hasRestored
    ? (restoredState === null ? view.pool.length > 0 : workspace !== base)
    : workspace !== baseState);
  const patch: Partial<MultiplayerDraftState> & { readonly phase: MultiplayerDraftPhase } = {
    phase: presentation.podPhase,
    // Only overwrite the clock when the view actually carries one. A view
    // NEVER does on the P2P path -- `draft-core` publishes
    // `timer_remaining_ms: None` on every view it builds, and the countdown
    // is a host-side JS timer delivered by `timerTick`.
    ...(typeof view.timer_remaining_ms === "number"
      ? { timerRemainingMs: view.timer_remaining_ms }
      : {}),
    standings: view.standings ?? [],
    currentRound: view.current_round ?? 0,
    pairings: view.pairings ?? [],
    // CR 702.139a: the host-accepted designation is authoritative, so a
    // reload or rejoin that lost the local record (or whose replayed command
    // is already acknowledged and cleared) restores it from the view. Only a
    // PRESENT value is applied: an absent field never erases a designation,
    // which `recordAcceptedSubmission` clears when an accepted resubmit
    // drops the companion.
    ...(!acceptedDeckOwner && !currentDeckRevision && typeof view.submitted_companion === "string"
      ? { submittedCompanion: view.submitted_companion }
      : {}),
    ...(accepted ? acceptedSubmissionPatch(accepted) : {}),
  };
  return { workspace: finalWorkspace, accepted, publish, patch };
}

function disposeMatchController(): void {
  activeMatchController?.dispose();
  activeMatchController = null;
}

async function loadDraftGameHost(launch: Extract<DraftMatchLaunch, { type: "HumanHost" }>) {
  const room = launch.roomAdmission;
  if (!room) return null;
  const saved = await loadDraftRoomHostSessionStrict(draftMatchGameId(launch));
  if (saved) assertDraftRoomHostBinding(saved, room, launch.matchRoomCode);
  return saved;
}

async function retryDraftSettlement(launch: DraftMatchLaunch, role: DraftRole): Promise<void> {
  if (launch.binding.matchAuthoritySeat !== launch.localSeat) return;
  const owner = installedDraftOwner;
  const host = installedHost();
  const guest = installedGuest();
  const stillInstalled = () => installedDraftOwner === owner;
  let settlement = await loadDraftSettlementOutbox(launch.binding);
  // The game host can crash after committing the result and before writing
  // the pod outbox. Replay that result under the frozen pod seat assignment.
  if (!settlement && launch.type === "HumanHost" && isDraftRoomLaunchForSeat(launch, launch.localSeat)) {
    const saved = await loadDraftGameHost(launch);
    const terminal = saved && await loadP2PTerminalResult(saved.sessionKey);
    if (terminal && terminal.key === saved?.sessionKey && terminal.recipient === 0 && (terminal.display.winner === null
      || terminal.display.winner === 0 || terminal.display.winner === 1) && stillInstalled()) {
      settlement = {
        binding: launch.binding,
        receiptId: terminal.terminalId,
        winnerSeat: winnerSeatForLaunch(launch, terminal.display.winner),
      };
      await saveDraftSettlementOutbox(settlement);
    }
  }
  if (!settlement || !stillInstalled()) return;
  if (role === "host" && host) {
    await host.submitMatchSettlement(settlement);
    await clearDraftSettlementOutbox(launch.binding);
  } else if (role === "guest" && guest) {
    guest.sendMatchSettlement(settlement);
  }
}

/** The engine-side AI seat for a Bot draft match (the local player is game
 *  player 0, the bot is 1). Single authority shared by the live game-loop
 *  controller and the Resolve All batch drain, so the drain can never play
 *  the bot at a different difficulty than the controller driving it. */
export const DRAFT_BOT_AI_SEAT: AISeatBinding = { playerId: 1, difficulty: "Medium" };

/**
 * The board a commit installs as a LOAD: whose saved return mode it carries,
 * and the player's preference when the load began.
 */
interface LoadedReturnModeAdoption {
  readonly seat: PlayerId;
  readonly held: PriorityModeAtLoad;
}

/**
 * Returns the `GameLoopController` it just created, so a caller whose OWN
 * `throwIfAborted()` fires right after this resolves can dispose exactly that
 * controller by identity from its own catch.
 *
 * `load` is passed only when the committed board can resume a saved game (a
 * draft room's restored host start, a guest's rejoin with a retained token, or
 * a native seat's match board, which is the running game's state when the seat
 * reattaches after a reload or a server restart): the engine gives a saved
 * Auto-pass's base mode back when that Auto-pass ends, so the saved mode
 * becomes the preference for this load. A native reattach's `held` is the
 * preference as its resume began, before its first await, so it covers the
 * whole reattach: the capability read, the socket and its answer, and this
 * install. A fresh pregame, a Bot match and a Commander launch keep the
 * player's own preference, and so does a native match's first board, which
 * holds no Auto-pass.
 */
async function installMatchRuntime(
  gameId: string,
  adapter: EngineAdapter,
  initResult: SubmitResult,
  controllerMode: "ai" | "online",
  signal: AbortSignal,
  load?: LoadedReturnModeAdoption,
): Promise<GameLoopController> {
  // Fetched after this match's engine is up, so the snapshot is
  // newest-by-construction under the global seq counter: it always passes the
  // commit gate, and it inherently drops any commit still in flight from the
  // previous game of a Bo3 (whose stamps are strictly lower).
  const snapshot = await adapter.getSnapshot();
  // Before any global write: an abandoned attempt must not replace, or dispose, a newer attempt's runtime.
  signal.throwIfAborted();
  const initLogEntries: GameLogEntry[] = (initResult.log_entries ?? []).map((entry, i) => ({
    ...entry,
    seq: i,
  }));

  const accepted = useGameStore.getState().commitEngineSnapshot(snapshot, {
    extraState: {
      gameId,
      gameMode: "draft-match",
      adapter,
      // A match's game is a new engine game, so it is a new session, even on
      // an adapter an earlier match used: what was sent to the earlier game,
      // such as the player's gameplay preferences, is owed to this one again.
      gameSessionGeneration: nextGameSessionGeneration(),
      events: [] as GameEvent[],
      eventHistory: [] as GameEvent[],
      logHistory: initLogEntries,
      nextLogSeq: initLogEntries.length,
      stateHistory: [],
      turnCheckpoints: [],
      lobbyProgress: null,
    },
  });
  // As on the other load paths, after the board is published. The preference
  // sync sends nothing while that board is on Auto-pass.
  if (accepted && load) adoptLoadedReturnMode(snapshot.state, load.seat, load.held);

  disposeMatchController();
  activeMatchController = createGameLoopController({
    mode: controllerMode,
    difficulty: DRAFT_BOT_AI_SEAT.difficulty,
    aiSeats: controllerMode === "ai" ? [DRAFT_BOT_AI_SEAT] : undefined,
    playerCount: 2,
  });
  activeMatchController.start();
  return activeMatchController;
}

function saveDraftPodProgress(phase: ActiveDraftPodPhase, view?: DraftPlayerView | null): void {
  const meta = loadActiveDraftPod();
  if (!meta) return;
  saveActiveDraftPod({
    ...meta,
    phase,
    pickCount: view?.pool.length ?? meta.pickCount,
    updatedAt: Date.now(),
  });
}

function updateActiveDraftPod(patch: Partial<ActiveDraftPodMeta>): void {
  const meta = loadActiveDraftPod();
  if (!meta) return;
  saveActiveDraftPod({ ...meta, ...patch, updatedAt: Date.now() });
}

function activePhaseForHostStatus(status: DraftPodHostStatus): ActiveDraftPodPhase | null {
  switch (status) {
    case "lobby":
    case "drafting":
    case "review":
    case "deckbuilding":
    case "pairing":
    case "matchInProgress":
    case "complete":
      return status;
    case "roundComplete":
      return "pairing";
    case "idle":
    case "connecting":
    case "error":
      return null;
  }
}

function activePhaseForPresentation(presentation: DraftViewPresentation): ActiveDraftPodPhase | null {
  switch (presentation.podPhase) {
    case "lobby":
    case "drafting":
    case "review":
    case "deckbuilding":
    case "pairing":
    case "matchInProgress":
    case "complete":
      return presentation.podPhase;
    case "roundComplete":
      return "pairing";
    case "error":
      return null;
  }
}

function activePhaseForDraftView(view: DraftPlayerView): ActiveDraftPodPhase | null {
  return activePhaseForPresentation(draftViewPresentation(view));
}

/**
 * Release the game-store runtime installed by `installMatchRuntime`, but only
 * while `adapter` is still the adapter sitting in `useGameStore`.
 *
 * The identity guard is the whole point. A later bring-up may already have
 * committed its own adapter under a new game id, and an unconditional clear
 * would blank that live game on behalf of a dead one.
 *
 * Documented exemption from the `commitEngineSnapshot` single-writer invariant:
 * this is a teardown clear, not a live-game commit. It has no snapshot to gate
 * on, and any subsequent live commit arrives newest-by-construction (a fresh
 * post-init fetch), so it cannot be resurrected by a stale pair.
 */
function clearInstalledGameRuntime(adapter: unknown): void {
  if (!adapter || useGameStore.getState().adapter !== adapter) return;
  useGameStore.setState({
    gameId: null,
    gameState: null,
    events: [],
    eventHistory: [],
    logHistory: [],
    nextLogSeq: 0,
    adapter: null,
    waitingFor: null,
    legalActions: [],
    autoPassRecommended: false,
    endContinuousEffectOffers: [],
    spellCosts: {},
    legalActionsByObject: {},
    activationBlockReasons: {},
    stateHistory: [],
    turnCheckpoints: [],
  });
}

/**
 * Dispose the active match adapter (P2PHostAdapter or P2PGuestAdapter).
 *
 * Documented exemption from the `commitEngineSnapshot` single-writer invariant:
 * see `clearInstalledGameRuntime`, which performs the game-store half.
 */
function disposeMatchAdapter(set: SetFn): void {
  const state = useMultiplayerDraftStore.getState();
  // Ahead of the adapter check: a start still bringing the pairing up has published no adapter.
  abandonMatchStart();
  // A native match runs on the draft adapter, which only its owner's end disposes.
  if (nativeMatch) {
    retireNativeMatch();
    set({ nativeMatchSeat: null });
  }
  disposeMatchController();
  if (state.matchAdapter) {
    const adapter = state.matchAdapter as { dispose?: () => void };
    adapter.dispose?.();
    clearInstalledGameRuntime(state.matchAdapter);
    set({
      matchAdapter: null,
      matchPairing: null,
      commanderLaunch: null,
      commanderSeat: null,
      sideboardPrompt: null,
      playDrawPrompt: null,
      sideboardSubmitted: false,
    });
  }
}

/**
 * Disposes a captured `GameLoopController` by IDENTITY, and nulls
 * `activeMatchController` only while it is still this instance — so a newer
 * session's own controller, installed after this one was captured, is never
 * touched.
 *
 * The nulling matters beyond this call: `disposeMatchAdapter` calls
 * `disposeMatchController()` UNCONDITIONALLY, even when it has no
 * `matchAdapter` of its own to dispose. Left un-nulled, a later unrelated
 * session's own `leave`/`reset` would find `activeMatchController` still
 * pointing at this already-disposed instance and call `.dispose()` on it a
 * second time.
 */
function disposeCapturedMatchController(controller: GameLoopController | null): void {
  if (!controller) return;
  controller.dispose();
  if (controller === activeMatchController) activeMatchController = null;
}

/**
 * `disposeMatchAdapter`'s counterpart for `leave`'s early-return arms, once a
 * newer `hostDraft`/`joinDraft` already owns the store: disposes a match
 * adapter/controller pair by the IDENTITY the caller captured, without a
 * `set()` — an early-return arm exists precisely to leave the store's state to
 * its newer owner, and `disposeMatchAdapter`'s `set()` would overwrite it.
 *
 * Capturing by identity is what makes this reachable: by the time a newer
 * session's own opening `replaceDraftSession` clears the STORE'S
 * `matchAdapter` field, `get().matchAdapter` no longer answers "what did this
 * call own", so the caller must have asked before its first `await`.
 */
function disposeCapturedMatchRuntime(adapter: unknown, controller: GameLoopController | null): void {
  disposeCapturedMatchController(controller);
  if (adapter) {
    clearInstalledGameRuntime(adapter);
    (adapter as { dispose?: () => void }).dispose?.();
  }
}

/**
 * One draft match a native seat plays, from the server's announcement to its
 * retirement. Its game runs on the seat's own draft adapter, which this
 * record never disposes.
 */
interface NativeMatchRecord {
  readonly owner: InstalledNativeOwner;
  readonly identity: NativeDraftMatchIdentity;
  readonly opponentPlayer: PlayerId;
  readonly opponentName: string;
  readonly gameId: string;
  /**
   * The player's priority preference as the resume whose reattach announced
   * this match began; null for a match announced to a live owner.
   */
  readonly loadBegan: PriorityModeAtLoad | null;
  /** Aborted when the record is retired, so its install writes nothing after. */
  readonly abort: AbortController;
  state: "announced" | "installing" | "installed";
  /** Whether the owner's socket is still open; `lost` once it closed, for the rest of this record. */
  connection: NativeMatchConnection;
  /** The install, then each later update, delivered in arrival order. */
  delivery: Promise<void>;
  controller: GameLoopController | null;
}

/** The installed native owner's current match, if any. */
let nativeMatch: NativeMatchRecord | null = null;

function sameNativeMatchIdentity(left: NativeDraftMatchIdentity, right: NativeDraftMatchIdentity): boolean {
  return left.matchId === right.matchId
    && left.yourPlayer === right.yourPlayer
    && left.fullKey.game_code === right.fullKey.game_code
    && left.fullKey.generation === right.fullKey.generation;
}

/** Retires the native match: its game runtime and controller go, the draft adapter stays. Writes no store state. */
function retireNativeMatch(): void {
  const record = nativeMatch;
  if (!record) return;
  nativeMatch = null;
  record.abort.abort();
  disposeCapturedMatchController(record.controller);
  clearInstalledGameRuntime(record.owner.adapter);
}

/**
 * A match the server announced: a new identity retires the previous match and
 * waits for its own `GameStarted`. `loadBegan` is the preference as the resume
 * that delivered the announcement began, or null for a live owner's.
 */
function announceNativeMatch(
  owner: InstalledNativeOwner,
  event: Extract<ServerDraftAdapterEvent, { type: "matchStarting" }>,
  set: SetFn,
  loadBegan: PriorityModeAtLoad | null,
): void {
  const identity: NativeDraftMatchIdentity = {
    matchId: event.matchId,
    fullKey: event.fullKey,
    yourPlayer: event.yourPlayer,
  };
  if (nativeMatch?.owner === owner && sameNativeMatchIdentity(nativeMatch.identity, identity)) return;
  retireNativeMatch();
  nativeMatch = {
    owner,
    identity,
    opponentPlayer: event.opponentPlayer,
    opponentName: event.opponentName,
    gameId: `draft-match-${event.matchId}`,
    loadBegan,
    abort: new AbortController(),
    state: "announced",
    connection: "open",
    delivery: Promise.resolve(),
    controller: null,
  };
  set({ nativeMatchSeat: null });
}

/**
 * The installed owner's socket closed: its current match, if any, has lost
 * the connection its game runs on, and the seat already published for that
 * match says so. A seat published later reads it from the record.
 */
function loseNativeMatchConnection(owner: InstalledNativeOwner, set: SetFn): void {
  const record = nativeMatch;
  if (record === null || record.owner !== owner) return;
  record.connection = "lost";
  const seat = useMultiplayerDraftStore.getState().nativeMatchSeat;
  if (seat !== null && seat.gameId === record.gameId) set({ nativeMatchSeat: { ...seat, connection: "lost" } });
}

/**
 * A game update on the native adapter. It acts only when the adapter accepted
 * the `GameStarted` of the match the record holds: the first installs that
 * match's runtime and binds its seat; each later one is delivered after it,
 * in arrival order, with the snapshot it cached on arrival.
 */
function deliverNativeMatchUpdate(
  owner: InstalledNativeOwner,
  event: Extract<ServerDraftAdapterEvent, { type: "gameStateUpdated" }>,
  set: SetFn,
): void {
  const record = nativeMatch;
  const accepted = owner.adapter.currentMatchIdentity;
  if (!record || record.owner !== owner || !accepted || !sameNativeMatchIdentity(accepted, record.identity)) return;
  if (record.state === "announced") {
    record.state = "installing";
    // The seat's recovery record holds this match's credential from now on,
    // replacing an earlier match's, so a lost terminal delivery can be retrieved.
    if (owner.capability !== null) void bindNativeDraftMatch(owner.capability, owner.adapter.currentMatchCredential);
    record.delivery = bindNativeMatchRuntime(record, set);
    return;
  }
  const snapshot = owner.adapter.getSnapshot();
  void snapshot.catch(() => {});
  record.delivery = record.delivery
    .then(async () => {
      const arrived = await snapshot;
      if (nativeMatch !== record) return;
      await processRemoteUpdate(arrived, event.events, event.logEntries);
    })
    .catch((error: unknown) => {
      if (nativeMatch !== record) return;
      // A rejected delivery is otherwise gone and the screen freezes on the
      // previous state: surface it and re-sync immediately.
      debugLog(`draft-match remote update failed: ${error instanceof Error ? error.message : String(error)}`);
      resyncFromAdapterSafely("delivery rejected");
    });
}

/**
 * Installs a native match's runtime on the draft adapter and publishes its
 * seat: the server's `your_player` and `opponent_player`. The board is
 * installed as a load for that seat, since a reattach delivers the running
 * game's state. The load holds the preference the record took as its resume
 * began, so a mode picked at any point of the reattach stands; a match
 * announced to a live owner reads the preference as this bind begins, on a
 * first board that holds no Auto-pass.
 */
async function bindNativeMatchRuntime(record: NativeMatchRecord, set: SetFn): Promise<void> {
  const { owner, identity, gameId, opponentPlayer, opponentName, loadBegan } = record;
  // A live owner's match reads before the install's first await.
  const load: LoadedReturnModeAdoption = { seat: identity.yourPlayer, held: loadBegan ?? priorityModeAtLoadStart() };
  try {
    activateOwnGameSleeve(gameId, identity.yourPlayer, captureSeatSleeve().localSleeve);
    const controller = await installMatchRuntime(
      gameId, owner.adapter, { events: [] }, "online", record.abort.signal, load,
    );
    if (nativeMatch !== record) {
      disposeCapturedMatchController(controller);
      clearInstalledGameRuntime(owner.adapter);
      return;
    }
    record.controller = controller;
    record.state = "installed";
    set({
      nativeMatchSeat: {
        gameId,
        matchId: identity.matchId,
        fullKey: identity.fullKey,
        yourPlayer: identity.yourPlayer,
        opponentPlayer,
        opponentName,
        connection: record.connection,
      },
    });
  } catch (error) {
    if (nativeMatch !== record) return;
    set({ error: error instanceof Error ? error.message : String(error) });
  }
}

/**
 * Shows the end of the native match `fullKey` on its game screen: the
 * committed winner and, when the server delivered one, its final view. It
 * waits for the match's install and earlier updates, then acts only while
 * that match's game is still the installed one. This is a terminal display,
 * as the other routes present a terminal, not an engine snapshot commit: it
 * first drops the game's pending dispatches, legal actions and open prompts,
 * which no longer apply. The match record and its controller stay until the
 * next announcement retires them.
 */
function presentNativeMatchEnd(
  owner: InstalledNativeOwner,
  fullKey: FullSessionKey,
  winner: PlayerId | null,
  finalView: GameState | undefined,
): void {
  const record = nativeMatch;
  if (!record || record.owner !== owner || !sameFullSessionKey(record.identity.fullKey, fullKey)) return;
  record.delivery = record.delivery
    .then(() => {
      if (nativeMatch !== record || record.state !== "installed") return;
      clearPromptOverlayState({ keepPresentation: true });
      presentTerminalResult(winner, finalView);
    })
    .catch((error: unknown) => {
      debugLog(`draft-match end failed: ${error instanceof Error ? error.message : String(error)}`);
    });
}

/**
 * After a settled reattach that attached no game, retrieves the outcome of
 * the match the seat's recovery record still holds a credential for, through
 * the Full route's terminal recovery: a retained delivery is re-read and
 * acknowledged, otherwise the terminal bootstrap is asked with that match's
 * key and credential. The credential is released only once the delivery is
 * acknowledged. An empty bootstrap returns no delivery for the supplied key
 * and token, so the credential is kept for a later reattach to try again, as
 * on a failed request; a later match's install replaces it, and the end of the
 * seat's record removes it. It runs in the installed owner's lifecycle and
 * publishes nothing once that ends.
 */
async function retrieveNativeMatchOutcome(owner: InstalledNativeOwner): Promise<void> {
  const hold = owner.capability;
  if (hold === null) return;
  const held = await loadNativeDraftMatch(hold);
  if (held === null || !isCurrentNativeOwner(owner)) return;
  // An attached game delivers its own terminal, and its install replaces the credential.
  if (owner.adapter.currentMatchIdentity !== null) return;
  await recoverFullTerminal(
    { serverUrl: hold.endpoint, fullKey: held.fullKey, playerToken: held.fullToken, terminalOnly: false },
    {
      isCancelled: () => !isCurrentNativeOwner(owner),
      emit: (event) => {
        if (event.type !== "terminalDelivery") return;
        const { delivery } = event;
        presentNativeMatchEnd(owner, delivery.key, delivery.display.winner, delivery.finalView);
      },
      retainTerminalRoute: () => {},
      releaseTerminalRoute: () => {
        void releaseNativeDraftMatch(hold, held.fullKey);
      },
      unreadableMessage: DRAFT_RECOVERY_CONNECTION_ERROR,
    },
  );
}

// ── Initial state ──────────────────────────────────────────────────────

const initialState: MultiplayerDraftState = {
  role: null,
  transport: null,
  phase: "idle",
  roomCode: null,
  hostPersistenceId: null,
  draftCode: null,
  seatIndex: null,
  view: null,
  nativeReadings: null,
  seats: [],
  joined: 0,
  total: 0,
  paused: false,
  pauseReason: null,
  pairing: null,
  error: null,
  guestRecoveryFailure: null,
  selectedCard: null,
  workspaceState: null,
  pendingPickIntent: null,
  interactionGeneration: 0,
  interactionGenerationCause: "lifecycle",
  pickInteractionLocked: false,
  workspaceSyncError: null,
  mainDeck: [],
  landCounts: {},
  timerRemainingMs: null,
  standings: [],
  currentRound: 0,
  nextPairingRound: 1,
  pairings: [],
  submittedDeck: [],
  submittedWorkspaceState: null,
  submittedCompanion: null,
  submittedPartition: null,
  intergameWorkspaceState: null,
  matchPairing: null,
  matchAdapter: null,
  nativeMatchSeat: null,
  commanderLaunch: null,
  commanderSeat: null,
  commanderJoinPending: false,
  sideboardPrompt: null,
  playDrawPrompt: null,
  sideboardSubmitted: false,
};

/** Abandon and write are one step because a bring-up can be pressed until this write clears the state its button renders from. */
function replaceDraftSession(set: SetFn, next: Partial<MultiplayerDraftState>): void {
  clearTerminalPresentation();
  abandonMatchStart();
  void abandonCommanderBringUp();
  set({ ...initialState, ...next });
}

/**
 * An attempt that waited out a host installation clears the session it left published only
 * while it still owns it: no successor moved the epoch, no reset or leave moved the lifecycle
 * generation, and no owner is installed. Returns whether it cleared.
 */
function clearAbandonedPresentation(
  set: SetFn,
  epoch: number,
  generation: number,
  patch: Partial<MultiplayerDraftState> = {},
): boolean {
  if (epoch !== draftAdapterEpoch || generation !== lifecycleGeneration || installedDraftOwner !== null) return false;
  replaceDraftSession(set, patch);
  return true;
}

/** The adapter a host start, a recovery's commit, a guest join or a native start or handoff installs. */
type DraftOwnerInstall =
  | { readonly role: "host"; readonly adapter: DraftPodHostAdapter; readonly persistenceId: string | null }
  | {
    readonly role: "guest";
    readonly adapter: DraftPodGuestAdapter;
    readonly standsOn: ActiveDraftGuestMetaCapture | null;
  }
  | {
    readonly role: "native";
    readonly adapter: ServerDraftAdapter;
    readonly participant: DraftRole;
    readonly capability: NativeDraftCapabilityHold | null;
  };

/**
 * Ends `owner`'s lifetime: aborts its controller and, when it is still the
 * installed owner, retires it and resets the session. One body for the route's
 * end and for an owner that is ended right after it was installed.
 */
function endInstalledDraftOwner(set: SetFn, owner: InstalledDraftOwner): void {
  owner.lifetime.controller.abort();
  if (installedDraftOwner !== owner) return;
  retireInstalledDraftOwner();
  set(initialState);
}

/**
 * The one step that installs the tab's draft owner, for a host start, a
 * recovery's commit and a guest join alike. The caller has already advanced
 * `draftAdapterEpoch` and detached the previous owner. It begins the owner's
 * lifecycle, makes it the installed owner, delivers the adapter's events only
 * while this owner is installed, ends the owner when `routeSignal` aborts
 * (until Start Match hands a native owner to its match), and publishes its
 * connecting session. It contains no await.
 */
function installDraftOwner(
  set: SetFn,
  install: DraftOwnerInstall,
  routeSignal: AbortSignal | undefined,
  options?: {
    readonly publishMode?: "immediate" | "deferred";
    readonly onHostEvent?: (event: DraftPodHostEvent) => void;
  },
): InstalledDraftOwner {
  const generation = beginDraftLifecycle();
  draftOwnerGeneration += 1;
  blockedHostInstallation = null;
  const controller = new AbortController();

  // The route's end ends this owner, and is not a successor: a leave still
  // waiting for it keeps waiting.
  const abortOwner = () => endInstalledDraftOwner(set, owner);
  const route = routeSignal ? { signal: routeSignal, listener: abortOwner } : null;

  let owner: InstalledDraftOwner;
  switch (install.role) {
    case "host": {
      const deliverHostEvent = options?.onHostEvent ?? ((event: DraftPodHostEvent) => handleHostEvent(event, set));
      const unsubscribe = install.adapter.onEvent((event) => {
        if (generation === lifecycleGeneration && installedDraftOwner === owner) {
          deliverHostEvent(event);
        }
      });
      owner = { ...install, lifetime: { controller, generation, unsubscribe, route } };
      break;
    }
    case "guest": {
      // The listener runs only on a later event, after `guest` is initialized.
      const unsubscribe = install.adapter.onEvent((event) => {
        if (generation === lifecycleGeneration && installedDraftOwner === guest) {
          handleGuestEvent(event, set, guest);
        }
      });
      const guest: InstalledGuestOwner = { ...install, lifetime: { controller, generation, unsubscribe, route } };
      owner = guest;
      break;
    }
    case "native": {
      const unsubscribe = install.adapter.onEvent((event) => {
        if (generation === lifecycleGeneration && installedDraftOwner === native) {
          handleNativeEvent(event, set, native, null);
        }
      });
      const native: InstalledNativeOwner = { ...install, lifetime: { controller, generation, unsubscribe, route } };
      owner = native;
      break;
    }
    default:
      return assertNever(install);
  }
  installedDraftOwner = owner;
  routeSignal?.addEventListener("abort", abortOwner, { once: true });

  if (options?.publishMode !== "deferred") {
    switch (owner.role) {
      case "host":
        replaceDraftSession(set, {
          role: "host",
          transport: "p2p",
          phase: "connecting",
          hostPersistenceId: owner.persistenceId,
          seatIndex: 0,
          interactionGeneration: nextInteractionGeneration(),
        });
        break;
      case "guest":
        replaceDraftSession(set, {
          role: "guest",
          transport: "p2p",
          phase: "connecting",
          interactionGeneration: nextInteractionGeneration(),
        });
        break;
      case "native":
        // The participant's role keeps the held-session predicates true for a
        // native seat. Native commands select the adapter by its installed
        // owner's role (`installedNative`), never by this one: starts, picks,
        // shared-stack decisions, deck submission and match play reach the
        // native adapter through each action's native arm, while workspace
        // publication stays P2P-only.
        replaceDraftSession(set, {
          role: owner.participant,
          transport: "native",
          phase: "connecting",
          draftCode: owner.capability?.draftCode ?? null,
          interactionGeneration: nextInteractionGeneration(),
        });
        break;
      default:
        assertNever(owner);
    }
  }

  return owner;
}

type HostInstallationOutcome =
  | { readonly status: "installed" }
  | { readonly status: "incompatible"; readonly errorMessage: string }
  | { readonly status: "unreadable"; readonly errorMessage: string }
  | { readonly status: "aborted" }
  | { readonly status: "superseded" }
  | { readonly status: "offline" }
  | { readonly status: "failed"; readonly errorMessage: string };

async function installP2PHostThroughTransaction(input: {
  readonly set: SetFn;
  readonly config: DraftPodHostConfig;
  readonly provisional: ProvisionalDraftOwner;
  readonly predecessorOwner: InstalledDraftOwner | null;
  readonly retirementMode: "at-commit" | "already-retired";
  readonly expectedEpoch: number;
  readonly routeSignal: AbortSignal | undefined;
  readonly attemptSignal: AbortSignal | undefined;
  readonly isRouteCurrent: () => boolean;
  readonly onCommitted?: () => void;
  readonly allowOfflineDuringInit: boolean;
}): Promise<HostInstallationOutcome> {
  const {
    set,
    config,
    provisional,
    predecessorOwner,
    retirementMode,
    expectedEpoch,
    routeSignal,
    attemptSignal,
    isRouteCurrent,
    onCommitted,
    allowOfflineDuringInit,
  } = input;

  const adapter = new DraftPodHostAdapter();
  const attemptController = new AbortController();
  const bufferedEvents: DraftPodHostEvent[] = [];
  const stopBuffering = adapter.onEvent((event) => {
    bufferedEvents.push(event);
  });
  const startLifecycleGeneration = lifecycleGeneration;
  const turnToken = Symbol("host-installation");
  let phase: "preparing" | "publication-attempted" | "published" | "committed" | "compensating" = "preparing";
  const commitState: {
    committed: boolean;
    ended: boolean;
    owner: InstalledDraftOwner | null;
    publication: DraftPodHostPublication | null;
  } = {
    committed: false,
    ended: false,
    owner: null,
    publication: null,
  };
  // Set by the adapter's point of no return: from then on the attempt will
  // commit, so a trigger that would tear the provisional host down is recorded
  // and applied to the owner this installation installs instead.
  let committing = false;
  let abandonDeferred = false;
  let initialPublication = true;
  let expectedLocator: string | null = null;
  let expectedPredecessor: ActiveDraftPodMeta | null = null;
  let abandoned = false;

  const stopAbandonListeners = () => {
    attemptSignal?.removeEventListener("abort", abandonProvisional);
    provisional.controller.signal.removeEventListener("abort", abandonProvisional);
    routeSignal?.removeEventListener("abort", abandonProvisional);
  };
  const abandonProvisional = () => {
    if (abandoned || commitState.committed) return;
    if (committing) {
      abandonDeferred = true;
      return;
    }
    abandoned = true;
    stopAbandonListeners();
    stopBuffering();
    attemptController.abort();
    retainDraftSessionTeardown(config.persistenceId ?? null, disposeHostAdapter(adapter, true));
  };
  attemptSignal?.addEventListener("abort", abandonProvisional, { once: true });
  provisional.controller.signal.addEventListener("abort", abandonProvisional, { once: true });
  routeSignal?.addEventListener("abort", abandonProvisional, { once: true });

  const startingHandle = retirementMode === "already-retired"
    ? {
        epoch: expectedEpoch,
        generation: startLifecycleGeneration,
        dispose: (preserveRecovery: boolean) => disposeHostAdapter(adapter, preserveRecovery),
      }
    : null;
  if (startingHandle) startingHostSettlement = startingHandle;
  const clearStartingHandle = () => {
    if (startingHandle && startingHostSettlement === startingHandle) {
      startingHostSettlement = null;
    }
  };

  if (attemptSignal?.aborted || routeSignal?.aborted) {
    clearStartingHandle();
    abandonProvisional();
    return { status: "aborted" };
  }
  if (!isCurrentProvisional(provisional)) {
    clearStartingHandle();
    abandonProvisional();
    return { status: "superseded" };
  }

  // False once a successor, a leave or a reset has taken the session over;
  // the signals' own ends do not move it.
  const isSuccessionCurrent = () =>
    startLifecycleGeneration === lifecycleGeneration
    && expectedEpoch === draftAdapterEpoch
    && installedDraftOwner === predecessorOwner
    && isCurrentProvisional(provisional);

  const isStoreLifetimeCurrent = () =>
    isSuccessionCurrent()
    && !attemptSignal?.aborted
    && !routeSignal?.aborted
    && !attemptController.signal.aborted;

  const isPreparingCurrent = () =>
    isStoreLifetimeCurrent()
    && isRouteCurrent()
    && (allowOfflineDuringInit || !getEffectiveOffline());

  const isPublishedCurrent = (locator: DraftHostLocatorPublication | null) => {
    const ok = isStoreLifetimeCurrent()
      && (allowOfflineDuringInit || !getEffectiveOffline())
      && (locator === null || captureDraftHostLocator() === locator.next);
    if (ok) phase = "published";
    return ok;
  };

  const enter = async (): Promise<() => void> => {
    const previousTurn = hostInstallationSettlement;
    let releaseSettlement!: () => void;
    const currentTurn = new Promise<void>((resolve) => {
      releaseSettlement = resolve;
    });
    activeHostInstallations += 1;
    hostInstallationSettlement = previousTurn.then(() => currentTurn, () => currentTurn);

    let released = false;
    const releaseTurn = () => {
      if (released) return;
      released = true;
      try {
        if (hostInstallationToken === turnToken) {
          hostInstallationToken = null;
        }
        if (
          predecessorOwner !== null
          && installedDraftOwner === predecessorOwner
          && startLifecycleGeneration === lifecycleGeneration
          && phase !== "compensating"
          && !isCurrentOwnerBlocked()
        ) {
          set({ pickInteractionLocked: exclusivePickToken !== null });
        }
      } finally {
        activeHostInstallations -= 1;
        releaseSettlement();
      }
    };

    try {
      await previousTurn;
      if (!isPreparingCurrent()) {
        throw new Error("Draft host installation superseded before turn");
      }
      hostInstallationToken = turnToken;
      if (
        predecessorOwner !== null
        && installedDraftOwner === predecessorOwner
        && startLifecycleGeneration === lifecycleGeneration
      ) {
        set({ pickInteractionLocked: true });
      }
      if (predecessorOwner?.role === "host") {
        while (hostPicks.size > 0 || hostWorkspaceWrites.size > 0) {
          await Promise.allSettled([...hostPicks, ...hostWorkspaceWrites]);
        }
      }
      if (!isPreparingCurrent()) {
        throw new Error("Draft host installation superseded during drain");
      }
      expectedLocator = captureDraftHostLocator();
      // The publication records the last committed pod a reader finds behind
      // the locator it replaces, so an interruption before its record lands
      // still leads readers there.
      if (config.persistenceId && expectedLocator !== null) {
        expectedPredecessor = await resolveDraftHostLocatorPredecessor(expectedLocator, loadDraftHostSession);
        if (!isPreparingCurrent()) {
          throw new Error("Draft host installation superseded during drain");
        }
      }
      return releaseTurn;
    } catch (error) {
      releaseTurn();
      throw error;
    }
  };

  const prepare = (publication: DraftPodHostPublication) => {
    const preparedView = publication.view
      ? prepareEventViewPublication({
          view: publication.view,
          acceptedDeckOwner: publication.acceptedDeckOwner,
          baseState: null,
          restoredState: publication.workspaceState ? cloneWorkspace(publication.workspaceState) : null,
          currentDeckRevision: null,
          seatIndex: 0,
          isNative: false,
          consumePendingNamesOnly: false,
        })
      : null;

    const locator = config.persistenceId
      ? prepareDraftHostLocator(expectedLocator, {
          id: config.persistenceId,
          roomCode: publication.roomCode,
          kind: config.kind,
          podSize: config.podSize,
          hostDisplayName: config.hostDisplayName,
          tournamentFormat: config.tournamentFormat,
          podPolicy: config.podPolicy,
          phase: publication.view ? activePhaseForDraftView(publication.view) ?? "lobby" : "lobby",
          pickCount: publication.view?.pool.length ?? 0,
          updatedAt: Date.now(),
        }, expectedPredecessor, config.recovery ? "recovery" : "start")
      : null;

    phase = "publication-attempted";

    const commit = (): (() => void) => {
      // Read before anything below changes the store: a trigger that arrived
      // between the point of no return and this handover ends the owner that
      // is installed here. A later attempt abort does not, and the route
      // signal alone ends the installed owner from then on.
      const endedInGap = committing && (abandonDeferred || !isStoreLifetimeCurrent());
      const supplantedInGap = endedInGap && !isSuccessionCurrent();
      clearStartingHandle();
      stopAbandonListeners();
      stopBuffering();
      settleProvisional(provisional);
      commitState.committed = true;
      phase = "committed";
      commitState.publication = publication;

      if (supplantedInGap) {
        // A successor's start, a leave or a reset owns the session now, and
        // the successor retires whatever is installed. Installing and ending
        // an owner here would move the generation and epoch that successor
        // waits on and read to it as a reset, so the committed host is only
        // torn down, as an abandoned attempt's is, and nothing is installed.
        commitState.ended = true;
        retainDraftSessionTeardown(config.persistenceId ?? null, disposeHostAdapter(adapter, true));
        return () => {};
      }

      let replacedController: AbortController | null = null;
      let detached: InstalledDraftOwner | null = null;
      if (retirementMode === "at-commit") {
        replacedController = advanceDraftAdapterEpoch("replaced", { abortMode: "deferred" }).replacedController;
        detached = detachInstalledDraftOwner("session", { releaseMode: "deferred" });
      }

      const onHostEvent = (event: DraftPodHostEvent) => {
        if (initialPublication && commitState.publication) {
          if (event.type === "statusChanged" && event.status === commitState.publication.status) {
            return;
          }
          if (event.type === "workspaceRestored" && commitState.publication.view !== null) {
            return;
          }
          if (event.type === "viewUpdated" && event.view === commitState.publication.view) {
            return;
          }
          handleHostEvent(event, set, false);
          return;
        }
        handleHostEvent(event, set, true);
      };

      const owner = installDraftOwner(
        set,
        { role: "host", adapter, persistenceId: config.persistenceId ?? null },
        routeSignal,
        { publishMode: "deferred", onHostEvent },
      );
      commitState.owner = owner;
      if (endedInGap) {
        commitState.ended = true;
        endInstalledDraftOwner(set, owner);
      }

      if (!endedInGap && preparedView?.accepted && publication.acceptedDeckOwner) {
        installedDeckRevision = publication.acceptedDeckOwner;
      }

      const notify = () => {
        if (detached) {
          const detachedOwner = detached;
          queueMicrotask(() => {
            const teardown = disposeDetachedOwner(detachedOwner, true);
            retainDraftSessionTeardown(detachedPersistenceId(detachedOwner), teardown);
          });
        }
        try {
          releaseDetachedOwnerEffects(detached, "session");
        } catch (observerError) {
          console.warn("[multiplayerDraftStore] detached owner effect release failed:", observerError);
        }
        try {
          replacedController?.abort();
        } catch (observerError) {
          console.warn("[multiplayerDraftStore] replaced controller abort failed:", observerError);
        }
        // An owner ended in the gap publishes nothing: the store already holds
        // the reset state.
        if (commitState.ended) return;
        try {
          onCommitted?.();
        } catch (observerError) {
          console.warn("[multiplayerDraftStore] host recovery onCommitted failed:", observerError);
        }

        replaceDraftSession(set, {
          role: "host",
          transport: "p2p",
          phase: preparedView
            ? preparedView.patch.phase
            : (publication.status === "idle" ? "connecting" : hostStatusToPhase(publication.status)),
          hostPersistenceId: config.persistenceId ?? null,
          roomCode: publication.roomCode || null,
          seatIndex: 0,
          interactionGeneration: nextInteractionGeneration(),
          ...(preparedView && publication.view
            ? {
                ...preparedView.patch,
                ...workspaceFacades(preparedView.workspace, publication.view),
                view: publication.view,
                nativeReadings: nativeDraftReadingsOf(publication.view),
                workspaceState: preparedView.workspace,
              }
            : {}),
        });

        if (preparedView?.accepted && lifecycleGeneration === owner.lifetime.generation) {
          saveAcceptedSubmission(preparedView.accepted);
        }
        if (
          preparedView?.publish
          && installedDraftOwner === owner
          && lifecycleGeneration === owner.lifetime.generation
        ) {
          void publishWorkspace(preparedView.workspace);
        }
        for (const event of bufferedEvents) {
          if (event.type === "statusChanged") continue;
          if (event.type === "roomCreated" && event.roomCode === publication.roomCode) continue;
          if (installedDraftOwner === owner && lifecycleGeneration === owner.lifetime.generation) {
            handleHostEvent(event, set, false);
          }
        }
      };

      return notify;
    };

    return { locator, commit };
  };

  const block = (error: unknown) => {
    phase = "compensating";
    if (installedDraftOwner === predecessorOwner && startLifecycleGeneration === lifecycleGeneration) {
      blockedHostInstallation = { ownerGeneration: predecessorOwner?.lifetime.generation ?? null };
      const message = error instanceof Error ? error.message : String(error);
      set({ error: message, pickInteractionLocked: true });
    }
  };

  const predecessor = predecessorOwner?.role === "host" ? predecessorOwner.adapter : null;
  const installation: DraftPodHostInstallation = {
    predecessor,
    enter,
    isPreparingCurrent,
    prepare,
    isPublishedCurrent,
    beginCommit: () => {
      committing = true;
    },
    block,
  };

  try {
    await adapter.initialize(
      {
        ...config,
        signal: lifecycleSignal(attemptController),
      },
      installation,
    );
  } catch (error) {
    clearStartingHandle();
    stopAbandonListeners();
    stopBuffering();
    // A failure after the point of no return: the attempt did not commit, so
    // a trigger that arrived meanwhile applies to the provisional host now.
    committing = false;
    if (abandonDeferred) abandonProvisional();
    if (!commitState.committed) {
      await disposeHostAdapter(adapter, true);
      const errorMessage = error instanceof Error ? error.message : String(error);
      if (error instanceof Draft27IncompatibilityError) {
        return { status: "incompatible", errorMessage };
      }
      if (error instanceof UnreadableSavedDraftError) {
        return { status: "unreadable", errorMessage };
      }
      if (attemptSignal?.aborted || routeSignal?.aborted) {
        return { status: "aborted" };
      }
      if (!isStoreLifetimeCurrent() || !isRouteCurrent()) {
        return { status: "superseded" };
      }
      if (!allowOfflineDuringInit && getEffectiveOffline()) {
        return { status: "offline" };
      }
      return { status: "failed", errorMessage };
    }
  } finally {
    clearStartingHandle();
    initialPublication = false;
    stopAbandonListeners();
    stopBuffering();
  }

  if (!commitState.committed || !commitState.owner) {
    await disposeHostAdapter(adapter, true);
    if (attemptSignal?.aborted || routeSignal?.aborted) return { status: "aborted" };
    if (!isStoreLifetimeCurrent() || !isRouteCurrent()) return { status: "superseded" };
    if (!allowOfflineDuringInit && getEffectiveOffline()) return { status: "offline" };
    return { status: "failed", errorMessage: "Draft host installation did not commit" };
  }

  if (
    installedDraftOwner === commitState.owner
    && lifecycleGeneration === commitState.owner.lifetime.generation
  ) {
    return { status: "installed" };
  }
  if (commitState.ended && (attemptSignal?.aborted || routeSignal?.aborted)) return { status: "aborted" };
  return { status: "superseded" };
}

/**
 * Start Match hands a native owner to its installed match: the route that
 * installed it no longer ends it, so leaving the pod page for the game keeps
 * the seat. Its own leave, a later replacement or a failed restore still ends
 * it. It writes no state and contains no await.
 */
function handNativeOwnerToMatch(owner: InstalledNativeOwner): void {
  const { route } = owner.lifetime;
  if (route === null) return;
  route.signal.removeEventListener("abort", route.listener);
  owner.lifetime.route = null;
}

/**
 * What a native resume's step inside the recovery-pointer transaction did:
 * acted on nothing because the attempt ended or went offline while it
 * waited, failed to write, was refused by another writer's pointer, or
 * published and handed off to `owner`.
 */
type NativeResumeStep =
  | { readonly kind: "superseded" }
  | { readonly kind: "offline" }
  | { readonly kind: "writeFailed" }
  | { readonly kind: "refused"; readonly settled: Promise<void> }
  | {
    readonly kind: "published";
    readonly settled: Promise<void>;
    readonly owner: InstalledDraftOwner;
    readonly epoch: number;
  };

/** What a native create or join asks the server for. */
type NativeDraftStart =
  | { readonly kind: "create"; readonly endpoint: string; readonly settings: CreateDraftSettings }
  | {
    readonly kind: "join";
    readonly endpoint: string;
    readonly draftCode: string;
    readonly displayName: string;
    readonly password?: string;
  };

/**
 * A native create or join, retire-first as `joinDraft`: it retires the
 * installed owner, installs the native one, and publishes the seat's pointer
 * only after the seat's private record commits and while it is still the
 * installed owner.
 */
async function openNativeOwner(
  set: SetFn,
  get: () => MultiplayerDraftState,
  start: NativeDraftStart,
  signal: AbortSignal | undefined,
): Promise<DraftSessionOpenOutcome> {
  // A call already cancelled, or a refused endpoint, registers, retires, builds and writes nothing.
  if (signal?.aborted) return { status: "superseded" };
  const endpoint = canonicalNativeDraftEndpoint(start.endpoint);
  if (endpoint === null) return { status: "failed", error: null };
  if (getEffectiveOffline()) {
    set({ error: DRAFT_OFFLINE_ERROR });
    return { status: "failed", error: DRAFT_OFFLINE_ERROR };
  }
  // Its first action retires the installed owner, so it ends every other
  // pending attempt as it registers.
  const provisional = beginProvisionalOwner();
  const epoch = advanceDraftAdapterEpoch("replaced");
  // A reset ends the lifecycle this start waits in, and supersedes no attempt.
  const waitingGeneration = lifecycleGeneration;
  try {
    while (activeHostInstallations > 0) {
      await hostInstallationSettlement;
      if (
        epoch !== draftAdapterEpoch
        || waitingGeneration !== lifecycleGeneration
        || !isCurrentProvisional(provisional)
        || signal?.aborted
      ) {
        clearAbandonedPresentation(set, epoch, waitingGeneration);
        return { status: "superseded" };
      }
      if (getEffectiveOffline()) {
        if (!clearAbandonedPresentation(set, epoch, waitingGeneration, { error: DRAFT_OFFLINE_ERROR })) {
          set({ error: DRAFT_OFFLINE_ERROR });
        }
        return { status: "failed", error: DRAFT_OFFLINE_ERROR };
      }
    }
    const previous = detachInstalledDraftOwner();
    const previousTeardown = disposeDetachedOwner(previous, true);
    retainDraftSessionTeardown(detachedPersistenceId(previous), previousTeardown);
    if (previous) await previousTeardown;
  } finally {
    settleProvisional(provisional);
  }
  // A successor, a leave or a reset owns the session published now or next.
  if (epoch !== draftAdapterEpoch || waitingGeneration !== lifecycleGeneration) return { status: "superseded" };
  if (!isCurrentProvisional(provisional) || signal?.aborted) {
    // A recovery, a leave or its route ended this start after it retired its
    // predecessor: no owner is installed, so that session must not stay published.
    replaceDraftSession(set, {});
    return { status: "superseded" };
  }
  if (getEffectiveOffline()) {
    replaceDraftSession(set, { error: DRAFT_OFFLINE_ERROR });
    return { status: "failed", error: DRAFT_OFFLINE_ERROR };
  }

  const participant: DraftRole = start.kind === "create" ? "host" : "guest";
  const adapter = new ServerDraftAdapter(endpoint);
  const owner = installDraftOwner(set, { role: "native", adapter, participant, capability: null }, signal);
  // A reset ends the owner's lifecycle without detaching it.
  const isCurrentOwner = () => installedDraftOwner === owner
    && epoch === draftAdapterEpoch
    && owner.lifetime.generation === lifecycleGeneration;
  let written: NativeDraftCapabilityHold | null = null;
  try {
    if (start.kind === "create") {
      // The owner predicate fences the adapter's pre-attachment preparation: a
      // reset or successor during it means no socket is ever opened.
      await adapter.createDraft(start.settings, isCurrentOwner);
    } else {
      // A join's admitted view arrives only as its result. One delivered
      // together with its socket's close is not installed: the connection-lost
      // screen stands, and the capability saved below lets a resume reattach.
      // The owner predicate fences the join's preparation as it does a create's.
      const view = await adapter.joinDraft(start.draftCode, start.displayName, start.password, isCurrentOwner);
      if (isCurrentOwner() && !nativeDraftAttachmentEnded(view)) installEventView(view);
    }
    if (!isCurrentOwner()) {
      void disposeNativeAdapter(adapter);
      return { status: "superseded" };
    }
    const credential = adapter.credential;
    if (!credential) throw new Error(DRAFT_RECOVERY_CONNECTION_ERROR);
    set({ draftCode: credential.draftCode, seatIndex: credential.seatIndex });
    const hold: NativeDraftCapabilityHold = {
      capabilityId: crypto.randomUUID(),
      endpoint,
      draftCode: credential.draftCode,
      playerToken: credential.playerToken,
    };
    written = hold;
    let pointer: ActiveNativeDraftPointer;
    try {
      pointer = await saveNativeDraftCapability({
        capabilityId: hold.capabilityId,
        endpoint,
        draftCode: credential.draftCode,
        playerToken: credential.playerToken,
        seatIndex: credential.seatIndex,
        participant,
      });
    } catch {
      throw new Error(DRAFT_RECOVERY_SAVE_ERROR);
    }
    if (!isCurrentOwner()) {
      // Ended while its private record was being written: that record is
      // nobody's now, and no pointer leads to it.
      await clearNativeDraftCapability(hold);
      void disposeNativeAdapter(adapter);
      return { status: "superseded" };
    }
    if (owner.role === "native") owner.capability = hold;
    // Publishing over a predecessor's native pointer removes the record it
    // named. The publication waits for the recovery-pointer transaction, so its
    // first act is to recheck that this owner is still installed.
    let published: Promise<void> | null;
    try {
      const transaction = await withActiveDraftPointer((txn) => isCurrentOwner() ? txn.publishNative(pointer) : null);
      // A step whose result could not be recorded has written the
      // predecessor's pointer back: it fails like one that could not run.
      if (transaction.status !== "committed") throw new Error(DRAFT_RECOVERY_SAVE_ERROR);
      published = transaction.value;
    } catch {
      throw new Error(DRAFT_RECOVERY_SAVE_ERROR);
    }
    if (published === null) {
      // Ended while it waited for the transaction: its record is nobody's
      // now, and no pointer leads to it.
      await clearNativeDraftCapability(hold);
      void disposeNativeAdapter(adapter);
      return { status: "superseded" };
    }
    await published;
    // A successor may have started while that removal was pending.
    if (!isCurrentOwner()) return { status: "superseded" };
    return { status: "opened" };
  } catch (error) {
    if (!isCurrentOwner()) {
      void disposeNativeAdapter(adapter);
      if (written) await clearNativeDraftCapability(written);
      return { status: "superseded" };
    }
    // Its own failure is not a successor: nothing advances the epoch, so a
    // leave still waiting keeps waiting.
    const { guestRecoveryFailure } = get();
    detachInstalledDraftOwner();
    void disposeNativeAdapter(adapter);
    if (written) await clearNativeDraftCapability(written);
    if (epoch !== draftAdapterEpoch || owner.lifetime.generation !== lifecycleGeneration) {
      return { status: "superseded" };
    }
    const message = getEffectiveOffline()
      ? DRAFT_OFFLINE_ERROR
      : error instanceof Error ? error.message : String(error);
    replaceDraftSession(set, { error: message, guestRecoveryFailure });
    return error instanceof Draft27IncompatibilityError
      ? { status: "failed", error: message, code: error.code }
      : { status: "failed", error: message };
  }
}

/**
 * Single authority for how long a pod error lives.
 *
 * An error belongs to the phase it was raised in; a *change* of phase retires
 * it. Wrapping the store's setter — rather than writing `error: null` into each
 * success arm — gives one rule for both roles: guests write `phase` from many
 * arms of `handleGuestEvent` and cleared it at none, while the host had a
 * single ad-hoc supersession on `pairingsGenerated`.
 *
 * Two properties are load-bearing and neither is incidental:
 *
 * - It fires only when `phase` actually *changes*. `viewUpdated` writes `phase`
 *   on every broadcast — a pick, a seat connecting, a seat dropping — so clearing
 *   on the mere presence of the key would erase an error the user has not read.
 *   That form was considered and rejected when this banner was introduced.
 * - The incoming payload wins. `kicked` and `hostLeft` write `phase` and `error`
 *   in one `set()`; spreading the payload last preserves the reason they carry.
 *
 * Not covered, deliberately: a retry that does not change phase — `startMatch`
 * fails and succeeds while `phase` is already `matchInProgress`. Dismissal
 * (`clearError`) remains the clearing path for that case.
 *
 * The Bo3 intergame window is no longer a phase at all — it is derived by
 * `draftPodScreen` from (`phase`, `sideboardPrompt`), and the three enter sites
 * (`handleBetweenGamesPrompt` and the two `bo3SideboardPrompt` arms) write no
 * `phase`. Three consequences for this rule, all intended:
 *
 * - Entering the window is not a transition, so an unread error survives it.
 * - Neither is any `viewUpdated`/`statusChanged`/`draftStarted` broadcast
 *   *during* the window: the phase is already `matchInProgress`, so a seat
 *   dropping mid-window no longer retires the banner. That narrowing was this
 *   block's own complaint and is now gone.
 * - Nor is the Bo3 game *boundary*: `bo3GameStarted` and the two `bo3GameStart`
 *   arms write `phase: "matchInProgress"` into a state whose phase is already
 *   `matchInProgress`, so the equal-phase short-circuit below returns `next`
 *   unchanged. An error raised earlier in the match therefore rides into game 2
 *   until the pod phase actually moves. This is a deliberate delta, not a bug;
 *   `clearError` remains the user's dismissal path.
 *
 * Scope: this wraps the *initializer's* setter, so it covers every write made
 * inside this module. It is not zustand middleware and does not rebind
 * `api.setState`, so `useMultiplayerDraftStore.setState(…)` bypasses the rule.
 * That is fine today — production has no such call site (only tests do) — but a
 * future production write through `setState` would not be phase-scoped.
 */
function clearErrorOnPhaseChange(set: SetFn): SetFn {
  return (partial) =>
    set((state) => {
      const next = typeof partial === "function" ? partial(state) : partial;
      return next.phase === undefined || next.phase === state.phase
        ? next
        : { error: null, ...next };
    });
}

/** Applies phase transition effects to the store's initializer setter.
 *
 * Borrows the `create<T>()(middleware(initializer))` *shape* from `gameStore`,
 * but it is not zustand middleware: it wraps only the initializer's `set`, so
 * external `useMultiplayerDraftStore.setState(…)` calls bypass these effects.
 * No production code does that (tests do); see `clearErrorOnPhaseChange`. */
function withDraftPhaseTransitions(
  initializer: (
    set: SetFn,
    get: () => MultiplayerDraftState & MultiplayerDraftActions,
  ) => MultiplayerDraftState & MultiplayerDraftActions,
): StateCreator<MultiplayerDraftState & MultiplayerDraftActions> {
  return (set, get) => initializer(clearErrorOnPhaseChange(set), get);
}

// ── Store ──────────────────────────────────────────────────────────────

export const useMultiplayerDraftStore = create<
  MultiplayerDraftState & MultiplayerDraftActions
>()(withDraftPhaseTransitions((set, get) => ({
  ...initialState,

  clearError: () => set({ error: null }),

  resumeHostedDraft: async (attempt) => {
    if (!attempt.isCurrent()) return "superseded";
    if (attempt.config.signal?.aborted) return "aborted";
    if (getEffectiveOffline()) return "offline";

    // Provisional from here: a leave or a later attempt supersedes it. It
    // supersedes other attempts only once it begins to act, below.
    const provisionalOwner = registerProvisionalOwner();
    const generation = resetCount;
    const isCurrentRecovery = () => attempt.isCurrent() && isCurrentProvisional(provisionalOwner)
      && generation === resetCount;
    try {
      // The check runs before anything is detached, so a typed refusal, or a
      // check that cannot answer, leaves an installed owner untouched.
      let preflight: Awaited<ReturnType<typeof preflightDraftPodHostRecovery>>;
      try {
        preflight = await preflightDraftPodHostRecovery(attempt.config.recovery);
      } catch {
        if (!isCurrentRecovery()) return "superseded";
        if (attempt.config.signal?.aborted) return "aborted";
        return "initializationFailure";
      }
      switch (preflight.type) {
        case "admitted":
          break;
        case "incompatible":
          return "incompatible";
        case "unreadable":
          return "unreadable";
        default:
          return assertNever(preflight);
      }
      if (!isCurrentRecovery()) return "superseded";
      if (attempt.config.signal?.aborted) return "aborted";

      // Exact persistence identity, rather than room-code coincidence, is the
      // only already-resumed owner. A same-code replacement still runs through
      // the captured lifecycle protocol.
      const installed = installedDraftOwner;
      if (installed?.role === "host" && installed.persistenceId === attempt.config.persistenceId) {
        return currentOwnerResumeOutcome();
      }

      // The recovery begins to act here: it allocates the host that will
      // replace the installed owner, so other pending attempts end.
      supersedeOtherProvisionalOwners(provisionalOwner);

      // A retained teardown belongs to an earlier, already-detached owner or an
      // abandoned attempt of this exact persistence source. Waiting for it does
      // not touch live A; it only prevents B from racing that peer's release.
      await claimDraftSessionOwner(attempt.config.persistenceId);
      if (attempt.config.signal?.aborted) return "aborted";
      if (!isCurrentRecovery()) return "superseded";
      if (getEffectiveOffline()) return "offline";

      const predecessorOwner = installedDraftOwner;
      if (predecessorOwner?.role === "host" && predecessorOwner.persistenceId === attempt.config.persistenceId) {
        return currentOwnerResumeOutcome();
      }
      // Its page was left, but its host still tries to delete the record.
      if (attempt.config.persistenceId && retriedEnds.has(attempt.config.persistenceId)) return "ending";

      const outcome = await installP2PHostThroughTransaction({
        set,
        config: {
          ...attempt.config,
          recovery: attempt.config.recovery
            ? { ...attempt.config.recovery, isCurrent: isCurrentRecovery }
            : undefined,
        },
        provisional: provisionalOwner,
        predecessorOwner,
        retirementMode: "at-commit",
        expectedEpoch: draftAdapterEpoch,
        routeSignal: attempt.routeSignal,
        attemptSignal: attempt.config.signal,
        isRouteCurrent: () => attempt.isCurrent(),
        onCommitted: attempt.onCommitted,
        allowOfflineDuringInit: false,
      });

      switch (outcome.status) {
        case "installed":
          return "resumed";
        case "incompatible":
          return "incompatible";
        case "unreadable":
          return "unreadable";
        case "aborted":
          return "aborted";
        case "superseded":
          return "superseded";
        case "offline":
          return "offline";
        case "failed":
          return "initializationFailure";
        default:
          return assertNever(outcome);
      }
    } finally {
      settleProvisional(provisionalOwner);
    }
  },

  hostDraft: async (config) => {
    // A call already cancelled retires and writes nothing.
    if (config.signal?.aborted) return { status: "superseded" };
    if (getEffectiveOffline()) {
      set({ error: DRAFT_OFFLINE_ERROR });
      return { status: "failed", error: DRAFT_OFFLINE_ERROR };
    }
    // Its first action retires the installed owner, so it ends every other
    // pending attempt as it registers.
    const provisional = beginProvisionalOwner();
    const epoch = advanceDraftAdapterEpoch("replaced");
    // A reset ends the lifecycle this start waits in, and supersedes no attempt.
    const waitingGeneration = lifecycleGeneration;
    try {
      while (activeHostInstallations > 0) {
        await hostInstallationSettlement;
        if (
          epoch !== draftAdapterEpoch
          || waitingGeneration !== lifecycleGeneration
          || !isCurrentProvisional(provisional)
          || config.signal?.aborted
        ) {
          clearAbandonedPresentation(set, epoch, waitingGeneration);
          return { status: "superseded" };
        }
        if (getEffectiveOffline()) {
          if (!clearAbandonedPresentation(set, epoch, waitingGeneration, { error: DRAFT_OFFLINE_ERROR })) {
            set({ error: DRAFT_OFFLINE_ERROR });
          }
          return { status: "failed", error: DRAFT_OFFLINE_ERROR };
        }
      }

      const previous = detachInstalledDraftOwner();
      const previousTeardown = disposeDetachedOwner(previous, true);
      retainDraftSessionTeardown(detachedPersistenceId(previous), previousTeardown);
      if (previous) await previousTeardown;
      if (config.persistenceId) await claimDraftSessionOwner(config.persistenceId);

      // A successor, a leave or a reset owns the session published now or next.
      if (epoch !== draftAdapterEpoch || waitingGeneration !== lifecycleGeneration) {
        return { status: "superseded" };
      }
      if (!isCurrentProvisional(provisional) || config.signal?.aborted) {
        // A recovery, a leave or its route ended this start after it retired
        // its predecessor, so no owner is installed and that session must not
        // stay published.
        replaceDraftSession(set, {});
        return { status: "superseded" };
      }
      if (getEffectiveOffline()) {
        // Replacement teardown was authorized before connectivity changed. This
        // epoch now owns the detached lifecycle, so it must not leave the prior
        // role/phase live after declining to construct its successor.
        replaceDraftSession(set, { error: DRAFT_OFFLINE_ERROR });
        return { status: "failed", error: DRAFT_OFFLINE_ERROR };
      }

      replaceDraftSession(set, {
        role: "host",
        transport: "p2p",
        phase: "connecting",
        hostPersistenceId: config.persistenceId ?? null,
        seatIndex: 0,
        interactionGeneration: nextInteractionGeneration(),
      });

      const outcome = await installP2PHostThroughTransaction({
        set,
        config,
        provisional,
        predecessorOwner: null,
        retirementMode: "already-retired",
        expectedEpoch: epoch,
        routeSignal: config.signal,
        attemptSignal: config.signal,
        isRouteCurrent: () => true,
        allowOfflineDuringInit: true,
      });

      if (outcome.status === "installed") {
        return { status: "opened" };
      }
      if (epoch !== draftAdapterEpoch || waitingGeneration !== lifecycleGeneration) {
        return { status: "superseded" };
      }
      if (outcome.status === "superseded" || outcome.status === "aborted") {
        replaceDraftSession(set, {});
        return { status: "superseded" };
      }
      if (outcome.status === "offline" || getEffectiveOffline()) {
        replaceDraftSession(set, { error: DRAFT_OFFLINE_ERROR });
        return { status: "failed", error: DRAFT_OFFLINE_ERROR };
      }
      set({
        role: "host",
        transport: "p2p",
        phase: "error",
        error: outcome.errorMessage,
        pickInteractionLocked: isCurrentOwnerBlocked(),
      });
      return { status: "failed", error: get().error };
    } finally {
      settleProvisional(provisional);
    }
  },

  joinDraft: async (config, { failureReport = "store", standsOn = null, ownerSignal = config.signal } = {}) => {
    // A call already cancelled retires and writes nothing.
    if (config.signal?.aborted) return { status: "superseded" };
    if (getEffectiveOffline()) {
      if (failureReport === "store") set({ error: DRAFT_OFFLINE_ERROR });
      return { status: "failed", error: DRAFT_OFFLINE_ERROR };
    }
    // Only while this attempt owns the pod session: the state it clears is then
    // its own.
    const ownFailure = (): DraftSessionOpenOutcome => {
      const { error, guestRecoveryFailure } = get();
      if (failureReport === "caller") set(initialState);
      // A compatibility refusal's code survives the reset, so a caller can
      // show the translated message rather than the English error.
      return guestRecoveryFailure?.kind === "incompatible" && guestRecoveryFailure.code !== undefined
        ? { status: "failed", error, code: guestRecoveryFailure.code }
        : { status: "failed", error };
    };
    // Every caller's join, a guest resume's included, retires the installed
    // owner first, so it ends every other pending attempt as it registers.
    const provisional = beginProvisionalOwner();
    const epoch = advanceDraftAdapterEpoch("replaced");
    // See hostDraft: a reset ends the lifecycle this join waits in.
    const waitingGeneration = lifecycleGeneration;
    try {
      while (activeHostInstallations > 0) {
        await hostInstallationSettlement;
        if (
          epoch !== draftAdapterEpoch
          || waitingGeneration !== lifecycleGeneration
          || !isCurrentProvisional(provisional)
          || config.signal?.aborted
        ) {
          clearAbandonedPresentation(set, epoch, waitingGeneration);
          return { status: "superseded" };
        }
        if (getEffectiveOffline()) {
          const patch = failureReport === "store" ? { error: DRAFT_OFFLINE_ERROR } : {};
          if (!clearAbandonedPresentation(set, epoch, waitingGeneration, patch) && failureReport === "store") set(patch);
          return { status: "failed", error: DRAFT_OFFLINE_ERROR };
        }
      }
      const previous = detachInstalledDraftOwner();
      const previousTeardown = disposeDetachedOwner(previous, true);
      retainDraftSessionTeardown(detachedPersistenceId(previous), previousTeardown);
      if (previous) await previousTeardown;
    } finally {
      settleProvisional(provisional);
    }
    if (epoch !== draftAdapterEpoch || waitingGeneration !== lifecycleGeneration) return { status: "superseded" };
    if (!isCurrentProvisional(provisional)) {
      // See hostDraft: a recovery superseded this join after it retired its predecessor.
      replaceDraftSession(set, {});
      return { status: "superseded" };
    }
    if (config.signal?.aborted) {
      // No newer call has started, so the session this call ended must not stay published.
      replaceDraftSession(set, {});
      return { status: "superseded" };
    }
    if (getEffectiveOffline()) {
      // See hostDraft: this current replacement owns the already-detached
      // lifecycle and must publish an idle offline state rather than a phantom
      // connecting/lobby owner with no adapter.
      replaceDraftSession(set, { error: DRAFT_OFFLINE_ERROR });
      return ownFailure();
    }

    const adapter = new DraftPodGuestAdapter();
    const owner = installDraftOwner(set, { role: "guest", adapter, standsOn }, ownerSignal);
    const { controller, generation } = owner.lifetime;
    const isCurrentOwner = () => installedDraftOwner === owner
      && epoch === draftAdapterEpoch
      && generation === lifecycleGeneration;

    const abortInitialization = () => controller.abort(config.signal?.reason);
    const attemptSignal = config.signal !== ownerSignal ? config.signal : undefined;
    attemptSignal?.addEventListener("abort", abortInitialization, { once: true });
    if (attemptSignal?.aborted) abortInitialization();
    let initialized = false;
    try {
      await adapter.initialize({ ...config, signal: lifecycleSignal(controller) });
      initialized = true;
      if (isCurrentOwner()) return { status: "opened" };
    } catch {
      // See hostDraft: only the current owner is allowed to project errors.
    } finally {
      attemptSignal?.removeEventListener("abort", abortInitialization);
      if (installedDraftOwner !== owner) {
        owner.lifetime.route?.signal.removeEventListener("abort", owner.lifetime.route.listener);
        await disposeGuestAdapter(adapter);
      } else if (!initialized || adapter.status === "error"
        || (generation !== lifecycleGeneration && !closingOwners.has(owner))) {
        // A seat without a connection never stays installed, also while a start
        // waits to replace it. A connected seat stays for that start to retire,
        // or to go on when the start gives up. After a reset nothing shows the
        // seat, so it stays only while an unfinished Leave needs its connection.
        detachInstalledDraftOwner();
        await disposeGuestAdapter(adapter);
        if (epoch === draftAdapterEpoch && generation === lifecycleGeneration && getEffectiveOffline()) {
          replaceDraftSession(set, { error: DRAFT_OFFLINE_ERROR });
        }
      }
    }
    if (terminalPresentation?.ownerLifetime === controller.signal) {
      const result = ownFailure();
      if (failureReport === "caller") clearTerminalPresentation();
      return result;
    }
    if (epoch !== draftAdapterEpoch || generation !== lifecycleGeneration) return { status: "superseded" };
    const result = ownFailure();
    const failureSignal = ownerSignal ?? draftPodVisit;
    // A setup failure outside a route is still eligible for display on entry.
    if (failureReport === "store" && failureSignal) {
      bindTerminalPresentation(set, failureSignal, controller.signal);
    }
    return result;
  },

  resumeDraft: async (options = {}) => {
    if (getEffectiveOffline()) {
      set({ error: DRAFT_OFFLINE_ERROR });
      return "offline";
    }
    const routeToken = options.routeToken ?? 0;
    if (
      resumeGuestDraftAttempt
      && resumeGuestDraftAttempt.routeToken === routeToken
      && resumeGuestDraftAttempt.signal === options.signal
      && resumeGuestDraftAttempt.ownerSignal === options.ownerSignal
      && resumeGuestDraftAttempt.capabilityId === options.capabilityId
    ) {
      return resumeGuestDraftAttempt.promise;
    }

    const attempt: NonNullable<typeof resumeGuestDraftAttempt> = {
      routeToken,
      signal: options.signal,
      ownerSignal: options.ownerSignal,
      capabilityId: options.capabilityId,
      promise: Promise.resolve("superseded"),
    };
    const isCurrent = () => resumeGuestDraftAttempt === attempt && !options.signal?.aborted;
    attempt.promise = (async (): Promise<GuestDraftResumeOutcome> => {
      if (options.signal?.aborted) return "superseded";
      // A guest session this tab already holds is never replaced: `joinDraft`
      // disposes it to reconnect. `error` stays recoverable through this path.
      const { role, phase } = get();
      const owner = installedDraftOwner;
      const holdsGuest = owner?.role === "guest" || (owner?.role === "native" && owner.participant === "guest");
      const canReuse = holdsGuest && role === "guest" && phase !== "idle" && phase !== "error";
      if (canReuse && options.capabilityId === undefined) return "resumed";
      const active = inspectActiveDraftGuest();
      if (options.capabilityId !== undefined && (active.type !== "present"
        || active.capture.capabilityId !== options.capabilityId
        || (owner && (owner.role !== "guest" || !owner.standsOn
          || !sameActiveDraftGuestCapture(owner.standsOn, active.capture))))) return "absent";
      if (canReuse) return "resumed";
      if (active.type === "absent") return "absent";
      if (active.type === "invalid") {
        if (active.capture) await clearActiveDraftGuestIfCurrent(active.capture);
        else await clearActiveDraftGuest();
        return "invalid";
      }
      const { meta: locator, capture } = active;
      const startingEpoch = draftAdapterEpoch;
      const locatorIsCurrent = () => {
        const current = inspectActiveDraftGuest();
        return current.type === "present" && sameActiveDraftGuestCapture(current.capture, capture);
      };
      // Provisional while it reads its seat: a leave or a later attempt
      // supersedes it. It supersedes nobody itself; its join does, on entry.
      const provisional = registerProvisionalOwner();
      const generation = resetCount;
      const isCurrentResume = () => isCurrent() && isCurrentProvisional(provisional)
        && generation === resetCount;
      try {
        let session: Awaited<ReturnType<typeof loadDraftGuestSession>>;
        try {
          session = await loadDraftGuestSession(locator.hostPeerId, locator);
        } catch {
          if (!isCurrentResume() || draftAdapterEpoch !== startingEpoch || !locatorIsCurrent()) return "superseded";
          if (getEffectiveOffline()) {
            set({ error: DRAFT_OFFLINE_ERROR });
            return "offline";
          }
          return "failed";
        }
        if (!isCurrentResume() || draftAdapterEpoch !== startingEpoch || !locatorIsCurrent()) return "superseded";
        if (getEffectiveOffline()) {
          set({ error: DRAFT_OFFLINE_ERROR });
          return "offline";
        }
        if (!session) {
          await clearActiveDraftGuestIfCurrent(capture);
          return "invalid";
        }

        if (!isCurrentResume() || draftAdapterEpoch !== startingEpoch || !locatorIsCurrent()) return "superseded";
        if (getEffectiveOffline()) {
          set({ error: DRAFT_OFFLINE_ERROR });
          return "offline";
        }
        // Handed to its join, which registers and sweeps on entry, with no
        // await between this settle and that registration.
        settleProvisional(provisional);
        const joined = await get().joinDraft({
          kind: "reconnect",
          roomCode: locator.roomCode,
          displayName: locator.displayName,
          hostPeerId: locator.hostPeerId,
          draftToken: session.draftToken,
          capabilityId: capture.capabilityId,
          signal: options.signal,
        }, { standsOn: capture, ...(options.ownerSignal ? { ownerSignal: options.ownerSignal } : {}) });
        if (!isCurrentResume() || joined.status === "superseded") return "superseded";
        if (joined.status === "opened") return "resumed";
        if (getEffectiveOffline()) {
          set({ error: DRAFT_OFFLINE_ERROR });
          return "offline";
        }
        if (get().guestRecoveryFailure?.kind === "invalid") {
          await clearActiveDraftGuestIfCurrent(capture);
          return "invalid";
        }
        return "failed";
      } finally {
        settleProvisional(provisional);
      }
    })();
    resumeGuestDraftAttempt = attempt;
    try {
      return await attempt.promise;
    } finally {
      if (resumeGuestDraftAttempt === attempt) resumeGuestDraftAttempt = null;
    }
  },

  createNativeDraft: ({ endpoint, settings, signal }) =>
    openNativeOwner(set, get, { kind: "create", endpoint, settings }, signal),

  joinNativeDraft: ({ endpoint, draftCode, displayName, password, signal }) =>
    openNativeOwner(set, get, { kind: "join", endpoint, draftCode, displayName, password }, signal),

  resumeNativeDraft: async ({ signal } = {}) => {
    if (signal?.aborted) return { status: "superseded" };
    if (getEffectiveOffline()) return { status: "offline" };
    const active = inspectActiveNativeDraft();
    switch (active.type) {
      case "absent":
        return { status: "absent" };
      case "invalid":
        await clearUnusableNativeDraft(active.capture);
        return { status: "invalid" };
      // A lapsed pointer resumes through its record as a present one does:
      // the record stays valid while the server holds the seat.
      case "present":
      case "lapsed":
        break;
      default:
        return assertNever(active);
    }
    const { pointer, capture } = active;
    // A live session of this capability is never rebuilt. One whose socket
    // closed, or whose view was refused, is resumed: the handoff retires it.
    const held = installedDraftOwner;
    if (held?.role === "native" && held.capability?.capabilityId === pointer.capabilityId
      && isMultiplayerDraftPodLive(get())) {
      return { status: "resumed" };
    }

    // Provisional until its handoff: a leave or a later attempt supersedes it.
    // It supersedes other attempts only once it begins to act, below.
    const provisional = registerProvisionalOwner();
    const generation = resetCount;
    const isCurrentResume = () => isCurrentProvisional(provisional) && !signal?.aborted
      && generation === resetCount;
    // The preference as this reattach begins, before its first await: a mode
    // picked at any later point of it is newer than the board of a match its
    // answer announces. Only this resume's handoff passes it on.
    const loadBegan = priorityModeAtLoadStart();
    try {
      const loaded = await loadNativeDraftCapability(pointer);
      if (!isCurrentResume()) return { status: "superseded" };
      switch (loaded.type) {
        case "present":
          break;
        case "readFailure":
          return { status: "failed", error: null };
        case "absent":
        case "invalid":
        case "mismatch":
          await clearUnusableNativeDraft(capture);
          return { status: "invalid" };
        default:
          return assertNever(loaded);
      }
      if (getEffectiveOffline()) return { status: "offline" };
      const { record } = loaded;

      // It begins to act: it builds the adapter that will replace the
      // installed owner, so other pending attempts end. The buffer is in place
      // before anything is sent, so the handoff delivers what the adapter
      // reported before it.
      supersedeOtherProvisionalOwners(provisional);
      const adapter = new ServerDraftAdapter(record.endpoint);
      const buffered: ServerDraftAdapterEvent[] = [];
      const stopBuffering = adapter.onEvent((event) => buffered.push(event));
      let abandoned = false;
      const stopAbandonListeners = () => {
        signal?.removeEventListener("abort", abandon);
        provisional.controller.signal.removeEventListener("abort", abandon);
      };
      // An attempt ended before its handoff ends its adapter at once, and the
      // reconnect still pending on it with it.
      const abandon = () => {
        stopAbandonListeners();
        if (abandoned) return;
        abandoned = true;
        stopBuffering();
        buffered.length = 0;
        void disposeNativeAdapter(adapter);
      };
      signal?.addEventListener("abort", abandon, { once: true });
      provisional.controller.signal.addEventListener("abort", abandon, { once: true });

      try {
        await adapter.reconnectDraft({
          draftCode: record.draftCode,
          playerToken: record.playerToken,
          seatIndex: record.seatIndex,
        }, () => isCurrentResume() && !abandoned);
      } catch (error) {
        // Nothing it buffered is delivered and nothing is written: whatever
        // is installed stays as it was, and so does the capability.
        abandon();
        if (!isCurrentResume()) return { status: "superseded" };
        if (getEffectiveOffline()) return { status: "offline" };
        const message = error instanceof Error ? error.message : String(error);
        return error instanceof Draft27IncompatibilityError
          ? { status: "failed", error: message, code: error.code }
          : { status: "failed", error: message };
      }
      if (!isCurrentResume()) {
        abandon();
        return { status: "superseded" };
      }
      if (getEffectiveOffline()) {
        abandon();
        return { status: "offline" };
      }

      // A resumed seat's record restarts its age, as the P2P guest rewrites
      // its record at each reconnect acknowledgement.
      let refreshed: ActiveNativeDraftPointer;
      try {
        refreshed = await saveNativeDraftCapability({
          capabilityId: record.capabilityId,
          endpoint: record.endpoint,
          draftCode: record.draftCode,
          playerToken: record.playerToken,
          seatIndex: record.seatIndex,
          participant: record.participant,
          matchCredential: record.matchCredential,
        });
      } catch {
        // A later attempt that superseded this one owns what the page shows.
        abandon();
        if (!isCurrentResume()) return { status: "superseded" };
        if (getEffectiveOffline()) return { status: "offline" };
        return { status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR };
      }
      if (!isCurrentResume()) {
        abandon();
        return { status: "superseded" };
      }
      if (getEffectiveOffline()) {
        abandon();
        return { status: "offline" };
      }

      while (activeHostInstallations > 0) {
        await hostInstallationSettlement;
        if (!isCurrentResume()) {
          abandon();
          return { status: "superseded" };
        }
        if (getEffectiveOffline()) {
          abandon();
          return { status: "offline" };
        }
      }

      // The pointer goes first, and only over the pointer this resume read: a
      // pointer another writer stored meanwhile, and its record, stay, and so
      // does the installed owner. The comparison, the write and the handoff
      // run in one synchronous body under the cross-tab recovery-pointer
      // transaction: retire the installed owner and start its teardown,
      // install this one, deliver what it buffered. The body contains no
      // await, so another tab's publication lands wholly before the
      // comparison or wholly after the handoff; after it, the resume awaits
      // only the removal the publication returned.
      const transaction = await withActiveDraftPointer((txn): NativeResumeStep => {
        // The lock wait can be long: an attempt ended or taken offline
        // meanwhile acts on nothing.
        if (!isCurrentResume()) return { kind: "superseded" };
        if (getEffectiveOffline()) return { kind: "offline" };
        let published: NativeDraftRepublication;
        try {
          published = txn.republishNative(capture, refreshed);
        } catch {
          return { kind: "writeFailed" };
        }
        if (published.status === "superseded") return { kind: "refused", settled: published.settled };
        stopAbandonListeners();
        stopBuffering();
        settleProvisional(provisional);
        const epoch = advanceDraftAdapterEpoch("replaced");
        const previous = detachInstalledDraftOwner();
        const previousTeardown = disposeDetachedOwner(previous, true);
        retainDraftSessionTeardown(detachedPersistenceId(previous), previousTeardown);
        void previousTeardown;
        const owner = installDraftOwner(set, {
          role: "native",
          adapter,
          participant: record.participant,
          capability: {
            capabilityId: record.capabilityId,
            endpoint: record.endpoint,
            draftCode: record.draftCode,
            playerToken: record.playerToken,
          },
        }, signal);
        set({ seatIndex: record.seatIndex });
        if (owner.role === "native") {
          for (const event of buffered) handleNativeEvent(event, set, owner, loadBegan);
        }
        return { kind: "published", settled: published.settled, owner, epoch };
      });
      if (transaction.status === "skipped") {
        // Nothing was compared, written or retired.
        abandon();
        if (!isCurrentResume()) return { status: "superseded" };
        if (getEffectiveOffline()) return { status: "offline" };
        return { status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR };
      }
      // A step whose result could not be recorded wrote back the pointer this
      // resume read, which names the same seat; only its published arm changes
      // the pointer, and that arm has handed off, so it goes on as resumed.
      const step = transaction.value;
      switch (step.kind) {
        case "superseded":
          abandon();
          return { status: "superseded" };
        case "offline":
          abandon();
          return { status: "offline" };
        case "writeFailed":
          abandon();
          return { status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR };
        case "refused":
          abandon();
          await step.settled;
          return { status: "superseded" };
        case "published":
          break;
        default:
          return assertNever(step);
      }
      const { owner, epoch } = step;
      await step.settled;
      // A successor, a leave or a reset owns the session published now.
      if (
        installedDraftOwner !== owner
        || epoch !== draftAdapterEpoch
        || owner.lifetime.generation !== lifecycleGeneration
      ) {
        return { status: "superseded" };
      }
      return { status: "resumed" };
    } finally {
      settleProvisional(provisional);
    }
  },

  startDraft: async (botFillEmptySeats = true) => {
    if (refusesStartOnClosingPod()) return;
    const native = installedNative();
    if (native) {
      // The server starts a pod for its creator only. `StartDraft` carries no
      // data: a native seat becomes a bot only through the host's own request
      // for that seat, so no bot fill is asked for here.
      if (native.participant !== "host") return;
      try {
        await native.adapter.startDraft();
      } catch (error) {
        // The server publishes a departure before it refuses the start that
        // departure stops, so a refused start whose readings say it waits for
        // seats reads as the published filled count; the server's readiness,
        // not the reason's text, decides.
        if (isCurrentNativeOwner(native)) {
          const unfilled = error instanceof AdapterError
            && error.code === AdapterErrorCode.ACTION_REJECTED
            && get().nativeReadings?.start.start === "WaitsForSeats";
          set({ error: unfilled ? DRAFT_START_SEATS_UNFILLED : error instanceof Error ? error.message : String(error) });
        }
      }
      installSettledNativeView(native);
      return;
    }
    const host = installedHost();
    if (!host) return;
    if (getEffectiveOffline()) {
      set({ error: DRAFT_OFFLINE_ERROR });
      return;
    }
    try {
      await host.startDraft(botFillEmptySeats);
    } catch (error) {
      // A refused start -- a cube the engine cannot admit (its own words, with
      // the count and limit), a seat still reconnecting, a failed save -- is
      // the lobby's error, never an unhandled rejection of the Start press.
      // The host rolled the start back, so Start can be pressed again. A start
      // cut off by the pod's own end says that instead.
      if (installedHost() === host && !refusesStartOnClosingPod()) set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  submitPick: (cardInstanceId, destination = DEFAULT_PHYSICAL_DRAFT_ZONE, placementHint) => performPick({
    kind: "pick", instanceIds: [cardInstanceId], destination, placementHint,
  }),

  submitPickStep: (cardInstanceIds, destination = DEFAULT_PHYSICAL_DRAFT_ZONE, placementHint) => {
    const { view } = get();
    const selected = [...cardInstanceIds];
    const pack = view?.current_pack ?? [];
    // A FIFO view publishes its own count for a selection with no effect card.
    const required = view === null
      ? 0
      : view.flow === "FifoAsync" ? draftSelectionPickCount(view, null) ?? 0 : view.required_pick_count;
    if (
      !view
      || draftViewPresentation(view).isReadOnly
      || required <= 0
      || selected.length !== required
      || new Set(selected).size !== selected.length
      || selected.some((instanceId) => !pack.some((card) => card.instance_id === instanceId))
    ) {
      return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    }
    return performPick({ kind: "pick", instanceIds: selected, destination, placementHint });
  },

  submitPickWithDraftEffect: (effectCardInstanceId, cardInstanceIds, destination = DEFAULT_PHYSICAL_DRAFT_ZONE, placementHint) => performPick({
    kind: "draft-effect", effectCardInstanceId, instanceIds: cardInstanceIds, destination, placementHint,
  }),

  submitSharedStackDecision: (pile, decision) => performSharedStackDecision(pile, decision),

  selectCard: (cardInstanceId) => {
    const state = get();
    if (state.pickInteractionLocked || (state.view && draftViewPresentation(state.view).isReadOnly)) return;
    set({ selectedCard: cardInstanceId });
  },

  confirmPick: (destination = DEFAULT_PHYSICAL_DRAFT_ZONE, placementHint) => {
    const { selectedCard } = get();
    if (!selectedCard) return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    return performPick({ kind: "pick", instanceIds: [selectedCard], destination, placementHint });
  },

  autoPickCard: (placementHints) => {
    const { view } = get();
    // No client heuristic sizes a FIFO selection; its expiry belongs to core's clock.
    if (view && (draftViewPresentation(view).isReadOnly || view.flow === "FifoAsync")) {
      return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    }
    const instanceIds = chooseAutoPickCards(view);
    if (instanceIds.length === 0) return Promise.resolve({ status: "rejected", reason: "invalid-request" });
    return performPick({
      kind: "auto-pick",
      instanceIds,
      destination: DEFAULT_PHYSICAL_DRAFT_ZONE,
      placementHints,
    });
  },

  autoSuggestLands: async () => {
    const state = get();
    const { role, view, workspaceState } = state;
    if (!view || !workspaceState || view.status !== "Deckbuilding") return;
    const adapter = role === "host" ? installedHost() : role === "guest" ? installedGuest() : null;
    if (!adapter) return;
    const generation = lifecycleGeneration;
    const revision = workspaceRevision;
    const isFresh = () => {
      const current = get();
      return generation === lifecycleGeneration
        && revision === workspaceRevision
        && current.role === role
        && current.view === view
        && current.view?.status === "Deckbuilding"
        && current.workspaceState === workspaceState
        && (role === "host" ? installedHost() : installedGuest()) === adapter;
    };

    try {
      const suggestions = await adapter.suggestLands();
      if (!isFresh()) return;
      const base = applyWorkspaceSuggestion(workspaceState, view, "AutoLands", suggestions);
      // A suggestion that changes nothing installs and publishes nothing.
      if (base === null || base === workspaceState) return;
      installWorkspace({ view, base, publish: true });
    } catch (error) {
      if (!isFresh()) return;
      set({ workspaceSyncError: error instanceof Error ? error.message : String(error) });
    }
  },

  setWorkspaceState: (next, baseline) => {
    const state = get();
    if (baseline && (state.view !== baseline.view || state.workspaceState !== baseline.workspace)) return false;
    if (state.pickInteractionLocked || !state.view || !state.workspaceState
      || draftViewPresentation(state.view).isReadOnly) return false;
    const reconciled = reconcileDraftWorkspace(next, state.view).workspace;
    if (reconciled === state.workspaceState) return false;
    installWorkspace({ view: state.view, base: reconciled, publish: true });
    return true;
  },

  setWorkspacePlacement: (instanceId, placement) => {
    const state = get();
    if (state.pickInteractionLocked || !state.view || !state.workspaceState
      || draftViewPresentation(state.view).isReadOnly) return;
    const next = updateWorkspacePlacement(state.workspaceState, state.view.pool, instanceId, placement);
    if (next === state.workspaceState) return;
    installWorkspace({ view: state.view, base: next, publish: true });
  },

  addBasicLand: (name, stack) => {
    const state = get();
    if (state.pickInteractionLocked || !state.view || !state.workspaceState
      || draftViewPresentation(state.view).isReadOnly) return false;
    // The engine's capacity, read on the repaired workspace the addition joins.
    const base = addWorkspaceAddition(state.workspaceState, state.view, name, stack);
    if (base === null) return false;
    installWorkspace({ view: state.view, base, publish: true });
    return true;
  },

  removeBasicLand: (name) => {
    const state = get();
    if (state.pickInteractionLocked || !state.view || !state.workspaceState
      || draftViewPresentation(state.view).isReadOnly) return;
    const target = [...state.workspaceState.virtualBasics].reverse().find(
      (basic) => basic.name === name && state.workspaceState!.placements[basic.instanceId]?.zone === "deck",
    );
    if (!target) return;
    installWorkspace({
      view: state.view,
      base: removeVirtualBasic(state.workspaceState, target.instanceId),
      publish: true,
    });
  },

  retryWorkspaceSync: async () => {
    const state = get();
    if (state.pickInteractionLocked || hostInstallationToken !== null || isCurrentOwnerBlocked()) return;
    if (!state.view || !state.workspaceState || draftViewPresentation(state.view).isReadOnly) return;
    await publishWorkspace(reconcileDraftWorkspace(state.workspaceState, state.view).workspace);
  },

  setIntergameWorkspaceState: (next) => {
    const state = get();
    if (draftPodScreen(state) !== "betweenGames" || !state.view || !state.intergameWorkspaceState) return false;
    const workspace = reconcileDraftWorkspace(next, state.view).workspace;
    if (workspace !== state.intergameWorkspaceState) set({ intergameWorkspaceState: workspace });
    return true;
  },

  submitDeck: async (commanders = [], companion = null) => {
    const state = get();
    if (deckConfirmationRefused()) throw new DraftDeckNotSubmittedError();
    const { role, view, workspaceState } = state;
    if (!view || !workspaceState) throw new DraftDeckNotSubmittedError();
    // The engine's repair of the saved workspace is what any submission binds.
    const workspace = reconcileDraftWorkspace(workspaceState, view).workspace;

    const native = installedNative();
    if (native) {
      if (!view.deck_submission_open) throw new DraftDeckNotSubmittedError();
      const { mainDeck, mainCopySelection } = projectWorkspaceSubmission(workspace, view.pool);
      // CR 100.4b: the registration the saved deck records, as the engine
      // resolves it (`null`, and so no autosave, while it is not prepared).
      const partition = projectWorkspaceRegistration(workspace, view.pool, "exact-copies");
      // Exact copies bind only without a commander designation; a Commander
      // deck is submitted by name, as a names-only submission always was.
      const copySelection = view.commanders_required > 0 ? undefined : mainCopySelection;
      const capturedCommanders = [...commanders];
      let nextView: DraftPlayerView;
      try {
        nextView = await native.adapter.submitDeck(
          mainDeck, capturedCommanders, companion ?? undefined, copySelection,
        );
      } catch (error) {
        if (isCurrentNativeOwner(native)) set({ error: error instanceof Error ? error.message : String(error) });
        installSettledNativeView(native);
        throw error;
      }
      if (!isCurrentNativeOwner(native)) return;
      // A pod update can already have installed a newer view in the meantime.
      if (get().view === view) installNativeDraftView(nextView);
      recordAcceptedSubmission({
        view,
        mainDeck,
        partition,
        workspace,
        commanders: capturedCommanders,
        companion,
        // The server binds the copies it is sent; a Commander seat's game
        // registers no sideboard, so its drafted copies outside the deck stand.
        registration: "exact-copies",
      });
      return;
    }
    const owner = installedDraftOwner;
    const adapter = role === "host" ? installedHost() : role === "guest" ? installedGuest() : null;
    if (!adapter) throw new DraftDeckNotSubmittedError();
    if (usesExactP2PDraftDecks(view)) {
      if (!view.deck_submission_open) throw new DraftDeckNotSubmittedError();
      const { mainDeck, mainCopySelection } = projectWorkspaceSubmission(workspace, view.pool);
      // CR 100.4b: the sideboard the engine registers with these exact copies.
      const registration = projectWorkspaceRegistration(workspace, view.pool, "exact-copies");
      if (registration === null) throw new Error("The draft engine is not ready to register this deck");
      const { sideboard } = registration;
      const generation = lifecycleGeneration;
      const capturedCommanders = [...commanders];
      const { printings } = await submitDeckList({
        main_deck: mainDeck, sideboard, commander: capturedCommanders, companion: companion ? [companion] : [],
      });
      // The metadata await can outlast the owner or a recovery's lock: the same
      // refusal that stopped the confirmation at its start stops it here.
      if (installedDraftOwner !== owner || lifecycleGeneration !== generation || deckConfirmationRefused()) {
        throw new DraftDeckNotSubmittedError();
      }
      await adapter.submitDeck(mainDeck, capturedCommanders, companion ?? undefined, {
        copySelection: mainCopySelection, printings,
      });
      return;
    }
    const { mainDeck } = projectWorkspacePartition(workspace, view.pool);
    if (view.match_config.match_type === "Bo3" || view.p2p_deck_submission === "NamesOnly") {
      const captured = cloneWorkspace(workspace);
      await adapter.submitDeck(mainDeck, commanders, companion ?? undefined, undefined, (submissionId) => {
        if (installedDraftOwner === owner && installedDeckRevision?.submissionId !== submissionId
          && !submittedNamesOnlyWorkspaces.has(submissionId)) {
          submittedNamesOnlyWorkspaces.set(submissionId, captured);
        }
      });
    } else if (companion) {
      await adapter.submitDeck(mainDeck, commanders, companion);
    } else {
      await adapter.submitDeck(mainDeck, commanders);
    }
  },

  kickPlayer: (seat, reason) => {
    installedHost()?.kickPlayer(seat, reason);
  },

  requestPause: () => {
    const native = installedNative();
    if (native) {
      // A native pod pauses only on its FIFO flow, as core's `Control`.
      if (native.participant !== "host" || get().view?.flow !== "FifoAsync") return;
      void runNativeHostCommand(set, native, () => native.adapter.requestPause());
      return;
    }
    installedHost()?.requestPause();
  },

  requestResume: () => {
    const native = installedNative();
    if (native) {
      if (native.participant !== "host" || get().view?.flow !== "FifoAsync") return;
      void runNativeHostCommand(set, native, () => native.adapter.requestResume());
      return;
    }
    installedHost()?.requestResume();
  },

  launchCommanderGame: async (navigate) => {
    if (refusesStartOnClosingPod()) return;
    const state = get();
    if (state.pickInteractionLocked || hostInstallationToken !== null || isCurrentOwnerBlocked()) return;
    const { role, view, seatIndex, roomCode } = state;
    const hostAdapter = installedHost();
    if (
      role !== "host" ||
      !view ||
      view.launch_capability !== "CommanderMultiplayer" ||
      view.status !== "Complete" ||
      seatIndex === null ||
      !hostAdapter
    ) {
      return;
    }
    // A second press while the first launch is still coming up would open a
    // SECOND room and a second adapter, put two `commanderLaunch` messages on
    // every live seat, and leak the first adapter. The button's own `disabled`
    // keys on `commanderLaunch`, which is not written until the launches have
    // been sent, so it leaves the whole `hostRoom` round-trip uncovered — the
    // guard belongs here as well, not instead.
    if (commanderLaunchInFlight && !commanderLaunchInFlight.abort.signal.aborted) return;

    // CR 903.13a pods can seat more players than this TRANSPORT carries: the
    // engine's Commander Draft format allows eight (`max_pod_size`), while
    // `P2PHostAdapter` throws `P2P_PLAYER_COUNT` above six. Such a pod is
    // legal, its decks are real, and it still gets a game — a LOCAL one, with
    // every drafted deck and the other seats engine-piloted. This is not a
    // consolation prize invented here: it is what every Commander pod did
    // before the multiplayer launch existed, and dropping it turned a working
    // outcome into a permanently disabled button for 7- and 8-seat pods.
    //
    // Decided FIRST, before a room or an adapter is acquired, because the two
    // outcomes share nothing past this point: no P2P room, no seat mutations,
    // no launches on the wire, so none of the in-flight/cancel machinery below
    // applies and none of it is entered.
    if (view.seats.length > COMMANDER_P2P_SEAT_CEILING) {
      // `podCommanderDeckPayload`, NOT `commanderSeatDecks`: this needs ONE
      // game's payload in game-player order (local seat becomes player 0, the
      // rest ascending), which is a game-shaped ordering rule the host adapter
      // owns. `commanderSeatDecks` answers a different question — per-seat
      // decks split by who is live for a P2P launch — and has no meaning here,
      // where nobody is live and there is nothing to send.
      let payload: DraftMatchDeckPayload;
      // No abort reaches this wait, so a pod left during it is asked for here.
      const owner = installedDraftOwner;
      const podLeft = () => installedDraftOwner !== owner || refusesStartOnClosingPod();
      try {
        payload = await hostAdapter.podCommanderDeckPayload(view, seatIndex);
      } catch (err) {
        if (podLeft()) return;
        // A refusal from draft-wasm reaches here: `get_bot_deck_inner` returns
        // `Err` when it cannot judge a bot deck's legality (no card database)
        // or when the deck it built is under the session's floor. Surface it
        // and do NOT navigate — the shape `startMatch`'s own catch uses.
        console.error("[multiplayerDraftStore] local Commander launch failed:", err);
        set({ error: err instanceof Error ? err.message : String(err) });
        return;
      }
      if (podLeft()) return;
      const localGameId = crypto.randomUUID();
      sessionStorage.setItem(`${DRAFT_DECK_SESSION_KEY}:${localGameId}`, JSON.stringify(payload));
      useGameStore.setState({ gameId: localGameId });
      // `source=multiplayer` keeps desktop routing on the full WASM payload.
      // This pod has no quick-draft run; commanderLaunch stays null because
      // there was no P2P game launch to end.
      navigate(
        `/game/${localGameId}?mode=ai&difficulty=${DRAFT_BOT_AI_SEAT.difficulty}` +
          `&format=CommanderDraft&players=${view.seats.length}&match=bo1&source=multiplayer`,
        { state: { freshAiGameId: localGameId } },
      );
      return;
    }

    const localSeat = seatIndex;
    const gameId = crypto.randomUUID();
    // PER-LAUNCH, never a stable derivation of the pod's own code. A stable
    // code lets a guest still holding a PREVIOUS attempt's launch dial the room
    // a relaunch just opened — reopening the kick race from the stale-guest
    // side — and it cannot avoid `hostRoom`'s `unavailable-id` stall on a retry
    // while the signaling server still holds the previous registration. Shaped
    // after `P2PDraftHost`'s own derived match code; `preferredRoomCode`
    // bypasses `parseRoomCode`, so a derived code need not be five characters.
    const commanderRoomCode = `${roomCode ?? "draft"}-commander-${gameId.slice(0, 8)}`;

    const abort = new AbortController();
    // `host` is declared above the `try` because the catch's two cleanup arms
    // have to reach it. `handle` is claimed BEFORE the first `await` — the
    // re-entry guard above is only as good as the moment this assignment
    // happens, and everything from here to the constructor (a dynamic import
    // and a full `hostRoom` signalling round-trip) would otherwise be a window
    // a second press sails straight through.
    let host: HostResult | undefined;
    const handle: NonNullable<typeof commanderLaunchInFlight> = { adapter: null, abort };
    commanderLaunchInFlight = handle;
    // Declared above the `try` for the same reason `host` is: the catch's
    // aborted arm reaches it to dispose a runtime `installMatchRuntime` may
    // already have committed before its own `throwIfAborted()` fires.
    let matchController: GameLoopController | undefined;
    try {
      const artSnapshot = captureSubmissionArtPreferences();
      const { presentation, localSleeve } = captureSeatSleeve();
      activateOwnGameSleeve(gameId, 0, localSleeve);
      // `startMatch`'s local precedent: the transport modules load through
      // `await import()` so the P2P bundle stays out of the pod's chunk. This
      // is a deliberate code-split, not a CLAUDE.md inline-import violation —
      // both modules' TYPE imports are static at file top.
      const [{ hostRoom }, { P2PHostAdapter }] = await Promise.all([
        import("../network/connection"),
        import("../adapter/p2p-adapter"),
      ]);

      // The room is LIVE before any seat is told about it.
      host = await hostRoom(abort.signal, { preferredRoomCode: commanderRoomCode });

      // Bind current pod metadata and deck provenance after signalling. Published
      // connectivity can still lag transport callbacks; the host finalizer owns
      // the recipient/engine split after preparation and initialization.
      // `seats.length` cannot change across this window (a Complete pod's seat
      // list is fixed), so the ceiling refusal above stays valid; were that
      // ever untrue, the constructor's `P2P_PLAYER_COUNT` throw lands in the
      // catch below as a banner.
      const launchView = get().view;
      // The pod itself can end inside that window: `leave`/`reset` null the
      // view. Both now abort this launch too, so the catch's `signal.aborted`
      // arm returns silently ahead of any banner — and a null view WITHOUT an
      // abort is a real failure that deserves one.
      if (!launchView) throw new Error("The pod ended before the Commander game could be launched.");

      // PURE — sends nothing, and synthesizes every seat's deck exactly once.
      const decks = await hostAdapter.commanderSeatDecks(launchView, localSeat);

      // The host deck is prepared here with the art snapshot taken at the press.
      // Engine-seat decks are prepared inside the finalizer callback below with the
      // same snapshot: the host adapter, not this function, decides which seats are
      // engine-piloted once the room is open. `decks` stays name-only for launch
      // messages and persisted handoffs.
      const hostDeck = await submitDeckList({ ...decks.hostDeck, ...presentation }, artSnapshot);

      // The host-only source accessor may yield. It must settle before the
      // final abort check and synchronous constructor below, otherwise a cancel
      // landing during this await could create an adapter no handle owns.
      const boosterPackPool = await hostAdapter.boosterPackPoolForGame();

      // INVARIANT, not a hope: a non-null `handle.adapter` means
      // `cancelCommanderLaunch` can reach the adapter. Rechecking here is what
      // establishes it — without this, a cancel landing during deck assembly
      // would still construct and initialize an adapter that nothing owns.
      //
      // No `await` between here and `handle.adapter = matchAdapter` below. The
      // cancel arm (the `abort.signal.aborted` branch of the catch, which
      // returns) and the failure arm below it (the `if (handle.adapter)`
      // cleanup, reached only when NOT aborted) both branch on `handle.adapter`
      // as an ownership invariant — null means this function still owns the
      // bare `HostResult`. An `await` inserted here yields control to a cancel
      // between the adapter existing and the handle knowing it, which leaks or
      // double-frees the Peer depending on which arm runs.
      abort.signal.throwIfAborted();

      const matchAdapter = new P2PHostAdapter(
        {
          player: hostDeck,
          opponent: { main_deck: [], sideboard: [], commander: [], planar_deck: [], scheme_deck: [] },
          ai_decks: [],
          // CR 903.13f(3): the point at which the draft's set list ENTERS the
          // game pipeline under `mode=draft-match`. `DeckListPayload` is
          // module-private in `p2p-adapter`, so this literal is untyped and a
          // typo'd key is invisible to `tsc` — the store test asserts the field
          // instead. `?? null` narrows the view's OPTIONAL field onto the
          // wire's required-nullable one; it is not `?? []`, which would assert
          // "the draft contained zero sets" where the host knows the answer.
          draft_set_codes: launchView.draft_set_codes ?? null,
          booster_pack_pool: boosterPackPool,
        },
        host.peer,
        host.onGuestConnected,
        launchView.seats.length,
        // CR 100.2b + CR 702.139b + CR 903.13f(1): the pod's own resolved minimum
        // (a Commander Cube may raise it above 60), the same one submission
        // validated the deck against, so admission and the pregame companion
        // reveal measure Yorion against it too.
        draftSessionFormatConfig(FORMAT_DEFAULTS.CommanderDraft, launchView.min_deck_size),
        // ENGINE-OWNED: read the view's config, never construct one. A frontend
        // inventing a `MatchConfig` is what the superseded `&match=bo1` URL did
        // wrong.
        launchView.match_config,
        undefined /* gracePeriodMs */,
        undefined /* broker */,
        true /* ownsBroker */,
        undefined /* brokerGameCode */,
        // DELIBERATE divergence from PLAN.md D.3, which asked for
        // `{ gameId, roomCode }`. `startMatch` passes `undefined` here too, and
        // the record's only consumers are GameProvider's `p2p-host` RESUME
        // branch plus the adapter's own resume-record and engine-state
        // persistence — none of which `mode=draft-match` reads, because that
        // mode has no resume at all. Supplying it would only add a
        // `saveP2PHostSession` write per lifecycle event that nothing loads.
        undefined /* persistence */,
        // MUST stay undefined. `NativeP2PBridge` receives only
        // `hostDeck.player`, and `startPregameGameInner` returns through
        // `nativeBridge.start()` BEFORE the reconstruction that carries
        // `draft_set_codes` — so a desktop Commander host would silently drop
        // the CR 903.13f(3) partner grant for every seat while the wasm guest
        // gate still enforces it, leaving host and guest disagreeing about deck
        // legality on desktop only.
        undefined /* native */,
      );

      handle.adapter = matchAdapter;

      let resolveRoomFull!: () => void;
      const roomFull = new Promise<void>((resolve, reject) => {
        resolveRoomFull = resolve;
        // `cancelCommanderLaunch` aborts this signal to unpark the
        // launch; the catch below reads `signal.aborted` to tell that cancel
        // apart from a real failure.
        abort.signal.addEventListener("abort", () => reject(abort.signal.reason), { once: true });
      });
      // A cancel can settle this BEFORE the `await` below is reached; keep the
      // rejection observable without it becoming an UNHANDLED REJECTION. Same
      // reason, and the same one-liner, as the adapter's own `pregameReady`
      // gate (`P2PHostAdapter.resetPregameReady`, whose trailing
      // `void this.pregameReady.catch(() => {})` is the keep-alive).
      // DO NOT DROP THIS LINE.
      void roomFull.catch(() => {});

      // ATTACHED BEFORE `initialize()`. `applySeatMutation` emits `roomFull`
      // from INSIDE itself once it fills the last waiting seat, so a listener
      // attached after the AI mutations hangs an all-bot pod unconditionally.
      //
      // Exactly two arms. Under `mode=draft-match` `GameProvider` ADOPTS this
      // adapter and returns without subscribing — only its `isP2P` branch calls
      // `adapter.onEvent` — so this listener is the ONLY path by which a
      // `stateChanged` snapshot reaches the screen; without it the host's game
      // renders once and then freezes. `startMatch`'s
      // `GameOver`/`BetweenGamesSideboard`/`gameOver` arms are deliberately NOT
      // copied: they dereference `matchPairing`, which this launch leaves null,
      // and every `gameOver` emit is inside `P2PGuestAdapter`. A flat `if`
      // chain, so a further arm can be added by extension.
      matchAdapter.onEvent((event) => {
        if (event.type === "roomFull") {
          resolveRoomFull();
        }
        if (event.type === "stateChanged") {
          processRemoteUpdate(event.snapshot, event.events, event.logEntries).catch((err) => {
            // A rejected delivery is otherwise gone and the screen freezes on
            // the previous state — surface it and re-sync immediately.
            debugLog(`commander launch remote update failed: ${err instanceof Error ? err.message : String(err)}`);
            resyncFromAdapterSafely("delivery rejected");
          });
        }
      });

      await matchAdapter.initialize();

      // The draft host owns final transport classification and installs all
      // engine seats before invitations. Keep engine mutations typed here.
      await hostAdapter.sendCommanderLaunches(
        launchView,
        gameId,
        commanderRoomCode,
        decks,
        async (seat, deck) => {
          const preparedDeck = await submitDeckList(deck, artSnapshot);
          const kind: SeatKind = {
            type: "Ai",
            data: {
              difficulty: DRAFT_BOT_AI_SEAT.difficulty,
              deck: { type: "DeckList", data: preparedDeck },
            },
          };
          const mutation: SeatMutation = { type: "SetKind", data: { seatIndex: seat, kind } };
          await matchAdapter.applySeatMutation(mutation);
        },
        abort.signal,
      );

      await roomFull;
      const initResult = await matchAdapter.startPregameGame();
      matchController = await installMatchRuntime(gameId, matchAdapter, initResult, "online", abort.signal);
      // The launch tail is a cancel window like any other: an abort rejects a
      // PARKED promise, it never interrupts an await already in flight, so a
      // cancel landing across the two awaits above would otherwise tear the
      // room down and then still navigate the host into it. The callees do
      // recheck their own disposal, but that is THEIR contract, not this
      // function's.
      abort.signal.throwIfAborted();
      // No `phase: "matchInProgress"`, unlike `startMatch`: the host stays on
      // `CompleteView` until it navigates, which is what lets step 4 render the
      // launch-in-flight state and its Cancel control.
      set({ matchAdapter, commanderSeat: 0 });
      navigate(`/game/${gameId}?mode=draft-match`);
    } catch (err) {
      // A CANCELLED launch is NOT a failure, and this discriminator must come
      // FIRST. `cancelCommanderLaunch` owns both the teardown (through
      // `terminateGame()`, which flushes the pending `host_left` sends that
      // `dispose()` would race) and the store state. Reporting here would
      // render the error banner `PodErrorBanner` reads — exactly what the user
      // just dismissed.
      if (abort.signal.aborted) {
        // A bare `HostResult` is the ONE resource `terminateGame()` can
        // never reach — it hangs off no adapter — so a launch cancelled before
        // the constructor has to release its own signalling registration.
        // Past the constructor, `handle.adapter` is non-null and the cancel
        // path owns the teardown; disposing here would race its `host_left`
        // flush.
        if (!handle.adapter) host?.destroy();
        // `installMatchRuntime` may already have committed `handle.adapter`
        // into `useGameStore` and started `matchController` before this
        // `throwIfAborted()` fired — the window is the same one the guest join
        // below documents. NOT `.dispose()` on `handle.adapter` itself, which
        // would race the cancel path's own `terminateGame()` flush above —
        // only the game-store commit and the controller it started, both
        // cleared by IDENTITY so a newer bring-up's own runtime is never
        // touched.
        if (handle.adapter) clearInstalledGameRuntime(handle.adapter);
        disposeCapturedMatchController(matchController ?? null);
        return;
      }
      // The failure window straddles adapter creation, so cleanup has two arms.
      // `HostResult.destroy` is the documented sole authoritative teardown for
      // the signaling connection — never `host.peer.destroy()`. Leaving the room
      // registered makes the user's retry hit `unavailable-id`, which `hostRoom`
      // retries three times with 3s backoff and then REJECTS.
      // `terminateGame()`, not `dispose()`: a failure AFTER `roomFull` resolves
      // has live guest sessions, and `dispose()` closes them with no
      // `host_left`, so every guest burns the full reconnect backoff against a
      // Peer that is already gone. With no sessions it has nothing to flush and
      // degrades to a dispose, so it is correct on both sides of that line. The
      // `.catch` is not decoration: `send` has no rejection handling, so a
      // rejecting `host_left` would throw OUT of this catch block, skip the
      // error banner below and reject a `void`-ed call site — the user would
      // see a launch that silently did nothing.
      if (handle.adapter) await (handle.teardown ??= handle.adapter.terminateGame().catch(() => {}));
      else host?.destroy();
      // A refusal from draft-wasm reaches here: `get_bot_deck_inner` returns
      // `Err` when it cannot judge a bot deck's legality (no card database) or
      // when the deck it built is under the session's floor. Surface it and do
      // NOT navigate — the same shape `startMatch`'s own catch uses.
      console.error("[multiplayerDraftStore] launchCommanderGame failed:", err);
      // The launch state goes with it. This catch covers the WHOLE try, so on
      // most of its paths — `hostRoom`, `commanderSeatDecks`, `initialize()`,
      // the engine-seat installs inside `sendCommanderLaunches` —
      // `commanderLaunch` was never written and the clear is a harmless no-op.
      // It is load-bearing once `sendCommanderLaunches` has made the host's own
      // seat-0 local emit, including a rejected invitation send that it throws
      // after that emit: `disposeMatchAdapter`'s clear cannot help there,
      // because its opening `matchAdapter` guard excludes this path —
      // `matchAdapter` is `set` only on the success path below. Left set, the
      // host would carry an error banner AND a permanently pending launch.
      set({
        error: err instanceof Error ? err.message : String(err),
        commanderLaunch: null,
        commanderSeat: null,
      });
    } finally {
      // Identity-guarded: an unconditional null would clear a SECOND launch's
      // handle when the first fails late.
      if (commanderLaunchInFlight === handle) commanderLaunchInFlight = null;
    }
  },

  joinCommanderGame: async (navigate) => {
    const launch = get().commanderLaunch;
    if (!launch || !installedGuest() || refusesStartOnClosingPod()) return;
    // A second press opens a SECOND `joinRoom`, which the host answers with the
    // NEXT waiting seat — kicking a later human "Lobby full" and firing
    // `roomFull` on a ghost seat. Claimed before the first `await`, because the
    // dynamic import plus the PeerJS round-trip below is the whole window.
    if (commanderJoinInFlight && !commanderJoinInFlight.abort.signal.aborted) return;

    // No UI affordance drives `handle.abort.abort()` directly — the only
    // Cancel button belongs to the host's `cancelCommanderLaunch` — but
    // `leave`'s own `abandonCommanderBringUp()` call reaches it too, so the
    // `throwIfAborted()` and the `aborted` arm of the catch below ARE live: a
    // pod left while a join is parked anywhere in this bring-up takes this
    // path. `installMatchRuntime` may have already committed the engine
    // snapshot into `useGameStore` and started a controller before that
    // `throwIfAborted()` fires; the catch's `matchAdapter.dispose()` releases
    // neither, so it clears the game-store runtime and disposes the captured
    // controller itself, by identity.
    const abort = new AbortController();
    const handle: { abort: AbortController } = { abort };
    commanderJoinInFlight = handle;
    // Published in the SAME statement sequence that claims the module handle,
    // so the two can never disagree about whether a join is running.
    set({ commanderJoinPending: true });
    // Declared above the `try` because the catch's two cleanup arms have to
    // reach them, exactly as `launchCommanderGame` declares its `host`.
    let join: JoinResult | undefined;
    let matchAdapter: P2PGuestAdapter | undefined;
    let matchController: GameLoopController | undefined;
    try {
      const artSnapshot = captureSubmissionArtPreferences();
      const { presentation, localSleeve } = captureSeatSleeve();
      // The same deliberate code-split as `launchCommanderGame`: the P2P bundle
      // stays out of the pod's chunk. Both modules' TYPE imports are static at
      // file top, so this is not a CLAUDE.md inline-import violation.
      const [{ joinRoom }, { P2PGuestAdapter }] = await Promise.all([
        import("../network/connection"),
        import("../adapter/p2p-adapter"),
      ]);

      // `joinRoom` takes the cancellation signal as its SECOND parameter and
      // parks on it for the whole PeerJS round-trip — the longest span in the
      // join, and the one worth making cancellable.
      join = await joinRoom(launch.roomCode, abort.signal);
      const localDeck = await submitDeckList({ ...launch.localDeck, ...presentation }, artSnapshot);
      abort.signal.throwIfAborted();

      matchAdapter = new P2PGuestAdapter(
        // Only this seat's own drafted deck. `launch.draftSetCodes` is NOT
        // plumbed in here: deck legality under CR 903.13f(3) is judged
        // host-side from the HOST's payload, and a guest's `deckData` never
        // carries a set list.
        { player: localDeck },
        join.peer,
        join.conn.peer,
        join.conn,
        // NO tenth `matchConcedeBound` argument, deliberately unlike
        // `startMatch`'s 1v1 guest arm. That flag makes the guest send
        // `match_concede`, which this host refuses — it was constructed without
        // a `boundMatchConcede`, because whole-match settlement is a 1v1
        // primitive an N-player pod game has no meaning for. The host answers
        // with `action_failed` ("Whole-match concession is unavailable for this
        // game"), and the guest's `matchConcedeSent` latch then suppresses every
        // retry for the REST OF THE SESSION — it is reset only on a session
        // attach or the host-disconnect path, so a reconnect clears it. Bound,
        // the Concede button would be inert until one of those happened.
        //
        // That is the lesser reason. `boundMatchConcede` reports a PAIRWISE
        // match result and early-returns on the null `matchPairing` a Commander
        // launch leaves, so it has no meaning for an N-player pod game whatever
        // the latch does. Left unbound, the guest falls through to the
        // engine-level Concede instead (CR 104.3a; CR 800.4a).
      );

      // ATTACHED BEFORE `initialize()`, and this is the load-bearing ordering.
      // The adapter emits `playerIdentity` on BOTH of its setup paths, and both
      // settle the promise `initializeGame()` awaits moments later: `game_setup`
      // settles on the very next line, while `reconnect_ack` emits a
      // `stateChanged` in between and settles a few lines further down. Either
      // way the emit is inside the bring-up, so a listener attached after that
      // await misses it and the seat silently falls back to 0 — every guest then
      // rendering and acting as the HOST's seat. The `reconnect_ack` path also
      // shows why the `stateChanged` arm below is not optional: it delivers a
      // snapshot through this same listener on every reconnect.
      //
      // Under `mode=draft-match` `GameProvider` ADOPTS this adapter and returns
      // without subscribing, so this listener is also the ONLY path by which a
      // `stateChanged` snapshot reaches the screen; without it the guest's game
      // renders once and then freezes. `startMatch`'s guest arm's
      // `GameOver`/`gameOver` arms are deliberately NOT copied: they dereference
      // `matchPairing`, which a Commander launch leaves null.
      matchAdapter.onEvent((event) => {
        if (event.type === "playerIdentity") {
          // The wire is the ONLY truthful source of this seat. Human guests are
          // seated in CONNECTION order, so a pod-seat-3 player can legitimately
          // land on game seat 1 — which is why the launch payload carries no
          // seat index to derive it from.
          set({ commanderSeat: event.playerId });
          if (!abort.signal.aborted) activateOwnGameSleeve(launch.gameId, event.playerId, localSleeve);
        }
        if (event.type === "stateChanged") {
          processRemoteUpdate(event.snapshot, event.events, event.logEntries).catch((err) => {
            // A rejected delivery is otherwise gone and the screen freezes on
            // the previous state — surface it and re-sync immediately.
            debugLog(`commander join remote update failed: ${err instanceof Error ? err.message : String(err)}`);
            resyncFromAdapterSafely("delivery rejected");
          });
        }
      });

      await matchAdapter.initialize();
      const initResult = await settleOnAbort(matchAdapter.initializeGame(), abort.signal);
      // The SHARED game id: every seat installs its runtime under the id the
      // host opened. Awaiting the whole bring-up BEFORE navigating is REQUIRED,
      // not stylistic — `GameProvider`'s `draft-match` branch is passive, it
      // asserts the runtime is already installed and bails to `onNoDeck`
      // otherwise. It is also what puts `commanderSeat` in the store before
      // `setupDraftMatchAvatars` reads it.
      matchController = await installMatchRuntime(launch.gameId, matchAdapter, initResult, "online", abort.signal);
      abort.signal.throwIfAborted();
      // `matchAdapter` in the store is load-bearing, not bookkeeping:
      // `disposeMatchAdapter`'s whole body is fenced on it, so a guest that
      // never set it would leak its Peer and its listeners on `leave`.
      set({ matchAdapter });
      navigate(`/game/${launch.gameId}?mode=draft-match`);
    } catch (err) {
      // The adapter never reached the store on this path, so
      // `disposeMatchAdapter` can never reach it either: this is the only place
      // its Peer and listeners can be released. Before the constructor, the
      // bare `JoinResult` owns the Peer instead — the mirror of the launch's
      // `handle.adapter` / `host` split.
      if (matchAdapter) {
        matchAdapter.dispose();
        // `installMatchRuntime` may ALREADY have committed this adapter into
        // `useGameStore` before `throwIfAborted()` fired. `set({
        // matchAdapter })` never ran on this path and `disposeMatchAdapter`'s
        // whole body is fenced on that field, so this is the only place the
        // committed runtime can be released. Left behind it is a DISPOSED
        // adapter sitting under a live `draft-match` game id that no later
        // `leave`/`reset`/`endCommanderSession` can reach.
        clearInstalledGameRuntime(matchAdapter);
      } else {
        join?.destroyPeer();
      }
      // Same window as the adapter's own: `installMatchRuntime` may have
      // started this controller before `throwIfAborted()` fired. Cleared by
      // IDENTITY, exactly like the launch's own catch, so a newer bring-up's
      // own controller is never touched.
      disposeCapturedMatchController(matchController ?? null);
      // A cancelled join is a user action, not a failure. `commanderLaunch`
      // deliberately stays set on BOTH arms: the invitation is still open and
      // the seat can still be taken.
      if (abort.signal.aborted) return;
      console.error("[multiplayerDraftStore] joinCommanderGame failed:", err);
      set({ error: err instanceof Error ? err.message : String(err) });
    } finally {
      // Identity-guarded, as the launch's is: an unconditional null would clear
      // a SECOND join's handle when the first fails late — and would likewise
      // tell the UI no join is running while one still is.
      if (commanderJoinInFlight === handle) {
        commanderJoinInFlight = null;
        set({ commanderJoinPending: false });
      }
    }
  },

  cancelCommanderLaunch: async () => {
    const handle = commanderLaunchInFlight;
    // Reachable whenever the UI offers Cancel after the launch has already
    // settled. It must not throw, must not raise a banner, and must not clear
    // state a later launch owns.
    if (!handle) return;

    // Unparks the launch and tears its room down — see
    // `abandonCommanderBringUp`, the one implementation of "abandon a bring-up",
    // shared with every path that ends the pod session.
    // Its `await roomFull` rejects, its catch reads `signal.aborted` and
    // returns silently, and its own identity-guarded `finally` releases the
    // module handle.
    await abandonCommanderBringUp();
    // `disposeMatchAdapter` is NOT the escape hatch here — its body is fenced on
    // a `matchAdapter` the store only holds on the success path, so on a cancel
    // it is a no-op. Without this write the host keeps a launch that no longer
    // exists, and any waiting state keyed on that field would spin on it
    // forever.
    set({ commanderLaunch: null, commanderSeat: null });
  },

  endCommanderSession: async () => {
    // `mode=draft-match` covers TWO flows, and only one of them ends the pod.
    //
    // A pairwise pod match (`startMatch`) is mid-tournament: the pod must
    // survive it so the next round can be paired, and every "back to pod"
    // affordance has always been a bare navigate for that reason.
    //
    // A Commander launch (`launchCommanderGame` / `joinCommanderGame`) is the
    // pod's LAST act — one shared N-seat game for the whole pod — so its
    // transport and the pod session end together. Without the `leave()` the
    // player returns to a `CompleteView` holding a live adapter and a
    // `commanderLaunch` for a game that is already over, which renders the
    // waiting state (and its Cancel) forever against a `commanderLaunchInFlight`
    // handle its own `finally` already released: Launch disabled, Cancel inert,
    // waiting text permanent. A guest is offered Join for a game that has ended.
    //
    // DO NOT DELETE THE CONDITION. It does not look redundant by accident — the
    // two flows are indistinguishable from any call site's props, and making the
    // `leave()` unconditional (the shape this fix was first specified as) tears
    // down a LIVE pod tournament every time any player finishes a round.
    // `GamePage.commanderTeardown.test.tsx` fails against exactly that edit.
    //
    // `commanderLaunch` is the discriminator, and the choice is deliberate over
    // the equivalent `matchPairing === null`. The two agree today: the field is
    // written non-null ONLY by the `commanderLaunch` arms of `handleHostEvent`
    // and `handleGuestEvent`, `matchPairing` ONLY by their `matchStart` arms,
    // and neither flow writes the other's field. They diverge on a future third
    // `draft-match` flow — a positive "this IS a Commander game" then fails safe
    // by doing nothing, while an absence test would silently start tearing that
    // flow down.
    //
    // Read through `get()` at call time, never from a render: the decision
    // belongs to the press.
    if (!get().commanderLaunch) return;
    // `leave` clears `commanderLaunch` through `disposeMatchAdapter`, and a
    // caller that navigates before it settles renders one frame of the stale
    // waiting state — which is why this resolves rather than returning void.
    await get().leave(false);
  },

  recoverDraftMatch: (gameId, signal) => captureDraftMatchDeparture(signal, async (rememberLaunch) => {
    if (!gameId.startsWith("draft-match-") || signal.aborted) return { status: "unavailable" };
    const responder = draftCloseResponders.get(gameId);
    const launch = get().matchPairing;
    if (responder && (!launch || draftMatchGameId(launch) !== gameId
      || (launch.type !== "Bot" && launch.roomAdmission?.binding.lifetime === responder.lifetime))) {
      return responder.outcome;
    }
    const attached = get().matchAdapter;
    if (attached) {
      // Asked of this pod's own game only: below, its own pairing is refused by
      // the start itself, and another seat's match may replace a closing pod.
      if (refusesStartOnClosingPod()) return { status: "unavailable" };
      const runtime = useGameStore.getState();
      return runtime.gameId === gameId && runtime.adapter === attached && runtime.gameState ? { status: "started", gameId } : { status: "unavailable" };
    }
    let generation = lifecycleGeneration;
    let ownerGeneration = draftOwnerGeneration;
    const isCurrent = () => !signal.aborted
      && lifecycleGeneration === generation && draftOwnerGeneration === ownerGeneration;
    const captureInstalledOwner = () => {
      generation = lifecycleGeneration;
      ownerGeneration = draftOwnerGeneration;
    };
    const matchesRoute = () => {
      const { matchPairing, seatIndex } = get();
      return matchPairing && seatIndex !== null && isDraftRoomLaunchForRoute(matchPairing, gameId, seatIndex);
    };
    if (activeWorkspaceAdapter() && matchesRoute()) {
      rememberLaunch(launch);
      return get().startMatchAttempt(signal);
    }
    const guest = inspectActiveDraftGuest();
    if (guest.type === "present") {
      if (isGuestSeatClosing(guest.capture)) {
        set({ error: DRAFT_ENDING_ERROR });
        return { status: "unavailable" };
      }
      const owner = await loadDraftGuestSession(guest.meta.hostPeerId, guest.meta);
      if (!owner || !isCurrent()) return { status: "unavailable" };
      const retained = await loadDraftRoomLaunch(owner, gameId);
      if (!isCurrent()) return { status: "unavailable" };
      rememberLaunch(retained);
      if (retained?.type === "HumanGuest" && !installedDraftOwner) {
        set((state) => ({ ...matchStartState(state, retained), seatIndex: owner.seatIndex }));
        return get().startMatchAttempt(signal, { seat: owner, source: "retainedGuest" });
      }
      const deadline = AbortSignal.any([signal, AbortSignal.timeout(30_000)]);
      let acknowledgedMatch: Promise<DraftMatchRecoveryOutcome> | undefined;
      const destination = draftMatchDestinations.get(signal);
      if (destination && retained) {
        destination.onGuestReconnected = (joined) => {
          const current = inspectActiveDraftGuest();
          const { seatIndex, matchPairing } = get();
          const pairing = matchPairing ?? retained;
          if (deadline.aborted || installedDraftOwner !== joined || current.type !== "present"
            || !joined.standsOn || !sameActiveDraftGuestCapture(joined.standsOn, current.capture)
            || current.meta.hostPeerId !== owner.hostPeerId || current.meta.capabilityId !== owner.capabilityId
            || joined.adapter.draftToken !== owner.draftToken || seatIndex !== owner.seatIndex
            || !isDraftRoomLaunchForRoute(pairing, gameId, seatIndex)) return;
          destination.onGuestReconnected = undefined;
          if (!matchPairing) set((state) => matchStartState(state, pairing, state.phase));
          rememberLaunch(pairing);
          // Install the attempt in the ACK's dispatch. A queued departure
          // can retire the coordinator before resumeDraft settles.
          acknowledgedMatch = get().startMatchAttempt(signal, { seat: owner, source: "reconnectAck" });
        };
      }
      const resumed = await get().resumeDraft({ signal: deadline, ownerSignal: signal });
      if (destination) destination.onGuestReconnected = undefined;
      if (acknowledgedMatch) return acknowledgedMatch;
      if (resumed !== "resumed" || installedDraftOwner?.role !== "guest") return { status: "unavailable" };
      captureInstalledOwner();
      const current = inspectActiveDraftGuest();
      const standing = installedDraftOwner.standsOn;
      if (current.type !== "present" || !standing
        || current.meta.hostPeerId !== owner.hostPeerId
        || (owner.capabilityId !== undefined && current.meta.capabilityId !== owner.capabilityId)
        || !sameActiveDraftGuestCapture(standing, current.capture)) return { status: "unavailable" };
      const { matchPairing, seatIndex } = get();
      if (!deadline.aborted && retained && !matchPairing && seatIndex !== null
        && isDraftRoomLaunchForRoute(retained, gameId, seatIndex)) {
        // Publish the room identity before its endpoint can receive events.
        // The coordinator's reconnect view still controls the pod screen.
        set((state) => matchStartState(state, retained, state.phase));
      }
      if (!matchesRoute()) {
        const reachedRoute = new Promise<void>((resolve) => {
          const unsubscribe = useMultiplayerDraftStore.subscribe(() => {
            if (isCurrent() && !matchesRoute()) return;
            unsubscribe();
            resolve();
          });
          if (deadline.aborted) unsubscribe();
          else deadline.addEventListener("abort", unsubscribe, { once: true });
        });
        try {
          await settleOnAbort(reachedRoute, deadline);
        } catch (error) {
          if (deadline.aborted) return { status: "unavailable" };
          throw error;
        }
      }
      if (!isCurrent() || deadline.aborted) return { status: "unavailable" };
      rememberLaunch(get().matchPairing);
      return get().startMatchAttempt(signal);
    }
    const stored = loadActiveDraftPod();
    if (!stored) return { status: "unavailable" };
    const { pod: meta, loaded: persisted } = await resolveActiveDraftPod(stored, loadDraftHostSession);
    if (meta.kind !== "Premier" && meta.kind !== "Sealed") return { status: "unavailable" };
    if (!isCurrent() || persisted.type !== "admitted" || !persisted.session.matchLaunches?.some(({ launch, seat }) =>
      seat === 0 && isDraftRoomLaunchForRoute(launch, gameId, seat))) return { status: "unavailable" };
    const outcome = await get().resumeHostedDraft({
      isCurrent: () => {
        if (!isCurrent()) return false;
        const current = loadActiveDraftPod()?.id;
        return current === stored.id || current === meta.id;
      },
      onCommitted: captureInstalledOwner,
      config: {
        poolInput: persisted.session.poolInput,
        kind: meta.kind,
        podSize: meta.podSize,
        hostDisplayName: meta.hostDisplayName,
        tournamentFormat: meta.tournamentFormat,
        podPolicy: meta.podPolicy,
        persistenceId: meta.id,
        preferredRoomCode: meta.roomCode,
        recovery: { session: persisted.session },
        signal,
      },
    });
    return outcome === "resumed" && isCurrent() && matchesRoute() ? get().startMatchAttempt(signal) : { status: "unavailable" };
  }),

  startMatch: async (signal) => {
    // A native seat's game is installed on its accepted `GameStarted`; before then there is none to open.
    const native = installedNative();
    if (native) {
      const match = nativeMatch;
      if (
        match === null
        || match.owner !== native
        || match.state !== "installed"
        || get().nativeMatchSeat?.gameId !== match.gameId
      ) {
        return null;
      }
      if (refusesStartOnClosingPod()) return null;
      // The announced match takes the owner past the pod page, whose route
      // ends as the game opens.
      handNativeOwnerToMatch(native);
      return match.gameId;
    }
    const result = await get().startMatchAttempt(signal);
    return result.status === "started" ? result.gameId : null;
  },

  startMatchAttempt: async (signal, recovery) => {
    const { matchPairing, matchAdapter } = get();
    if (!matchPairing) return { status: "unavailable" };
    // Read before this attempt's first await: a mode picked while the load is
    // in flight is newer than the one the saved board carries.
    const heldPriorityMode = priorityModeAtLoadStart();
    const gameId = draftMatchGameId(matchPairing);
    const responder = draftCloseResponders.get(gameId);
    if (responder && matchPairing.type !== "Bot"
      && responder.lifetime === matchPairing.roomAdmission?.binding.lifetime) return responder.outcome;
    if ([...pendingCloseResponders].some((attempt) => !attempt.abort.signal.aborted
      && sameMatchAttempt(attempt.launch, matchPairing))) return { status: "unavailable" };
    // Asked before the running game and the storage block: a pod being closed opens neither.
    if (refusesStartOnClosingPod()) return { status: "unavailable" };
    if (matchAdapter) return { status: "started", gameId };
    // CR 100.2b + CR 702.139b: the match runs under the pod's own resolved
    // minimum deck size (a Cube may configure other than 40), which the
    // engine's "minimum deck size" companion condition reads.
    const matchFormatConfig = draftSessionFormatConfig(
      DRAFT_MATCH_FORMAT_CONFIG,
      (matchPairing.type === "Bot" ? undefined : matchPairing.roomAdmission?.binding.minimumDeckSize)
        ?? get().view?.min_deck_size,
    );
    // A pod session already detached has no pod left to host or report this match.
    if (!activeWorkspaceAdapter() && recovery?.source !== "retainedGuest") return { status: "unavailable" };
    // A host that has lost its storage authority cannot keep this match's result, so it opens no room.
    if (installedDraftOwner?.role === "host" && isCurrentOwnerBlocked()) return { status: "unavailable" };
    if (matchStartInFlight && sameMatchAttempt(matchStartInFlight.launch, matchPairing)
      && !matchStartInFlight.abort.signal.aborted) return { status: "unavailable" };

    if (signal?.aborted) return { status: "unavailable" };
    abandonMatchStart();
    const abort = new AbortController();
    const owner = installedDraftOwner;
    const handle: MatchStart = {
      launch: matchPairing, abort, route: signal, podIdentity: responderPodIdentity(owner),
    };
    const abortAttempt = () => {
      if (!pendingCloseResponders.has(handle)) abort.abort(signal?.reason);
    };
    signal?.addEventListener("abort", abortAttempt, { once: true });
    matchStartInFlight = handle;
    // What this attempt built, released by the catch: the bare room or peer until an adapter owns it.
    let unowned: { destroy: () => void } | undefined;
    let built: { adapter: EngineAdapter; release: () => void } | undefined;
    let controller: GameLoopController | undefined;
    const generation = lifecycleGeneration;
    const isCurrent = () => !abort.signal.aborted && (pendingCloseResponders.has(handle)
      || (lifecycleGeneration === generation && matchStartInFlight === handle
        && (installedDraftOwner === owner || (installedDraftOwner === null && handle.coordinatorDeparted))));
    const assertCurrent = () => {
      abort.signal.throwIfAborted();
      if (!isCurrent()) throw new Error("Draft match attempt was superseded");
    };
    try {
      const draftRoom = matchPairing.type === "Bot" ? undefined : matchPairing.roomAdmission;
      const endpoint = draftRoom?.binding.hostEndpoint;
      if (draftRoom && !isDraftRoomHostEndpoint(endpoint)) throw new Error("Draft room has no verified host endpoint");
      let guestOwner: Awaited<ReturnType<typeof loadDraftGuestSession>> = null;
      if (draftRoom) {
        const kind = get().view?.kind;
        if ((kind && !ordinaryP2PDraftRoute(kind, matchPairing.matchConfig))
          || !isDraftRoomLaunchForSeat(matchPairing, get().seatIndex ?? -1)) {
          throw new Error("Draft room does not match the installed seat");
        }
        if (recovery?.source === "reconnectAck") {
          guestOwner = recovery.seat;
        } else if (owner?.role === "guest" || recovery) {
          const active = inspectActiveDraftGuest();
          if (active.type === "present" && (owner?.role !== "guest"
            || (owner.standsOn && sameActiveDraftGuestCapture(owner.standsOn, active.capture)))) {
            guestOwner = await loadDraftGuestSession(active.meta.hostPeerId, active.meta);
          }
          assertCurrent();
          if (!guestOwner || (recovery && (
            recovery.seat.capabilityId !== guestOwner.capabilityId || recovery.seat.draftToken !== guestOwner.draftToken
          ))) throw new Error("Draft room has no retained owner capability");
        }
        if (guestOwner) {
          await saveDraftRoomLaunch(guestOwner, gameId, matchPairing);
          assertCurrent();
        }
      }
      if (recovery?.source === "retainedGuest" && (!draftRoom || matchPairing.type !== "HumanGuest")) {
        return { status: "unavailable" };
      }
      // Presentation choices are local. The room roster supplies the accepted copies.
      const artSnapshot = captureSubmissionArtPreferences();
      const { presentation, localSleeve } = captureSeatSleeve();
      if (matchPairing.type !== "HumanGuest") activateOwnGameSleeve(gameId, 0, localSleeve);
      let runtime: {
        adapter: EngineAdapter;
        initResult: SubmitResult;
        mode: "ai" | "online";
        /** Set only when this attempt commits a resumed board, never a fresh pregame. */
        load?: LoadedReturnModeAdoption;
      };
      if (matchPairing.type === "HumanHost") {
        // Lower seat# hosts the match (D-09).
        const [{ hostRoom }, { P2PHostAdapter }] = await Promise.all([
          import("../network/connection"),
          import("../adapter/p2p-adapter"),
        ]);

        assertCurrent();
        // The endpoint can buffer a challenge while the session hint is pending.
        const draftRoomClock = draftRoom ? { monotonic: performance.now(), wall: Date.now() } : undefined;
        const host = await hostRoom(abort.signal, {
          preferredRoomCode: endpoint?.roomId ?? matchPairing.matchRoomCode,
          bufferGuestFirstFrame: Boolean(draftRoom),
        });
        unowned = host;
        assertCurrent();
        const prepareHostDeck = async () => ({
          ...matchPairing.deckPayload,
          player: await submitDeckList({ ...matchPairing.deckPayload.player, ...presentation }, artSnapshot),
        });
        // Speculatively prepare a new deck on a miss. The adapter decides
        // whether it needs that deck after claiming the reserved room.
        const hint = draftRoom && await loadDraftRoomHostSessionStrict(gameId).catch(() => null);
        assertCurrent();
        const prepared = hint ? undefined : prepareHostDeck();
        void prepared?.catch(() => {});
        const hostDeckData = draftRoom ? matchPairing.deckPayload : await prepared;
        assertCurrent();

        const matchAdapter = new P2PHostAdapter(
          hostDeckData,
          host.peer,
          host.onGuestConnected,
          2, // 1v1 match
          matchFormatConfig,
          matchPairing.matchConfig,
          undefined,
          undefined,
          undefined,
          undefined,
          draftRoom ? {
            gameId, roomCode: matchPairing.matchRoomCode,
            prepareDraftHostDeck: () => prepared ?? prepareHostDeck(),
            draftRoomClock,
          } : undefined,
          undefined,
          {
            onConcede: (concedingGamePlayer) => get().reportActiveMatchConcession(concedingGamePlayer),
          },
          matchPairing.roomAdmission,
        );
        // Historical rooms end with the failed attempt. Reserved rooms keep
        // their authority until explicit leave or settlement.
        let teardown: Promise<void> | undefined;
        let released = false;
        built = {
          adapter: matchAdapter,
          release: () => {
            if (released || teardown) return;
            released = true;
            if (draftRoom) matchAdapter.dispose();
            else void matchAdapter.terminateGame().catch(() => {});
          },
        };
        abort.signal.addEventListener("abort", built.release, { once: true });
        if (draftRoom) handle.terminate = () => teardown ??= matchAdapter.terminateGame().finally(() => matchAdapter.dispose());
        unowned = undefined;

        let resolveRoomFull!: () => void;
        const roomFull = new Promise<void>((resolve, reject) => {
          resolveRoomFull = resolve;
          abort.signal.addEventListener("abort", () => reject(abort.signal.reason), { once: true });
        });
        void roomFull.catch(() => {});
        matchAdapter.onEvent((event) => {
          if (event.type === "roomFull") {
            resolveRoomFull();
          }
          if (event.type === "stateChanged") {
            processRemoteUpdate(event.snapshot, event.events, event.logEntries).catch((err) => {
              // A rejected delivery is otherwise gone and the screen freezes
              // on the previous state — surface it and re-sync immediately.
              debugLog(`draft-match remote update failed: ${err instanceof Error ? err.message : String(err)}`);
              resyncFromAdapterSafely("delivery rejected");
            });
          }
          if (event.type === "stateChanged") {
            const wf = event.snapshot.state?.waiting_for;
            if (!wf) return;

            if (wf.type === "GameOver") {
              // Match is complete — report result to pod host
              const winnerSeat = winnerSeatForLaunch(matchPairing, wf.data.winner);
              void get().reportMatchResult(matchPairing.matchId, winnerSeat);
            } else if (wf.type === "BetweenGamesSideboard") {
              // Between games in Bo3 — bridge to draft pod host for sideboard orchestration.
              const score = wf.data.score;
              const gameNumber = wf.data.game_number;
              // Determine loser: the player whose wins are fewer
              const loserSeat = score.p0_wins > score.p1_wins
                ? matchPairing.opponentSeat
                : score.p1_wins > score.p0_wins
                  ? matchPairing.localSeat
                  : null; // draw
              const host = installedHost();
              if (host) {
                host.handleMatchBetweenGames(
                  matchPairing.matchId,
                  gameNumber,
                  score,
                  loserSeat,
                  matchPairing.localSeat,
                  matchPairing.opponentSeat,
                );
              } else {
                installedGuest()?.handleMatchBetweenGames(
                  matchPairing.matchId,
                  gameNumber,
                  score,
                  loserSeat,
                );
              }
              // Also transition the host's own UI to betweenGames
              get().handleBetweenGamesPrompt({
                matchId: matchPairing.matchId,
                gameNumber,
                score,
                loserSeat,
                timerMs: 0, // Host determines timer internally via podPolicy
              });
            }
          }
          if (event.type === "gameOver") {
            // Connection-level failure — report as match loss
            const winnerSeat = winnerSeatForLaunch(matchPairing, event.winner);
            void get().reportMatchResult(matchPairing.matchId, winnerSeat);
          }
        });

        await matchAdapter.initialize();
        if (draftRoom && matchAdapter.isDraftRoomUnavailable()) {
          assertCurrent();
          if (!matchAdapter.isDraftRoomClosed()) {
            built.release();
            return { status: "unavailable" };
          }
          const release = built.release;
          abort.signal.removeEventListener("abort", release);
          const lifetime = draftRoom.binding.lifetime;
          const cleanup = guestOwner?.capabilityId ? { capabilityId: guestOwner.capabilityId, gameId, lifetime } : undefined;
          const outcome: ClosedDraftMatch = { status: "closed", ...(cleanup ? { cleanup } : {}) };
          const registration = {
            lifetime,
            podIdentity: handle.podIdentity,
            outcome,
            finish: () => {
              if (draftCloseResponders.get(gameId) !== registration) return;
              draftCloseResponders.delete(gameId);
              release();
            },
          };
          draftCloseResponders.get(gameId)?.finish();
          draftCloseResponders.set(gameId, registration);
          handle.finishClose = registration.finish;
          void matchAdapter.waitForDraftRoomCloseDelivery().then(registration.finish, registration.finish);
          return outcome;
        }
        if (pendingCloseResponders.has(handle)) {
          built.release();
          return { status: "unavailable" };
        }
        // A reserved room's saved board is a LOAD; the room's fresh pregame is not.
        const resumed = draftRoom ? await matchAdapter.resumeRestoredGameState() : null;
        if (!resumed) await roomFull;
        runtime = {
          adapter: matchAdapter,
          initResult: resumed ? { events: [] } : await matchAdapter.startPregameGame(),
          mode: "online",
          ...(resumed ? { load: { seat: 0, held: heldPriorityMode } } : {}),
        };
      } else if (matchPairing.type === "HumanGuest") {
        // Higher seat# joins as guest.
        const [connection, { P2PGuestAdapter }] = await Promise.all([
          import("../network/connection"),
          import("../adapter/p2p-adapter"),
        ]);

        const tokenKey = draftRoom && guestOwner
          ? `${guestOwner.capabilityId}:${gameId}:${draftRoom.binding.lifetime}` : undefined;
        const existing = tokenKey ? await loadP2PSessionStrict(tokenKey) : null;
        if (existing && existing.playerId !== 1) throw new Error("Retained game token does not match the draft seat");
        // A retained token rejoins the saved game: the board `installMatchRuntime`
        // commits is the `reconnect_ack` one (p2p-adapter `initializeGame()`
        // settles on it after caching its state), so this is a load. A fresh
        // join's `game_setup` board is not.
        const rejoined = existing?.playerToken ? existing : null;
        assertCurrent();
        const { conn, peer, destroyPeer } = await connection.joinRoom(
          endpoint?.roomId ?? matchPairing.matchRoomCode,
          abort.signal,
        );
        unowned = { destroy: destroyPeer };
        const { acceptedRegistration: _registration, ...deck } = matchPairing.localDeck;
        const localDeck = await submitDeckList({ ...deck, ...presentation }, artSnapshot);
        abort.signal.throwIfAborted();

        const matchAdapter = new P2PGuestAdapter(
          {
            player: localDeck,
          },
          peer,
          endpoint ? connection.peerIdForRoom(endpoint.roomId) : conn.peer,
          conn,
          existing?.playerToken,
          undefined,
          matchPairing.roomAdmission?.credential,
          tokenKey,
          existing?.authority,
          true,
          draftRoom ? { playerId: 1, binding: draftRoom.binding } : undefined,
        );
        built = { adapter: matchAdapter, release: () => matchAdapter.dispose() };
        unowned = undefined;

        matchAdapter.onEvent((event) => {
          if (event.type === "playerIdentity" && !abort.signal.aborted) {
            activateOwnGameSleeve(gameId, event.playerId, localSleeve);
          }
          if (event.type === "stateChanged") {
            processRemoteUpdate(event.snapshot, event.events, event.logEntries).catch((err) => {
              // A rejected delivery is otherwise gone and the screen freezes
              // on the previous state — surface it and re-sync immediately.
              debugLog(`draft-match remote update failed: ${err instanceof Error ? err.message : String(err)}`);
              resyncFromAdapterSafely("delivery rejected");
            });
          }
          if (event.type === "stateChanged") {
            const wf = event.snapshot.state?.waiting_for;
            if (!wf) return;

            if (wf.type === "GameOver") {
              // Guest reports as backup (host's report is authoritative)
              const winnerSeat = winnerSeatForLaunch(matchPairing, wf.data.winner);
              void get().reportMatchResult(matchPairing.matchId, winnerSeat);
            }
            // BetweenGamesSideboard: guest receives sideboard prompt via draft pod channel
            // (handled by bo3SideboardPrompt event from P2PDraftGuest), not here.
          }
          if (guestOwner && draftRoom && (event.type === "terminalResult" || (event.type === "gameOver" && event.roomClosed))) {
            void clearDraftRoomLaunch(guestOwner, gameId, draftRoom.binding.lifetime).catch(console.warn);
            if (tokenKey) void clearP2PSession(tokenKey);
          }
          if (event.type === "gameOver" && (!draftRoom || event.roomClosed)) {
            // Connection failure — report as match loss
            const winnerSeat = winnerSeatForLaunch(matchPairing, event.winner);
            void get().reportMatchResult(matchPairing.matchId, winnerSeat);
          }
        });

        await matchAdapter.initialize();
        runtime = {
          adapter: matchAdapter,
          initResult: await settleOnAbort(matchAdapter.initializeGame(), abort.signal),
          mode: "online",
          ...(rejoined ? { load: { seat: rejoined.playerId, held: heldPriorityMode } } : {}),
        };
      } else {
        const { WasmAdapter } = await import("../adapter/wasm-adapter");
        const [player, opponent, aiDecks] = await Promise.all([
          submitDeckList({ ...matchPairing.deckPayload.player, ...presentation }, artSnapshot),
          submitDeckList(matchPairing.deckPayload.opponent, artSnapshot),
          Promise.all(matchPairing.deckPayload.ai_decks.map((deck) => submitDeckList(deck, artSnapshot))),
        ]);
        abort.signal.throwIfAborted();
        const matchAdapter = new WasmAdapter();
        built = { adapter: matchAdapter, release: () => matchAdapter.dispose() };
        // #7920: a bot match installs no transport-side whole-match concede,
        // so the menu's Concede was refused as unbound. Bind the capability
        // to a plain game-level Concede for the local seat (game player 0 —
        // the DRAFT_BOT_AI_SEAT authority): CR 104.3a ends the game as a
        // loss, the game-over screen's existing pod effect settles the match,
        // and "Back to pod" returns to the standings with any next round
        // intact.
        matchAdapter.bindMatchConcede(() => {
          void dispatchAction({ type: "Concede", data: { player_id: 0 } })
            .catch((err) => {
              console.error("[multiplayerDraftStore] bot-match concede failed:", err);
            });
        });
        await matchAdapter.initialize();
        abort.signal.throwIfAborted();
        const registrations = player.acceptedRegistration || opponent.acceptedRegistration
          ? [player.acceptedRegistration ?? null, opponent.acceptedRegistration ?? null]
          : undefined;
        const initResult = await matchAdapter.initializeGame(
          { ...matchPairing.deckPayload, player, opponent, ai_decks: aiDecks },
          matchFormatConfig,
          2,
          matchPairing.matchConfig,
          undefined,
          undefined,
          registrations,
        );
        runtime = { adapter: matchAdapter, initResult, mode: "ai" };
      }
      assertCurrent();
      controller = await installMatchRuntime(
        gameId, runtime.adapter, runtime.initResult, runtime.mode, abort.signal, runtime.load,
      );
      assertCurrent();
      if (handle.coordinatorDeparted) {
        // Recovery committed after the coordinator retired. The game route
        // now owns teardown of this exact runtime.
        const adapter = runtime.adapter;
        const matchController = controller;
        signal?.addEventListener("abort", () => {
          if (get().matchAdapter === adapter) {
            disposeMatchAdapter(set);
            set(initialState);
          } else if (useGameStore.getState().adapter === adapter) {
            disposeCapturedMatchRuntime(adapter, matchController);
          }
        }, { once: true });
      }
      set({ matchAdapter: runtime.adapter, phase: "matchInProgress" });
      return { status: "started", gameId };
    } catch (err) {
      unowned?.destroy();
      disposeCapturedMatchController(controller ?? null);
      if (built) {
        clearInstalledGameRuntime(built.adapter);
        built.release();
      }
      if (!isCurrent()) return { status: "unavailable" };
      console.error("[multiplayerDraftStore] startMatch failed:", err);
      set({ error: err instanceof Error ? err.message : String(err) });
      return { status: "unavailable" };
    } finally {
      signal?.removeEventListener("abort", abortAttempt);
      if (built) abort.signal.removeEventListener("abort", built.release);
      pendingCloseResponders.delete(handle);
      if (matchStartInFlight === handle) matchStartInFlight = null;
    }
  },

  reportMatchResult: (matchId, winnerSeat) => {
    const { role, matchPairing } = get();
    if (!matchPairing || matchPairing.matchId !== matchId) return Promise.resolve();
    if (matchPairing.binding.matchAuthoritySeat !== matchPairing.localSeat) return Promise.resolve();
    return (async () => {
      const existing = await loadDraftSettlementOutbox(matchPairing.binding);
      const settlement: DraftMatchSettlement = existing ?? {
        binding: matchPairing.binding,
        receiptId: crypto.randomUUID(),
        winnerSeat,
      };
      await saveDraftSettlementOutbox(settlement);
      const host = installedHost();
      const guest = installedGuest();
      if (role === "host" && host) {
        await host.submitMatchSettlement(settlement);
        await clearDraftSettlementOutbox(matchPairing.binding);
      } else if (role === "guest" && guest) {
        guest.sendMatchSettlement(settlement);
      }
    })();
  },

  reportActiveMatchGameResult: async (gameWinner) => {
    const { matchPairing, reportMatchResult } = get();
    if (!matchPairing) return;
    await reportMatchResult(
      matchPairing.matchId,
      winnerSeatForGameResult(matchPairing, gameWinner),
    );
  },

  reportActiveMatchConcession: async (concedingGamePlayer = 0) => {
    const { matchPairing, reportMatchResult } = get();
    if (!matchPairing) return;
    await reportMatchResult(
      matchPairing.matchId,
      seatForLaunchGamePlayer(matchPairing, concedingGamePlayer === 0 ? 1 : 0),
    );
  },

  advanceRound: () => {
    const native = installedNative();
    if (native) {
      if (native.participant !== "host") return;
      void runNativeHostCommand(set, native, () => native.adapter.advanceRound());
      return;
    }
    const host = installedHost();
    if (!host) return;
    void host.advanceRound();
  },

  overrideMatchResult: (matchId, winnerSeat) => {
    const native = installedNative();
    if (native) {
      if (native.participant !== "host") return;
      void runNativeHostCommand(set, native, () => native.adapter.overrideMatchResult(matchId, winnerSeat));
      return;
    }
    const host = installedHost();
    if (!host) return;
    void host.overrideMatchResult(matchId, winnerSeat);
  },

  replaceSeatWithBot: (seat) => {
    const native = installedNative();
    if (native) {
      if (native.participant !== "host") return;
      void runNativeHostCommand(set, native, () => native.adapter.replaceSeatWithBot(seat));
      return;
    }
    const host = installedHost();
    if (!host) return;
    void host.replaceSeatWithBot(seat);
  },

  submitSideboard: (matchId, mainDeck, sideboard) => {
    const launch = get().matchPairing;
    if (!launch || launch.matchId !== matchId) return;
    const submittedNames = [
      ...mainDeck,
      ...sideboard.flatMap(({ name, count }) => (
        Number.isSafeInteger(count) && count >= 0 ? Array<string>(count).fill(name) : []
      )),
    ];
    const registered = localLaunchDeck(launch);
    if (!sameNameMultiset(submittedNames, [...registered.main_deck, ...registered.sideboard])) {
      set({ error: "Sideboard submission does not match the registered match pool" });
      return;
    }
    void get().submitIntergameCommand({
      type: "SubmitSideboard",
      main: countProjectedNames(mainDeck),
      sideboard,
    });
  },

  choosePlayDraw: (matchId, playFirst) => {
    void matchId;
    void get().submitIntergameCommand({ type: "ChoosePlayDraw", playFirst });
  },

  submitIntergameCommand: async (payload) => {
    const state = get();
    const launch = state.matchPairing;
    const gameNumber = state.sideboardPrompt?.gameNumber ?? state.playDrawPrompt?.gameNumber;
    if (!launch || gameNumber === undefined || state.seatIndex === null) return;
    let controller = intergameControllers.get(launch.matchId);
    if (!controller) {
      controller = new IntergameCommandController(await loadDraftIntergameCommands(launch.matchId));
      controller.recover();
      intergameControllers.set(launch.matchId, controller);
    }
    const command = controller.hold({
      commandId: crypto.randomUUID(), matchId: launch.matchId, gameNumber,
      seat: state.seatIndex, payload, launchPayload: launch, launchDigest: draftIntergameDigest(launch),
    });
    await saveDraftIntergameCommands(launch.matchId, controller.snapshot());
    if (state.role === "host") installedHost()?.submitAuthorized(state.seatIndex, command);
    else installedGuest()?.submitAuthorized(command);
    if (payload.type === "SubmitSideboard") set({ sideboardSubmitted: true });
  },

  submitAuthorized: async (command, acknowledgement) => {
    const state = get();
    const launch = state.matchPairing;
    if (!launch || command.matchId !== launch.matchId || command.launchDigest !== draftIntergameDigest(launch)) return;
    let controller = intergameControllers.get(command.matchId);
    if (!controller) {
      controller = new IntergameCommandController(await loadDraftIntergameCommands(command.matchId));
      controller.recover();
      intergameControllers.set(command.matchId, controller);
    }
    const known = controller.snapshot().find((candidate) => candidate.commandId === command.commandId);
    if (known?.status === "Pending") controller.authorize(command.commandId, acknowledgement);
    else if (!known && command.status === "Authorized") {
      controller = new IntergameCommandController([...controller.snapshot(), command]);
      intergameControllers.set(command.matchId, controller);
    }
    const permit = controller.begin(command.commandId, acknowledgement);
    if (!permit || !consumeIntergamePermit(permit, acknowledgement)) return;
    const adapter = state.matchAdapter as EngineAdapter | null;
    if (!adapter) return;
    // Re-check immediately before crossing the host, guest, native, or WASM sink.
    const actor = launch.type === "HumanGuest" ? 1 : 0;
    try {
      await adapter.submitAction(intergameAction(command.payload), actor);
    } catch (err) {
      if (reportStructuredActionRejection(err) !== "not-structured") {
        const message = err instanceof Error ? err.message : String(err);
        controller.reject(command.commandId, acknowledgement, message);
        await saveDraftIntergameCommands(command.matchId, controller.snapshot());
        if (command.payload.type === "SubmitSideboard") set({ sideboardSubmitted: false });
        return;
      }
      throw err;
    }
    const receipted = controller.receipt(command.commandId, acknowledgement, crypto.randomUUID());
    if (!receipted) return;
    await saveDraftIntergameCommands(command.matchId, controller.snapshot());
    if (state.role === "host") {
      installedHost()?.submitAuthorized(state.seatIndex!, receipted);
    } else {
      installedGuest()?.acknowledgeAuthorized(commandAcknowledgement(receipted), receipted.receiptId!);
    }
  },

  handleBetweenGamesPrompt: (prompt) => {
    const state = get();
    // A guest that refused its draft's FIFO or Review view has lost its host:
    // it stays on the translated error view, not the between-games window.
    if (state.role === "guest" && state.guestRecoveryFailure?.kind === "incompatible" && state.guestRecoveryFailure.code !== undefined) return;
    const source = state.intergameWorkspaceState ?? state.submittedWorkspaceState;
    const launch = state.matchPairing;
    const view = state.view;
    let intergameWorkspaceState: DraftWorkspaceState | null = null;
    let error = state.error;
    if (source && launch && view) {
      const candidate = reconcileDraftWorkspace(cloneWorkspace(source), view).workspace;
      const partition = projectWorkspacePartition(candidate, view.pool);
      const registered = localLaunchDeck(launch);
      if (sameNameMultiset(
        [...partition.mainDeck, ...partition.sideboard],
        [...registered.main_deck, ...registered.sideboard],
      )) {
        intergameWorkspaceState = candidate;
      } else {
        error = "Submitted deck partition does not match the registered match pool";
      }
    }
    set({
      phase: "matchInProgress",
      intergameWorkspaceState,
      error,
      sideboardPrompt: {
        matchId: prompt.matchId,
        gameNumber: prompt.gameNumber,
        score: prompt.score,
        loserSeat: prompt.loserSeat,
        timerMs: prompt.timerMs,
      },
      sideboardSubmitted: false,
      playDrawPrompt: null,
      timerRemainingMs: prompt.timerMs > 0 ? prompt.timerMs : null,
    });
  },

  leave: (preserveRecovery = false, cleanup) => whileOwnerCloses(async () => {
    // Moved as the leave begins, before any await, so an exit reads its own
    // leave's generation right after calling it.
    draftOwnerGeneration += 1;
    const startingHost = !installedDraftOwner
      && startingHostSettlement !== null
      && startingHostSettlement.epoch === draftAdapterEpoch
      && startingHostSettlement.generation === lifecycleGeneration
      ? startingHostSettlement
      : null;
    // Then, before any read or await: every attempt that has not installed an
    // owner ends here, whether it is still reading, allocating or waiting for
    // its predecessor's teardown. The installed owner is this leave's own.
    supersedeProvisionalOwners();
    // With nothing installed, this new epoch also supersedes a start that has
    // already retired its predecessor and is waiting for its teardown.
    if (!installedDraftOwner) advanceDraftAdapterEpoch("ended");
    // Fenced against a newer `hostDraft`/`joinDraft` that opened while this
    // call was awaiting: each `await` below can run long enough (the
    // Commander termination flush; the guest leave-ack, up to
    // `LEAVE_ACK_TIMEOUT_MS`) for a replacement session to already be live by
    // the time it returns, and a stale `leave` must not tear that one down.
    const epoch = draftAdapterEpoch;
    // A successor's start or handoff aborts this, settling the wait below: the
    // left owner is no longer this tab's to wait for.
    const replaced = ownerReplaced.signal;
    // Taken before any await, so a newer session or a route abort that
    // detaches this host while `leave` waits still ends it
    // (`tearDownHostAdapter`).
    const owner = installedDraftOwner;
    const guestOwner = !preserveRecovery && owner?.role === "guest" ? owner : null;
    const generation = draftOwnerGeneration;
    const pending: GuestLeave | undefined = guestOwner
      ? pendingGuestLeaves.get(guestOwner) ?? { departed: false, rooms: new Map() }
      : undefined;
    if (guestOwner && pending) pendingGuestLeaves.set(guestOwner, pending);
    const isCurrent = () => generation === draftOwnerGeneration
      && (epoch === draftAdapterEpoch || pending?.departed === true);
    // A terminal screen can join room cleanup even after the guest owner has retired.
    const terminalCleanup = !preserveRecovery && cleanup && completingRoomLeaves.get(roomLeaveKey(cleanup));
    const podIdentity = responderPodIdentity(owner);
    const pendingResponders = [...pendingCloseResponders].filter((attempt) => attempt.podIdentity === podIdentity);
    const closeResponders = podIdentity === undefined ? [] : [...draftCloseResponders.values()]
      .filter((responder) => responder.podIdentity === podIdentity);
    const guest = !preserveRecovery && owner?.role !== "host" ? inspectActiveDraftGuest() : null;
    const capabilityId = guest?.type === "present" && guestOwner?.standsOn
      && sameActiveDraftGuestCapture(guestOwner.standsOn, guest.capture) ? guest.capture.capabilityId : null;
    const cleanupCandidate = cleanup && cleanup.capabilityId === capabilityId ? cleanup : undefined;
    if (owner?.role === "host" && !preserveRecovery) leftHostAdapters.set(owner.adapter, owner.persistenceId);
    // Captured before any await, for `disposeCapturedMatchRuntime` on the
    // early-return arms below: exactly the match runtime THIS call's own
    // session owns right now, before a newer `hostDraft`/`joinDraft` can have
    // cleared the store's `matchAdapter` field out from under it.
    const ownedMatchAdapter = get().matchAdapter;
    const ownedMatchController = activeMatchController;
    const launch = get().matchPairing;
    const admission = launch?.type === "Bot" ? undefined : launch?.roomAdmission;
    // The pod's match ends before any await too: a start past its guard would
    // otherwise open its game while the stored seat below is read.
    const endMatch = !preserveRecovery && admission
      ? (matchStartInFlight?.terminate?.() ?? (launch?.type === "HumanHost"
        ? (ownedMatchAdapter as P2PHostAdapter | null)?.terminateGame() : undefined))?.catch(console.warn)
      : undefined;
    abandonMatchStart();
    // Capture room authority before any read can race coordinator departure.
    // Validation belongs to the room intent and may finish after navigation.
    const draftToken = guestOwner?.adapter.draftToken;
    const seatIndex = guestOwner?.adapter.seatIndex;
    if (pending && !pending.completion && capabilityId && draftToken && seatIndex != null) {
      if (admission && launch && launch.localSeat === seatIndex) {
        const room = { capabilityId, gameId: draftMatchGameId(launch), lifetime: admission.binding.lifetime };
        pending.rooms.set(roomLeaveKey(room), { room, validated: Promise.resolve(true) });
      }
      if (cleanupCandidate && guest?.type === "present") {
        const validated = (async () => {
          const saved = await loadDraftGuestSession(guest.meta.hostPeerId, guest.meta);
          const seat = saved ?? { capabilityId, draftToken, seatIndex };
          if (seat.capabilityId !== capabilityId || seat.draftToken !== draftToken) return false;
          const retained = await loadDraftRoomLaunch(seat, cleanupCandidate.gameId);
          return retained?.roomAdmission?.binding.lifetime === cleanupCandidate.lifetime;
        })();
        pending.rooms.set(roomLeaveKey(cleanupCandidate), { room: cleanupCandidate, validated });
        await validated;
        if (!isCurrent()) return;
      }
    }

    // FIRST, and before the pod adapters go: a Commander launch or join parked
    // on its own await outlives everything below it. `disposeMatchAdapter` is
    // fenced on a `matchAdapter` that does not exist until the launch has
    // succeeded, and nothing else releases the module-local in-flight handles —
    // so without this the launch guard stays claimed and every later Commander
    // launch in this tab is silently refused. Aborting before the pod adapters
    // are disposed also stops the launch reaching `sendCommanderLaunches` on a
    // session that is about to be torn down.
    await abandonCommanderBringUp();
    await endMatch;
    if (!isCurrent()) {
      disposeCapturedMatchRuntime(ownedMatchAdapter, ownedMatchController);
      return;
    }

    if (owner) {
      while (activeHostInstallations > 0) {
        await settleUnlessReplaced(hostInstallationSettlement, replaced);
        if (!isCurrent()) {
          disposeCapturedMatchRuntime(ownedMatchAdapter, ownedMatchController);
          return;
        }
      }
    }

    const wait = leaveWait(owner, preserveRecovery, cleanup)
      ?? startingHost?.dispose(preserveRecovery)
      ?? null;
    if (wait) await settleUnlessReplaced(wait, replaced);
    const roomCleanup = pending?.completion ?? terminalCleanup;
    if (roomCleanup) await roomCleanup;
    if (!isCurrent()) {
      disposeCapturedMatchRuntime(ownedMatchAdapter, ownedMatchController);
      return;
    }
    for (const responder of closeResponders) responder.finish();
    for (const attempt of pendingResponders) {
      if (attempt.finishClose) attempt.finishClose();
      else attempt.abort.abort();
    }

    beginDraftLifecycle();
    // The pod session has now ended, so its game transport can follow it.
    disposeMatchAdapter(set);

    if (owner && installedDraftOwner === owner) detachInstalledDraftOwner();
    if (installedDraftOwner === null) blockedHostInstallation = null;
    replaceDraftSession(set, { interactionGeneration: nextInteractionGeneration() });
  }, () => get().leave(preserveRecovery, cleanup)),

  reset: () => {
    if (installedDraftOwner?.role === "guest") pendingGuestLeaves.delete(installedDraftOwner);
    draftOwnerGeneration += 1;
    for (const responder of draftCloseResponders.values()) responder.finish();
    redirectedHostDeparture = null;
    for (const attempt of pendingCloseResponders.keys()) attempt.abort.abort();
    blockedHostInstallation = null;
    resetCount += 1;
    beginDraftLifecycle();
    disposeMatchAdapter(set);
    replaceDraftSession(set, { interactionGeneration: nextInteractionGeneration() });
  },
})));

// ── Event handlers ─────────────────────────────────────────────────────

function hostStatusToPhase(status: DraftPodHostStatus): MultiplayerDraftPhase {
  switch (status) {
    case "idle":
      return "idle";
    case "connecting":
      return "connecting";
    case "lobby":
      return "lobby";
    case "drafting":
      return "drafting";
    case "review":
      return "review";
    case "deckbuilding":
      return "deckbuilding";
    case "pairing":
      return "pairing";
    case "matchInProgress":
      return "matchInProgress";
    case "roundComplete":
      return "roundComplete";
    case "complete":
      return "complete";
    case "error":
      return "error";
  }
}

function guestStatusToPhase(status: DraftPodGuestStatus): MultiplayerDraftPhase {
  switch (status) {
    case "idle":
      return "idle";
    case "connecting":
      return "connecting";
    case "lobby":
      return "lobby";
    case "drafting":
      return "drafting";
    case "review":
      return "review";
    case "deckbuilding":
      return "deckbuilding";
    case "matchInProgress":
      return "matchInProgress";
    case "complete":
      return "complete";
    case "kicked":
      return "kicked";
    case "hostLeft":
      return "hostLeft";
    case "error":
      return "error";
  }
}

type SetFn = (
  partial:
    | Partial<MultiplayerDraftState>
    | ((state: MultiplayerDraftState) => Partial<MultiplayerDraftState>),
) => void;

/**
 * The one install a native view takes, from its event or after a command
 * settles: `installEventView`'s (placement, phase, the legacy clock,
 * standings, round, pairings, companion), and on a FIFO view the pause it
 * publishes. While a pick holds the token it installs nothing, as
 * `installEventView` does. A view admitted under a seat attachment that has
 * ended is never installed: the connection-lost screen the `disconnected`
 * event wrote stands until a later attachment's view arrives, whatever
 * command settles after the close.
 */
function installNativeDraftView(view: DraftPlayerView): void {
  if (exclusivePickToken || nativeDraftAttachmentEnded(view)) return;
  installEventView(view);
  // The adapter admits a FIFO view only whole, so its record is the engine's.
  if (view.flow === "FifoAsync") {
    useMultiplayerDraftStore.setState({
      paused: view.status === "Paused",
      pauseReason: view.fifo.state.paused?.reason ?? null,
    });
  }
}

/**
 * After a native command settles, accepted, refused or rejected: the view the
 * adapter displays, when it is not the store's, installed as its event would
 * have installed it, unless the displayed view's attachment has ended
 * (`installNativeDraftView`). A view pushed while a pick held the token
 * reaches the store here; a later displayed view is never replaced by an
 * older result.
 */
function installSettledNativeView(owner: InstalledNativeOwner): void {
  if (!isCurrentNativeOwner(owner)) return;
  const displayed = owner.adapter.currentDraftView;
  if (displayed === null || displayed === useMultiplayerDraftStore.getState().view) return;
  installNativeDraftView(displayed);
}

/**
 * One native host command: a refusal is recorded as its message while the
 * owner is current, and either way the adapter's displayed view is installed,
 * never the command's own result, so a later view is not replaced by it.
 */
async function runNativeHostCommand(
  set: SetFn,
  owner: InstalledNativeOwner,
  send: () => Promise<DraftPlayerView>,
): Promise<void> {
  try {
    await send();
  } catch (error) {
    if (isCurrentNativeOwner(owner)) set({ error: error instanceof Error ? error.message : String(error) });
  }
  installSettledNativeView(owner);
}

function installEventView(view: DraftPlayerView, acceptedDeckOwner?: AcceptedDraftDeckOwner): void {
  if (exclusivePickToken) return;
  const generation = lifecycleGeneration;
  const state = useMultiplayerDraftStore.getState();
  const owner = installedDraftOwner;
  const restored = restoredWorkspace?.generation === lifecycleGeneration ? restoredWorkspace : null;
  restoredWorkspace = null;
  const prepared = prepareEventViewPublication({
    view,
    acceptedDeckOwner,
    baseState: state.workspaceState,
    restoredState: restored ? restored.state : undefined,
    currentDeckRevision: installedDeckRevision,
    seatIndex: owner?.role === "host" ? 0 : state.seatIndex,
    isNative: !owner || owner.role === "native",
    consumePendingNamesOnly: true,
  });
  if (prepared.accepted && acceptedDeckOwner) {
    installedDeckRevision = acceptedDeckOwner;
  }
  installWorkspace({
    view,
    base: prepared.workspace,
    publish: prepared.publish,
    patch: prepared.patch,
  });
  if (prepared.accepted && generation === lifecycleGeneration) {
    saveAcceptedSubmission(prepared.accepted);
  }
}

function handleHostEvent(event: DraftPodHostEvent, set: SetFn, persistProgress = true): void {
  switch (event.type) {
    case "workspaceRestored":
      restoredWorkspace = {
        generation: lifecycleGeneration,
        state: event.workspaceState ? cloneWorkspace(event.workspaceState) : null,
      };
      break;
    case "statusChanged":
      set({ phase: hostStatusToPhase(event.status) });
      if (persistProgress) {
        const activePhase = activePhaseForHostStatus(event.status);
        if (activePhase) saveDraftPodProgress(activePhase);
      }
      break;
    case "roomCreated":
      set({ roomCode: event.roomCode });
      if (persistProgress) updateActiveDraftPod({ roomCode: event.roomCode });
      break;
    case "deckOwnerAccepted":
      installEventView(event.view, event.acceptedDeckOwner);
      break;
    case "viewUpdated":
      {
        installEventView(event.view, event.acceptedDeckOwner);
        if (persistProgress) {
          const activePhase = activePhaseForDraftView(event.view);
          if (activePhase) saveDraftPodProgress(activePhase, event.view);
        }
      }
      break;
    case "lobbyUpdate":
      set({ joined: event.joined, total: event.total, seats: event.seats });
      break;
    case "lobbyFull":
      break;
    case "draftStarted": {
      installEventView(event.view);
      if (persistProgress) {
        const activePhase = activePhaseForDraftView(event.view);
        if (activePhase) saveDraftPodProgress(activePhase, event.view);
      }
      break;
    }
    case "draftComplete":
      set({ phase: "deckbuilding" });
      if (persistProgress) saveDraftPodProgress("deckbuilding");
      break;
    case "allDecksSubmitted":
      // Shape B: a documented no-op. This event fires for EVERY pod kind, so it
      // cannot know where the pod went — a `PostDraftPlay::CompleteImmediately`
      // pod is already `Complete` (draft-core session.rs:902), and writing
      // "pairing" here overwrote the reducer's own answer. The `viewUpdated`
      // that follows establishes BOTH: the phase via `draftViewPresentation`
      // and the persisted record via `activePhaseForPresentation`.
      //
      // The arm itself stays for the reader, not for the compiler: this
      // `switch` returns `void` and has no `default`/`assertNever`, so dropping
      // the case would still compile. Written out, the no-op is a decision on
      // the record; deleted, it reads as an event nobody considered.
      break;
    case "draftPaused":
      set({ paused: true, pauseReason: event.reason });
      break;
    case "draftResumed":
      set({ paused: false, pauseReason: null });
      break;
    case "pairingsGenerated":
      // No `error: null` here. `clearErrorOnPhaseChange` retires the banner one
      // step earlier, when `roundAdvanced` / `statusChanged("pairing")` moves the
      // phase into `pairing` — off `roundComplete` at a round boundary, off
      // `deckbuilding` at round 0 — and it does the same for guests, which this
      // host-only arm never could.
      set({
        phase: "matchInProgress",
        currentRound: event.round,
        pairings: event.pairings,
      });
      if (persistProgress) saveDraftPodProgress("matchInProgress");
      break;
    case "matchStart":
      // A pairing replaced by another match ends the start bound to the old one.
      if (matchStartInFlight && !sameMatchAttempt(matchStartInFlight.launch, event.launch)) abandonMatchStart();
      set((state) => matchStartState(state, event.launch));
      void retryDraftSettlement(event.launch, "host").catch(console.error);
      break;
    case "commanderLaunch":
      // One of the field's two non-null writers; the guest's arm in
      // `handleGuestEvent` is the other, and the field's own doc carries the
      // full enumeration of writers and clearers. The host receives its OWN
      // launch the same way every other live seat does — `sendCommanderLaunches`
      // includes the local seat, `sendToSeat`'s seat-0 arm turns that into a
      // local emit, and `draftPodHostAdapter` re-emits it here. So
      // `launchCommanderGame` must never `set` this field directly.
      //
      // Deliberately UNLIKE `matchStart` above: NO pod phase is written. A
      // Commander launch does not move the pod, which stays `Complete`, and the
      // host must stay on `CompleteView` so step 4's launch-in-flight state and
      // D7's Cancel can render. Writing "matchInProgress" here would overwrite
      // the reducer's own answer — the bug `allDecksSubmitted` documents.
      set({ commanderLaunch: event.launch });
      break;
    case "roundAdvanced":
      disposeMatchAdapter(set);
      // `currentRound` is engine-owned: `viewUpdated` and `pairingsGenerated`
      // both write it from engine state moments later.
      set({ phase: "pairing" });
      if (persistProgress) saveDraftPodProgress("pairing");
      break;
    case "roundComplete":
      disposeMatchAdapter(set);
      break;
    case "matchResultReceived":
      // Informational — standings update comes via viewUpdated
      break;
    case "timerExpired":
      set({ timerRemainingMs: null });
      break;
    case "timerTick":
      // The host's own clock. A guest receives this reading over
      // `draft_timer_sync`; the host has no session to receive it on, so the
      // adapter hands it straight to this store. Without it the host cannot see
      // a countdown that, under a shared stack, takes the pile when it expires.
      set({ timerRemainingMs: event.remainingMs > 0 ? event.remainingMs : null });
      break;
    case "error":
      set({ error: event.message });
      break;
    // Seat events are informational — the lobby update carries the authoritative seat list
    case "seatJoined":
    case "seatReconnected":
    case "seatDisconnected":
    case "seatKicked":
    case "pickReceived":
    case "deckSubmitted":
      break;
    case "bo3SideboardPromptSent":
      // Host UI transition handled by the stateChanged bridge in startMatch.
      break;
    case "bo3BothSideboardsSubmitted":
      // Informational — play/draw prompt or game start follows automatically.
      break;
    case "bo3GameStarted":
      set({ phase: "matchInProgress", sideboardPrompt: null, playDrawPrompt: null, sideboardSubmitted: false });
      if (persistProgress) saveDraftPodProgress("matchInProgress");
      break;
    case "bo3SideboardPrompt":
      useMultiplayerDraftStore.getState().handleBetweenGamesPrompt(event);
      break;
    case "bo3ChoosePlayDraw":
      set({
        playDrawPrompt: {
          matchId: event.matchId,
          gameNumber: event.gameNumber,
          score: event.score,
          timerMs: event.timerMs,
        },
        timerRemainingMs: event.timerMs > 0 ? event.timerMs : null,
      });
      break;
    case "bo3GameStart":
      set({
        phase: "matchInProgress",
        sideboardPrompt: null,
        playDrawPrompt: null,
        sideboardSubmitted: false,
      });
      break;
    case "bo3AuthorizedCommand":
      void useMultiplayerDraftStore.getState().submitAuthorized(event.command, event.acknowledgement);
      break;
  }
}

/**
 * Publishes a guest seat's committed pointer through the capability of the
 * recovery-pointer transaction the committing guest holds. A new seat's
 * welcome is an explicit open and writes over whatever is stored; what it
 * wrote becomes the seat's standing pointer only when it is the pointer
 * actually stored. Every later commit writes only over the pointer the seat
 * stands on. If the step's result cannot be recorded and its write is
 * reverted, the seat goes back to standing on the pointer it stood on before.
 */
function publishGuestRecoveryPointer(
  owner: InstalledGuestOwner,
  pointer: DraftGuestRecoveryPointer,
  recovery: ActiveDraftPointerTxn,
): void {
  const standsOn = owner.standsOn;
  if (standsOn === null) {
    // A native pointer it replaces takes its record with it.
    void recovery.publishGuest(pointer);
    const stored = inspectActiveDraftGuest();
    if (
      stored.type === "present"
      && stored.capture.hostPeerId === pointer.hostPeerId
      && stored.capture.capabilityId === pointer.capabilityId
    ) {
      owner.standsOn = stored.capture;
    }
  } else {
    const written = recovery.republishGuest(standsOn, pointer);
    if (written !== null) owner.standsOn = written;
  }
  const standing = owner.standsOn;
  if (standing !== standsOn) {
    recovery.onReverted(() => {
      if (owner.standsOn === standing) owner.standsOn = standsOn;
    });
  }
}

function retireTerminalGuest(
  owner: InstalledGuestOwner, set: SetFn, outcome: "departure" | "refusal",
): void {
  if (installedDraftOwner !== owner) return;
  pendingGuestPick?.resolve(terminatedGuestPick);
  pendingGuestPick = null;
  exclusivePickToken = null;
  set({ pendingPickIntent: null, pickInteractionLocked: false });
  // A terminal frame acknowledges the Leave from the moment it captures
  // this owner. Once sent, the adapter's in-flight disposal releases the peer.
  const leave = pendingGuestLeaves.get(owner);
  if (outcome === "departure" && leave) {
    leave.departed = true;
    void completeGuestLeaveRooms(leave);
    if (leave.wait) return;
    pendingGuestLeaves.delete(owner);
  }
  const attempt = matchStartInFlight;
  const admitted = outcome === "departure" && attempt?.route
    && owner.lifetime.route?.signal === attempt.route
    && draftMatchDestinations.has(attempt.route) && attempt.launch.type !== "Bot"
    && attempt.launch.roomAdmission;
  if (admitted && attempt) attempt.coordinatorDeparted = true;
  retireInstalledDraftOwner(admitted ? "coordinator" : undefined);
  bindTerminalPresentation(set, draftPodVisit ?? owner.lifetime.route?.signal, owner.lifetime.controller.signal);
}

function handleGuestEvent(event: DraftPodGuestEvent, set: SetFn, owner: InstalledGuestOwner): void {
  switch (event.type) {
    case "recoveryCommitted":
      // This event reaches only the installed owner, so a superseded or ended
      // owner publishes nothing, and the write runs in the commit's own
      // continuation, inside the recovery-pointer transaction the committing
      // guest holds.
      publishGuestRecoveryPointer(owner, event.pointer, event.recovery);
      break;
    case "workspaceRestored":
      restoredWorkspace = {
        generation: lifecycleGeneration,
        state: event.workspaceState ? cloneWorkspace(event.workspaceState) : null,
      };
      break;
    case "statusChanged":
      set({ phase: guestStatusToPhase(event.status) });
      break;
    case "joined":
      set({
        seatIndex: event.seatIndex,
        draftCode: event.draftCode,
        phase: "lobby",
      });
      break;
    case "reconnected":
      set({ seatIndex: event.seatIndex, guestRecoveryFailure: null });
      if (owner.lifetime.route) {
        draftMatchDestinations.get(owner.lifetime.route.signal)?.onGuestReconnected?.(owner);
      }
      break;
    case "viewUpdated":
      if (event.acceptedDeckOwner && event.confirmDeckOwner) {
        const requested = event.acceptedDeckOwner;
        const { matches, confirm } = event.confirmDeckOwner;
        if (matches(requested) && (installedDeckRevision?.revision ?? 0) < requested.revision) {
          installEventView(event.view, requested);
        }
        const installed = installedDeckRevision;
        if (installed && matches(installed)) confirm();
      } else {
        installEventView(event.view, event.acceptedDeckOwner);
      }
      break;
    case "pickAcknowledged":
      if (pendingGuestPick?.generation === lifecycleGeneration) {
        const pending = pendingGuestPick;
        pendingGuestPick = null;
        pending.resolve(event.view);
      }
      break;
    case "lobbyUpdate":
      set({ seats: event.seats, joined: event.joined, total: event.total });
      break;
    case "draftPaused":
      set({ paused: true, pauseReason: event.reason });
      break;
    case "draftResumed":
      set({ paused: false, pauseReason: null });
      break;
    case "pairing":
      set({
        pairing: {
          round: event.round,
          table: event.table,
          opponentName: event.opponentName,
          matchHostPeerId: event.matchHostPeerId,
          matchId: event.matchId,
        },
      });
      break;
    case "matchResult":
      break;
    case "timerSync":
      set({ timerRemainingMs: event.remainingMs });
      break;
    case "matchStart":
      // A pairing replaced by another match ends the start bound to the old one.
      if (matchStartInFlight && !sameMatchAttempt(matchStartInFlight.launch, event.launch)) abandonMatchStart();
      set((state) => matchStartState(state, event.launch));
      void retryDraftSettlement(event.launch, "guest").catch(console.error);
      break;
    case "commanderLaunch":
      // The mirror of `handleHostEvent`'s arm, and the reason the pod's guests
      // saw nothing at all: this event travelled the whole wire and then fell
      // out of a switch that had no arm for it.
      //
      // Deliberately UNLIKE `matchStart` above on both axes. NO pod phase is
      // written — the pod stays `complete`, which is the view the guest's join
      // affordance renders from — and this does NOT join the game.
      // Joining is the user's decision, made through `joinCommanderGame`.
      // A replaced launch ends the join bound to it.
      if (useMultiplayerDraftStore.getState().commanderLaunch?.gameId !== event.launch.gameId) {
        void abandonCommanderBringUp();
      }
      set({ commanderLaunch: event.launch });
      break;
    case "matchSettlementAcknowledged": {
      const binding = useMultiplayerDraftStore.getState().matchPairing?.binding;
      if (binding?.matchId === event.matchId && binding.revision === event.revision) {
        void clearDraftSettlementOutbox(binding);
      }
      break;
    }
    case "kicked":
      set({ phase: "kicked", error: event.reason });
      retireTerminalGuest(owner, set, "departure");
      break;
    case "hostLeft":
      {
        const routeSignal = owner.lifetime.route?.signal;
        const destination = routeSignal && draftMatchDestinations.get(routeSignal);
        if (destination) {
          redirectedHostDeparture = { visit: destination.visit, reason: event.reason };
          destination.onHostLeft?.();
        }
      }
      set({ phase: "hostLeft", error: event.reason });
      retireTerminalGuest(owner, set, "departure");
      break;
    case "error":
      if (pendingGuestPick?.generation === lifecycleGeneration) {
        const pending = pendingGuestPick;
        pendingGuestPick = null;
        pending.resolve(null);
      }
      set({ error: event.message });
      break;
    case "reconnecting":
      break;
    case "reconnectFailed":
      set({ error: event.failure.message, guestRecoveryFailure: event.failure });
      if (event.failure.kind !== "retryable") retireTerminalGuest(owner, set, "refusal");
      break;
    case "bo3SideboardPrompt":
      useMultiplayerDraftStore.getState().handleBetweenGamesPrompt(event);
      break;
    case "bo3ChoosePlayDraw":
      set({
        playDrawPrompt: {
          matchId: event.matchId,
          gameNumber: event.gameNumber,
          score: event.score,
          timerMs: event.timerMs,
        },
        timerRemainingMs: event.timerMs > 0 ? event.timerMs : null,
      });
      break;
    case "bo3GameStart":
      set({
        phase: "matchInProgress",
        sideboardPrompt: null,
        playDrawPrompt: null,
        sideboardSubmitted: false,
      });
      break;
    case "bo3AuthorizedCommand":
      void useMultiplayerDraftStore.getState().submitAuthorized(event.command, event.acknowledgement);
      break;
    case "bo3ScoreUpdate":
      // Informational — standings update comes via viewUpdated
      break;
    case "recoveredDeckSubmissionAccepted":
      // The receipt settles the outbox. The owner projection records the deck.
      break;
  }
}

/**
 * A native owner's adapter events. Pod updates carry the view to every
 * participant through `installNativeDraftView`; a match's announcement, its
 * game updates and its end drive the native match record, and a settled
 * reattach retrieves a held match's outcome. Picks, decisions and deck
 * submission settle in their own actions, and deck submission is recorded by
 * its awaiting caller, so their events write nothing here. `loadBegan` is the
 * preference as a resume began, for the events that resume buffered before its
 * handoff, and null for a live owner's events.
 */
function handleNativeEvent(
  event: ServerDraftAdapterEvent,
  set: SetFn,
  owner: InstalledNativeOwner,
  loadBegan: PriorityModeAtLoad | null,
): void {
  switch (event.type) {
    case "waitingForPlayers":
      set({ phase: "lobby" });
      break;
    case "draftViewUpdated":
      installNativeDraftView(event.view);
      break;
    case "matchStarting":
      announceNativeMatch(owner, event, set, loadBegan);
      break;
    case "gameStateUpdated":
      deliverNativeMatchUpdate(owner, event, set);
      break;
    case "incompatible":
      set({
        phase: "error",
        error: event.failure.message,
        guestRecoveryFailure: { kind: "incompatible", message: event.failure.message, code: event.failure.code },
        nativeReadings: null,
      });
      break;
    case "disconnected":
      loseNativeMatchConnection(owner, set);
      set({ phase: "error", nativeReadings: null });
      break;
    case "error":
      set({ error: event.message });
      break;
    case "gameOver":
      presentNativeMatchEnd(owner, event.fullKey, event.winner, event.finalView);
      break;
    case "terminalAcknowledged":
      if (owner.capability !== null) void releaseNativeDraftMatch(owner.capability, event.fullKey);
      break;
    case "reconnected":
      void retrieveNativeMatchOutcome(owner).catch((error: unknown) => {
        debugLog(`draft-match outcome retrieval failed: ${error instanceof Error ? error.message : String(error)}`);
      });
      break;
    case "serverHello":
    case "timerSync":
    case "draftOver":
    case "draftActionRejected":
    case "opponentDisconnected":
    case "opponentReconnected":
    case "actionPendingChanged":
      break;
    default:
      assertNever(event);
  }
}
