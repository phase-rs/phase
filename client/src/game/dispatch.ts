import type { AiActionProposal, EngineAdapter, EngineSnapshot, GameAction, GameEvent, GameLogEntry, GameState, PersistedGameState, RewindOption, WaitingFor } from "../adapter/types";
import type {
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
} from "../adapter/generated/interaction";
import { actionRejectionError, AdapterError, AdapterErrorCode } from "../adapter/types";
import { reportStructuredActionRejection } from "./actionRejectionReporter";
import { attemptStateRehydrate, isEnginePanic, notifyEngineLost, routePanic } from "./engineRecovery";
import { normalizeEvents } from "../animation/eventNormalizer";
import { director } from "../animation/director";
import { SPECTATOR_PLAYER_ID } from "../constants/game";
import { getPlayerId } from "../hooks/usePlayerId";
import { audioManager } from "../audio/AudioManager";
import { MAX_UNDO_HISTORY, UNDOABLE_ACTIONS } from "../constants/game";
import { debugLog } from "./debugLog";
import { flashCompletedScry, flashInGameRolls } from "./diceContest";
import { flashUnActionEvents } from "./unActions";
import i18n from "../i18n";
import { useAnimationStore } from "../stores/animationStore";
import { useAppNotificationStore } from "../stores/appToastStore";
import {
  canUndo,
  captureTrustedCheckpoint,
  isAuthorityRemote,
  nextGameSessionGeneration,
  useGameStore,
  saveAuthoritativeGame,
  saveCheckpoints,
} from "../stores/gameStore";
import { getOpponentDisplayName } from "../stores/multiplayerStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { useUiStore } from "../stores/uiStore";
import { recordStackResolutions } from "../utils/stackThroughput";
import { applySpellPaymentPreference } from "./castPaymentMode";

/** Localized, upper-cased turn-banner headline. The whole template goes
 *  through i18n so a translated player name never lands inside an English
 *  sentence. */
export function turnBannerText(turnPlayerId: number, isYourTurn: boolean): string {
  const text = isYourTurn
    ? i18n.t("turnBanner.yourTurn")
    : i18n.t("turnBanner.opponentTurn", { name: getOpponentDisplayName(turnPlayerId) });
  return text.toLocaleUpperCase(i18n.language);
}

/**
 * Module-level position snapshot for AnimationOverlay position lookups.
 */
export let currentSnapshot = useAnimationStore.getState().captureSnapshot();

/** Why this dispatch did not supply the committed snapshot. */
export type DispatchSupersededCause =
  | "duplicate"
  | "queue-dropped"
  | "abandoned"
  | "undo"
  | "stale-commit";

/**
 * `applied` means the revision gate accepted this dispatch's atomic pair.
 * A resolved promise alone is not evidence of application.
 */
export type DispatchOutcome =
  | { readonly status: "applied" }
  | { readonly status: "refused"; readonly error: unknown }
  | { readonly status: "superseded"; readonly cause: DispatchSupersededCause };

interface PendingLocalAction {
  kind: "local";
  action: GameAction;
  actor: number;
  session: BoundGameSession | null;
  /** WaitingFor object that prompted this local action. */
  waitingFor: WaitingFor | null;
  proposal?: AiActionProposal;
  proposalOutcome?: (outcome: "applied" | "stale") => void;
  /** Loop-issued (auto-pass) rather than player-initiated: no undo checkpoint. */
  automated: boolean;
  /** Publish a terminal decision before the processing promise is forwarded. */
  settleOutcome?: (outcome: DispatchOutcome) => void;
  settle: (outcome: DispatchOutcome) => void;
  /** Outcome callers own refusal feedback; recovery escalation still runs. */
  quiet: boolean;
  reject: (err: unknown) => void;
}

interface PendingRemoteUpdate {
  kind: "remote";
  snapshot: EngineSnapshot;
  events: GameEvent[];
  logEntries?: GameLogEntry[];
  /** See `processRemoteUpdateInner`: `undefined` and `[]` mean different things. */
  rewindTargets?: RewindOption[];
  /** Owns its sidecar arrays after the first merge; intermediate snapshots are gone. */
  merged: boolean;
  hiddenAtArrival: boolean;
  /** Every caller merged into this entry; settled together, in arrival order. */
  waiters: RemoteWaiter[];
  resolve: () => void;
  reject: (err: unknown) => void;
}

interface RemoteWaiter {
  resolve: () => void;
  reject: (err: unknown) => void;
}

/**
 * One settlement shared by every caller merged into a queued remote entry.
 * Built outside `enqueueRemoteUpdate` so its closures retain only the waiter
 * list, never a superseded snapshot, and settle iteratively rather than
 * through a chain of nested callbacks.
 */
function sharedRemoteSettlement(waiters: RemoteWaiter[]): Pick<PendingRemoteUpdate, "resolve" | "reject"> {
  return {
    resolve: () => {
      for (const waiter of waiters.splice(0)) waiter.resolve();
    },
    reject: (err) => {
      for (const waiter of waiters.splice(0)) waiter.reject(err);
    },
  };
}

type PendingWork = PendingLocalAction | PendingRemoteUpdate;

export type BoundGameSession = {
  adapter: EngineAdapter;
  generation: number;
};

type GameSessionPreferenceAction = Extract<
  GameAction,
  { type: "SetPhaseStops" } | { type: "SetPriorityPassingMode" } | { type: "UnAction" }
>;

/** Module-level mutex — replaces useRef from the hook version. */
let isAnimating = false;

/**
 * Unified queue for local actions and remote state updates.
 *
 * Adjacent hidden remote updates share one snapshot. Once the queue holds
 * MAX_ANIMATED_BACKLOG entries, a visible remote update merges into a remote
 * tail. Local actions are ordering barriers: a remote update that follows one
 * always gets its own entry, so the queue can exceed that length.
 */
const pendingQueue: PendingWork[] = [];

const MAX_ANIMATED_BACKLOG = 4;

/** True while the tab is in the background, where timers are throttled and nobody watches. */
function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && document.hidden;
}

/**
 * Identifies the game state for which the current dispatch pipeline is valid.
 * Restoring a saved game replaces the engine state wholesale, and a game-session
 * boundary abandons it outright, so work queued for the old state must neither
 * run nor release a newer dispatch's mutex. Replaced only by
 * `abandonPendingDispatches`.
 */
interface DispatchGeneration {
  /** First boundary that invalidated this work; retained only while work references it. */
  cause?: Extract<DispatchSupersededCause, "abandoned" | "undo">;
  /** Outcome observers only, not work: invalidation must not await the adapter. */
  outcomeSettlers?: Set<(outcome: DispatchOutcome) => void>;
}

let dispatchGeneration: DispatchGeneration = {};

function lostContextCause(workGeneration: DispatchGeneration): DispatchSupersededCause {
  return workGeneration.cause ?? "abandoned";
}

/** Publish at the decision site, not in a later promise reaction. */
function publishDispatchOutcome(
  outcome: DispatchOutcome,
  settleOutcome?: (outcome: DispatchOutcome) => void,
): DispatchOutcome {
  settleOutcome?.(outcome);
  return outcome;
}

/**
 * The local action currently being processed (set while inside processAction),
 * paired with the seat and WaitingFor object it was issued against. Used with
 * pendingQueue to deduplicate rapid double-clicks.
 *
 * Actor preserves the #459 cross-seat priority case. WaitingFor preserves the
 * #1513 doubled-trigger case where two structurally identical choices are
 * responses to different engine prompts.
 */
let inFlightLocalAction: {
  action: GameAction;
  actor: number;
  session: BoundGameSession | null;
  waitingFor: WaitingFor | null;
} | null = null;

/** The post-event state the normalizer reads spell announcements from, when a
 *  card-flight layer will present them. */
function announcementStateFor(state: GameState): GameState | null {
  return useAnimationStore.getState().cardVfxReady ? state : null;
}

function isCurrentDispatchGeneration(generation: DispatchGeneration): boolean {
  return generation === dispatchGeneration;
}

export function isBoundGameSessionCurrent(session: BoundGameSession | null): boolean {
  if (!session) return true;
  const game = useGameStore.getState();
  return (
    game.adapter === session.adapter
    && game.gameSessionGeneration === session.generation
    && game.gameState !== null
  );
}

function isDispatchContextCurrent(
  generation: DispatchGeneration,
  session: BoundGameSession | null,
): boolean {
  return isCurrentDispatchGeneration(generation) && isBoundGameSessionCurrent(session);
}

function sameBoundGameSession(
  a: BoundGameSession | null,
  b: BoundGameSession | null,
): boolean {
  return a?.adapter === b?.adapter && a?.generation === b?.generation;
}

/**
 * Discard every queued and in-flight dispatch and release the mutex.
 *
 * Three callers, each of which abandons the game state the pending work belongs
 * to: `restoreGameState` and `undoLastAction` (the engine state is replaced
 * wholesale) and `clearPromptOverlayState` (a game-session boundary). Replacing
 * `dispatchGeneration` makes every downstream `isDispatchContextCurrent` guard
 * decline, so a `processAction` continuation still in flight can neither commit
 * nor release a newer dispatch's mutex. That covers the action and remote
 * dispatch pipelines. `dispatchInteraction` also captures this generation and
 * its bound session, then checks both after each asynchronous boundary.
 * `restoreGameState` and `undoLastAction` still commit without capturing the
 * generation, so they remain unaffected by the replacement and can write.
 * Queued work is *resolved*, not rejected: a caller
 * awaiting an action in an abandoned game has nothing to recover from and
 * must not see a spurious rejection.
 */
export function abandonPendingDispatches({
  keepPresentation = false,
  cause = "abandoned",
}: {
  keepPresentation?: boolean;
  cause?: Extract<DispatchSupersededCause, "abandoned" | "undo">;
} = {}): void {
  const generation = dispatchGeneration;
  generation.cause = cause;
  dispatchGeneration = {};
  // After the replacement: settling the presentation resumes any in-flight `play()`,
  // whose continuation must see the new generation and decline to commit. A game
  // that just ended keeps its presentation, so the lethal hit still plays; its
  // snapshot will never commit, so record that a veil waiting on it must settle
  // when its effect lands rather than wait forever.
  if (keepPresentation) useAnimationStore.getState().abandonPendingSnapshotCommits();
  else director.abandon();
  inFlightLocalAction = null;
  isAnimating = false;
  while (pendingQueue.length > 0) {
    const discarded = pendingQueue.shift()!;
    if (discarded.kind === "local") discarded.settle({ status: "superseded", cause });
    else discarded.resolve();
  }
  // Queued callers settle above, before the active caller. Its adapter work
  // continues behind the existing generation fences; the shared worker stays live.
  if (generation.outcomeSettlers) {
    for (const settle of generation.outcomeSettlers) settle({ status: "superseded", cause });
  }
}

/**
 * True while no local dispatch or remote update is in flight or queued.
 * The stale-screen watchdog gates on this: while work is pending, the
 * committed state legitimately lags the adapter's snapshot.
 */
export function isDispatchIdle(): boolean {
  return !isAnimating && pendingQueue.length === 0 && inFlightLocalAction === null;
}

function releaseDispatchMutex(generation: DispatchGeneration): void {
  if (!isCurrentDispatchGeneration(generation)) return;

  if (pendingQueue.length > 0) {
    processQueue(generation).catch(() => {
      if (isCurrentDispatchGeneration(generation)) isAnimating = false;
    });
  } else {
    isAnimating = false;
  }
}

/** Actions that report a physical event (an Un-card touch) rather than answer
 *  a prompt: every submission is a separate instance. */
function isRepeatableEvent(action: GameAction): boolean {
  return action.type === "UnAction" && action.data.action.type === "TouchObject";
}

/** Structural equality for GameAction — action objects are small plain JSON. */
function actionsEqual(a: GameAction, b: GameAction): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function waitingForActorMatches(
  waitingFor: WaitingFor | null,
  gameState: GameState | null,
  actor: number,
): boolean {
  if (!waitingFor || !("data" in waitingFor)) return false;
  const data = waitingFor.data;
  if (typeof data !== "object" || data === null) return false;
  const fields = data as Record<string, unknown>;

  // CR 723: under a turn-control effect (Emrakul, the Promised End;
  // Mindslaver; etc.) a single-actor WaitingFor's `player` field names the
  // semantic seat whose decision this is, which can differ from the
  // authenticated actor actually submitting it (the controller). The engine
  // keeps `gameState.priority_player` synced to the authorized submitter for
  // whichever WaitingFor is current — for every single-actor variant, not
  // just "Priority" (`sync_priority_player_from_waiting_for` in
  // `public_state.rs` runs off `WaitingFor::acting_player()`, which every
  // single-actor variant implements). Every variant carrying a `player`
  // field must therefore consult it too, not only "Priority" — otherwise a
  // queued action for e.g. a flashback sacrifice-cost PayCost prompt gets
  // dropped as "stale" purely because the controller's id doesn't match the
  // controlled seat's id (#6431).
  if (waitingFor.type === "LibraryTopArrangement") {
    return waitingFor.data.chooser === actor || gameState?.priority_player === actor;
  }
  if ("player" in fields) {
    return fields.player === actor || gameState?.priority_player === actor;
  }

  const pending = fields.pending;
  return (
    Array.isArray(pending) &&
    pending.some((entry) => {
      if (typeof entry !== "object" || entry === null) return false;
      return (entry as Record<string, unknown>).player === actor;
    })
  );
}

function queuedLocalActionStillApplies(next: PendingLocalAction): boolean {
  if (!isBoundGameSessionCurrent(next.session)) return false;
  if (
    next.action.type === "SetPhaseStops"
    || next.action.type === "SetPriorityPassingMode"
    || next.action.type === "CancelAutoPass"
    || next.action.type === "SetMayTriggerAutoChoice"
    || next.action.type === "SetReplacementAutoChoice"
  ) {
    return true;
  }
  if (next.action.type === "UnAction") {
    // CR 400.7: an Un-card touch must target the object's exact live incarnation.
    // A delayed touch queued across a prompt change (such as during Cloudshift)
    // must not trigger a returned permanent that is now a new object.
    if (next.action.data.action.type === "TouchObject") {
      const target = next.action.data.action.data.target;
      const { gameState } = useGameStore.getState();
      const touchable = gameState?.un_actions?.touchable;
      return touchable?.some(
        (t) => t.object_id === target.object_id && t.incarnation === target.incarnation,
      ) ?? false;
    }
    return true;
  }
  const { gameState, legalActions, waitingFor } = useGameStore.getState();
  if (Object.is(next.waitingFor, waitingFor)) return true;
  if (!waitingForActorMatches(waitingFor, gameState, next.actor)) return false;
  if (legalActions.some((action) => actionsEqual(action, next.action))) return true;
  // Resolve All begins from Priority but is deliberately absent from normal
  // legal actions: it opens its own engine-authored consent protocol.
  return (
    (next.action.type === "PassPriority" || next.action.type === "BeginResolveAll") &&
    waitingFor?.type === "Priority" &&
    gameState != null
  );
}

function isStateLost(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STATE_LOST;
}

/**
 * Legacy adapter failure for an engine worker that has already been classified
 * as unrecoverably unresponsive. Current worker watchdogs do not reject at 60s;
 * they notify the UI and keep the request alive so the user can continue
 * waiting for a late response.
 */
function isEngineUnresponsive(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.ENGINE_UNRESPONSIVE;
}

/**
 * A benign actor-authorization rejection: the click landed in the same tick
 * that priority/turn shifted, so the engine correctly refused the now-stale
 * action (CR 117 priority / CR 500 turn structure). Nothing mutated engine
 * state, so dispatch treats it as a no-op rather than propagating an error to
 * the many fire-and-forget UI `dispatchAction(...)` call sites (which would
 * otherwise surface as an `unhandledrejection` and pollute crash telemetry).
 */
function isStaleAction(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STALE_ACTION;
}

function actionErrorMessage(err: unknown): string {
  if (err instanceof AdapterError && err.rejection) return err.rejection.message;
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.length > 0) return err;
  return i18n.t("actionError.unknownEngineError");
}

function actionLabel(action: GameAction): string {
  if (action.type === "ChooseTarget" && action.data.target === null) {
    return i18n.t("actionError.skipTarget");
  }
  return i18n.t("actionError.genericAction");
}

function shouldShowActionError(err: unknown): boolean {
  return !isStateLost(err) && !isEnginePanic(err) && !isEngineUnresponsive(err) && !isStaleAction(err);
}

function reportActionError(err: unknown, action?: GameAction): void {
  if (!shouldShowActionError(err)) return;
  const title = i18n.t("actionError.title", {
    action: action ? actionLabel(action) : i18n.t("actionError.genericAction"),
  });
  if (reportStructuredActionRejection(err, title) !== "not-structured") return;
  useAppNotificationStore.getState().showNotification({
    title,
    description: actionErrorMessage(err),
  });
}

async function processAction(
  action: GameAction,
  actor: number,
  generation: DispatchGeneration,
  session: BoundGameSession | null,
  proposal?: AiActionProposal,
  proposalOutcome?: (outcome: "applied" | "stale") => void,
  automated = false,
  settleOutcome?: (outcome: DispatchOutcome) => void,
): Promise<DispatchOutcome> {
  try {
    if (!isDispatchContextCurrent(generation, session)) {
      return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
    }
    const { adapter, gameState } = useGameStore.getState();
    if (!adapter || !gameState) {
      debugLog("processAction called with no adapter or gameState");
      throw new Error("Game not initialized");
    }

    // 1. Capture snapshot before WASM call
    const snapshot = useAnimationStore.getState().captureSnapshot();
    currentSnapshot = snapshot;

    // 2. Save undo history if applicable. Five conditions must hold:
    //    a) Action is unrevealed-information (UNDOABLE_ACTIONS).
    //    b) Single-player — rewinding one client desyncs multiplayer.
    //    c) Stack is currently empty. Checkpoints exist only at stack-empty
    //       boundaries so undo always lands before the activation/trigger
    //       sequence that put things on the stack, never mid-resolution.
    //    d) Actor is not an AI seat — machine passes would fill the ring with
    //       states the AI loop instantly re-applies, so undo would land nowhere.
    //    e) Not loop-automated (auto-pass) — same re-application one beat later.
    const { gameMode, aiSeatIds } = useGameStore.getState();
    const shouldSaveHistory =
      UNDOABLE_ACTIONS.has(action.type) &&
      !isAuthorityRemote(gameMode) &&
      gameState.stack.length === 0 &&
      !aiSeatIds.includes(actor) &&
      !automated;

    // Fire the trusted-envelope capture WITHOUT awaiting it: both engine
    // transports execute requests strictly in call order (worker message FIFO;
    // fallback promise chain), so an export issued here runs before the submit
    // below and observes the pre-action state — while the action itself pays
    // no added latency. Awaited at commit time, after animations. A failed
    // capture degrades to no checkpoint for this action rather than failing it.
    const checkpointPromise = shouldSaveHistory
      ? captureTrustedCheckpoint(adapter).catch(() => null)
      : null;

    // 3. Call WASM — get events without updating state yet.
    // `actor` is the authenticated seat ID of whoever initiated this dispatch
    // (local human from `getPlayerId()`, or an AI seat from `aiController`).
    // The engine's guard rejects any action whose actor doesn't match the
    // authorized submitter — so passing the local human's ID during the AI's
    // turn correctly fails instead of silently applying as the AI.
    // If the engine reports STATE_LOST (thread-local cleared between calls —
    // PWA update desync, worker restart, etc.), transparently rehydrate from
    // the store snapshot and retry once. Safe because submitAction fails
    // before mutating any engine state when the cell is None.
    const submit = async () => {
      if (!proposal) return adapter.submitAction(action, actor);
      if (!adapter.submitAiActionProposal) {
        throw new Error("Current adapter cannot submit engine-issued AI proposals");
      }
      const outcome = await adapter.submitAiActionProposal(proposal);
      if (outcome.status === "stale") return null;
      if (outcome.status === "rejected") throw actionRejectionError(outcome.rejection);
      return outcome.result;
    };
    let result;
    try {
      result = await submit();
      // A stale AI capability is a benign race: its action was never applied.
      // The controller observes the unchanged prompt and asks the engine again.
      if (result === null) {
        proposalOutcome?.("stale");
        return publishDispatchOutcome({ status: "superseded", cause: "abandoned" }, settleOutcome);
      }
      proposalOutcome?.("applied");
    } catch (err) {
      if (!isDispatchContextCurrent(generation, session)) {
        return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
      }
      // Preserve benign stale-click handling in the void API, but expose the
      // refusal to outcome callers rather than reporting an applied pair.
      if (isStaleAction(err)) {
        debugLog(`processAction: stale action ${action.type} (actor-auth rejected) — ignoring`, "warn");
        return publishDispatchOutcome({ status: "refused", error: err }, settleOutcome);
      }
      // Engine panic: re-running the same action against the same state is
      // guaranteed to re-panic (the previous "ai-getAction-retry" / similar
      // failure modes were caused by exactly this loop). Surface the captured
      // panic message immediately instead of attempting recovery.
      if (isEnginePanic(err)) {
        settleOutcome?.({ status: "refused", error: err });
        // Try rehydrate — if the panic was in a side path and engine state
        // survived, downgrade to a non-fatal toast and let the user keep
        // playing. Only the true state-loss path triggers the blocking modal.
        await routePanic("submitAction-panic", err.panic);
        throw err;
      }
      // Worker wedged on submitAction: surface recovery and rethrow so the
      // dispatch mutex is released. Do NOT rehydrate — the worker is the thing
      // that's hung, so restoreState through it would hang too.
      if (isEngineUnresponsive(err)) {
        settleOutcome?.({ status: "refused", error: err });
        notifyEngineLost("submitAction-timeout");
        throw err;
      }
      if (!isStateLost(err)) throw err;
      debugLog(`processAction: STATE_LOST on ${action.type}; attempting rehydrate`, "warn");
      const recovered = await attemptStateRehydrate();
      if (!isDispatchContextCurrent(generation, session)) {
        return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
      }
      if (!recovered) {
        settleOutcome?.({ status: "refused", error: err });
        notifyEngineLost("submitAction");
        throw err;
      }
      // Recovery reported success but the underlying worker restoreState is
      // fire-and-forget from the adapter (void return, async worker). If the
      // restore silently failed — e.g., MULTIPLAYER_MODE refused it, the worker
      // crashed mid-restore — this retry will throw STATE_LOST again. Catch
      // that explicitly and surface via Layer 3 rather than letting the error
      // escape uncaught.
      try {
        result = await submit();
        if (result === null) {
          proposalOutcome?.("stale");
          return publishDispatchOutcome({ status: "superseded", cause: "abandoned" }, settleOutcome);
        }
        proposalOutcome?.("applied");
      } catch (retryErr) {
        if (!isDispatchContextCurrent(generation, session)) {
          return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
        }
        settleOutcome?.({ status: "refused", error: retryErr });
        // Prefer the captured panic message over the bare retry tag — that's
        // the "diagnostic: submitAction-retry" the user reported, which told
        // them nothing actionable.
        if (isEnginePanic(retryErr)) {
          await routePanic("submitAction-retry-panic", retryErr.panic);
        } else {
          notifyEngineLost("submitAction-retry");
        }
        throw retryErr;
      }
    }
    if (!isDispatchContextCurrent(generation, session)) {
      return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
    }
    const events: GameEvent[] = result.events;

    // 3b. Fetch the state AND its legal actions as ONE atomic snapshot, and persist
    //     before animations so a mid-animation page reload (e.g. PWA service-worker
    //     update) doesn't lose the latest state.
    //
    // This single fetch is the fix for the observed softlock. The old flow read
    // `getState()` here and `getLegalActions()` again *after* the animation window
    // (step 8), pairing values from two different engine versions: any advance
    // during the animation produced e.g. `waiting_for = Priority` alongside
    // `DecideOptionalEffect` legal actions, so the UI rendered Resolve/Resolve All
    // while the engine waited on an optional-effect choice whose modal never
    // appeared. The pair is now captured together and committed together.
    //
    // Recover from STATE_LOST here too — a worker restart could happen between
    // submitAction and this fetch. Critically: if recovery fails, do NOT call
    // saveGame — earlier revisions silently wrote a default empty GameState to
    // IDB on null, corrupting the checkpoint we now rely on for Layer 3 reload.
    let snapshotResult: EngineSnapshot;
    // Set when this snapshot came from a rehydrated engine: the recovered board
    // may predate the submitted action, which is not resubmitted.
    let recoveredFrom: unknown = null;
    try {
      snapshotResult = await adapter.getSnapshot();
    } catch (err) {
      if (!isDispatchContextCurrent(generation, session)) {
        return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
      }
      if (isEnginePanic(err)) {
        settleOutcome?.({ status: "refused", error: err });
        await routePanic("getSnapshot-panic", err.panic);
        throw err;
      }
      if (isEngineUnresponsive(err)) {
        settleOutcome?.({ status: "refused", error: err });
        notifyEngineLost("getSnapshot-timeout");
        throw err;
      }
      if (!isStateLost(err)) throw err;
      debugLog("processAction: STATE_LOST on getSnapshot; attempting rehydrate", "warn");
      const recovered = await attemptStateRehydrate();
      if (!isDispatchContextCurrent(generation, session)) {
        return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
      }
      if (!recovered) {
        settleOutcome?.({ status: "refused", error: err });
        notifyEngineLost("getSnapshot");
        throw err;
      }
      try {
        snapshotResult = await adapter.getSnapshot();
        recoveredFrom = err;
      } catch (retryErr) {
        if (!isDispatchContextCurrent(generation, session)) {
          return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
        }
        settleOutcome?.({ status: "refused", error: retryErr });
        if (isEnginePanic(retryErr)) {
          notifyEngineLost("getSnapshot-retry-panic", retryErr.panic);
        } else {
          notifyEngineLost("getSnapshot-retry");
        }
        throw retryErr;
      }
    }
    if (!isDispatchContextCurrent(generation, session)) {
      return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
    }
    const newState = snapshotResult.state;
    const { gameId } = useGameStore.getState();
    if (gameId) void saveAuthoritativeGame(gameId, adapter, newState);

    // 3c. Feed the throughput tracker: count stack entries that left the stack
    //     this action (resolved, countered, or otherwise removed), id-diffed so a
    //     resolution that spawns replacement triggers still counts even when net
    //     stack length is unchanged. Drives rate-based pacing for the
    //     low-depth-high-churn loops the depth signal can't see (Exquisite Blood +
    //     Sanguine Bond and friends). Single-dispatch resolves one item per pass;
    //     the batch path feeds its own gross count below.
    const nextStackIds = new Set(newState.stack.map((e) => e.id));
    const resolvedCount = gameState.stack.reduce(
      (n, e) => (nextStackIds.has(e.id) ? n : n + 1),
      0,
    );
    if (resolvedCount > 0) recordStackResolutions(resolvedCount);

    // 4. Checkpoint: save trusted post-action state on turn boundaries for
    // debug restore. Rendered screen states are viewer projections the restore
    // ingress rejects, so turn checkpoints capture the engine-authored envelope
    // like undo checkpoints do. Post-action: the TurnStarted event fired during
    // this action, so "saved at turn start" is the state where the new turn
    // began. Best-effort: a failed capture skips this boundary.
    const turnEvent = events.find((e) => e.type === "TurnStarted");
    if (turnEvent) {
      const turnCheckpoint = await captureTrustedCheckpoint(adapter).catch(() => null);
      // Re-check after the await: a session boundary mid-capture must not let
      // a stale checkpoint land in (or persist under) the replacement game.
      if (turnCheckpoint && isDispatchContextCurrent(generation, session)) {
        const prev = useGameStore.getState();
        const updated = [...prev.turnCheckpoints, turnCheckpoint].slice(-MAX_UNDO_HISTORY);
        useGameStore.setState({ turnCheckpoints: updated });
        if (prev.gameId) saveCheckpoints(prev.gameId, updated);
      }
    }

    // 5. Flash turn banner directly (bypasses animation queue for reliability)
    if (turnEvent && "data" in turnEvent) {
      const turnPlayerId = (turnEvent.data as { player_id: number }).player_id;
      const isYourTurn = turnPlayerId === getPlayerId();
      const bannerText = turnBannerText(turnPlayerId, isYourTurn);
      // CR 500: per-player turn count (skipped turns excluded). Engine increments
      // turns_taken before TurnStarted fires, so newState already has the value.
      const turnNumber = newState.players[turnPlayerId]?.turns_taken ?? 1;
      useUiStore.getState().flashTurnBanner(bannerText, turnNumber, isYourTurn);
    }

    // A hidden tab (e.g. a P2P host whose AI keeps acting in the background)
    // skips presentation entirely: queued animation steps, notices and SFX would
    // only pile up behind throttled timers and replay stale on return.
    const skipPresentation = isDocumentHidden();

    // 5b. Surface in-game dice/coin rolls out-of-band (DiceRollOverlay), the same
    // way the turn banner bypasses the animation queue. These events are marked
    // NON_VISUAL so normalizeEvents skips them below.
    if (!skipPresentation) {
      flashInGameRolls(events);
      flashCompletedScry(events);
      flashUnActionEvents(events);
    }

    // 6. Normalize events into animation steps
    const pacingMultipliers = usePreferencesStore.getState().pacingMultipliers;
    const steps = skipPresentation
      ? []
      : normalizeEvents(events, {
          pacingMultipliers,
          announcementState: announcementStateFor(newState),
          // `gameState` was read before the action was submitted and the new
          // snapshot (`newState`) is still uncommitted: this is the pre-event state.
          preEventState: gameState,
        });

    // 7. Play animations through the Director, which owns the one clock. It
    //    applies speed × stack pressure once (so the snapshot cannot commit
    //    before the last beat of this action), plays each beat's SFX when that
    //    beat starts, and handles speed 0 and a hidden tab by queueing nothing.
    if (steps.length > 0) {
      await director.play({ steps, snapshotSeq: snapshotResult.seq, state: newState });
    }

    // 8. Commit the snapshot captured in step 3b — the pair, together.
    //
    // There is deliberately NO second engine fetch here. Re-reading legal actions
    // after the animation window is what created the mixed-epoch pair in the first
    // place. Recovery for a state lost *during* the animation window is now lazy:
    // the next engine call classifies and recovers, exactly as it already does for
    // every other window between calls.
    //
    // The commit is revision-gated, so if a newer commit landed mid-animation
    // (a `gameStore.dispatch` from a modal, a remote update, an AI-loop advance),
    // THIS older pair is dropped rather than clobbering it.
    if (!isDispatchContextCurrent(generation, session)) {
      return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
    }
    const checkpoint = checkpointPromise ? await checkpointPromise : null;
    // Re-check after the await: a session boundary mid-animation must not let
    // a stale checkpoint resurrect history into the replacement game.
    if (!isDispatchContextCurrent(generation, session)) {
      return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
    }
    const committed = useGameStore.getState().commitEngineSnapshot(snapshotResult, {
      events,
      logEntries: result.log_entries ?? [],
      undoCheckpoint: checkpoint ?? undefined,
      extraState: { restoredStackAutomation: null },
    });
    // A rehydrated board is committed (the void path already does) but nothing
    // shows it contains this action's effect, so it is not reported as applied.
    const outcome = publishDispatchOutcome(
      !committed ? { status: "superseded", cause: "stale-commit" }
        : recoveredFrom !== null ? { status: "refused", error: recoveredFrom }
        : { status: "applied" },
      settleOutcome,
    );
    if (!committed) {
      debugLog(`processAction: ${action.type} pair dropped by the revision gate`, "warn");
      return outcome;
    }

    // Play victory/defeat stinger on GameOver
    const gameOverEvent = events.find((e) => e.type === "GameOver");
    if (gameOverEvent && gameOverEvent.type === "GameOver") {
      const winner = (gameOverEvent.data as { winner: number | null }).winner;
      if (winner === null) {
        // Draw — just fade out
        audioManager.stopMusic(2.0);
      } else {
        const myId = getPlayerId();
        audioManager.playStinger(winner === myId ? "victory" : "defeat");
      }
    }
    return outcome;
  } catch (error) {
    // Catch here, before rejecting processAction's promise. Its caller's catch
    // is a later reaction and must not leave a decided refusal outstanding.
    settleOutcome?.({ status: "refused", error });
    throw error;
  }
}

async function processQueue(generation: DispatchGeneration): Promise<void> {
  while (isCurrentDispatchGeneration(generation) && pendingQueue.length > 0) {
    const next = pendingQueue.shift()!;
    try {
      if (next.kind === "local") {
        if (!queuedLocalActionStillApplies(next)) {
          debugLog(`dropping stale queued action ${next.action.type}: waitingFor changed`);
          next.settle({ status: "superseded", cause: "queue-dropped" });
          continue;
        }
        inFlightLocalAction = {
          action: next.action,
          actor: next.actor,
          session: next.session,
          waitingFor: next.waitingFor,
        };
        try {
          const outcome = await processAction(
            next.action,
            next.actor,
            generation,
            next.session,
            next.proposal,
            next.proposalOutcome,
            next.automated,
            next.settleOutcome,
          );
          next.settle(outcome);
        } finally {
          if (isCurrentDispatchGeneration(generation)) inFlightLocalAction = null;
        }
      } else {
        await processRemoteUpdateInner(
          next.snapshot,
          next.events,
          next.logEntries,
          generation,
          next.rewindTargets,
          next.hiddenAtArrival || next.merged,
        );
        next.resolve();
      }
    } catch (err) {
      if (!isCurrentDispatchGeneration(generation)) {
        if (next.kind === "local") next.settle({ status: "superseded", cause: lostContextCause(generation) });
        else next.resolve();
        return;
      }
      debugLog(`processQueue error (${next.kind}): ${err instanceof Error ? err.message : String(err)}`);
      if (next.kind === "local" && !next.quiet) {
        reportActionError(err, next.action);
      }
      next.reject(err);
      // If processAction escalated to Layer 3 (notifyEngineLost already
      // fired), drain the rest of the queue with the same error. Without
      // this, each remaining item would attempt its own recovery, each
      // one failing and re-firing notifyEngineLost — the modal is
      // de-duped but the log becomes noisy and we waste cycles on doomed
      // rehydrates. User is about to reload; nothing in this queue is
      // going to succeed.
      if (isStateLost(err) || isEnginePanic(err) || isEngineUnresponsive(err)) {
        // Drain on ENGINE_PANIC / ENGINE_UNRESPONSIVE too: each queued action
        // would otherwise hit its own catch + (no-op) recovery + re-throw,
        // doubling the noise for an unrecoverable failure. The first item
        // already fired notifyEngineLost (captured panic, or the timeout
        // recovery prompt) — a wedged worker won't service the rest either.
        while (pendingQueue.length > 0) {
          const stale = pendingQueue.shift()!;
          stale.reject(err);
        }
        break;
      }
    }
  }
  if (isCurrentDispatchGeneration(generation)) isAnimating = false;
}

/**
 * Standalone dispatch function with snapshot-animate-update flow.
 *
 * Flow per dispatch:
 * 1. Mutex gate — queue if already animating
 * 2. Capture snapshot of all card positions
 * 3. Call WASM via adapter.submitAction
 * 4. Normalize events into AnimationSteps
 * 5. Play animations (unless speed is 'instant')
 * 6. Update game state in gameStore
 * 7. Release mutex, process next queued action
 */
/**
 * Dispatch `action` on behalf of `actor`. `actor` defaults to the local
 * human's seat (`getPlayerId()`); the AI controller overrides it with the
 * AI seat's PlayerId so the engine accepts the action as coming from that
 * seat instead of the human.
 *
 * The engine itself enforces `actor === authorized_submitter(state)`, so a
 * misrouted action fails cleanly rather than silently applying as the
 * wrong player.
 *
 * `automated` marks loop-issued passes (auto-pass) rather than
 * player-initiated actions; they skip undo checkpoints (the loop would
 * re-apply the restored state one beat later) but are otherwise identical.
 */
async function dispatchActionInternal(
  action: GameAction,
  actor: number,
  session: BoundGameSession | null,
  proposal?: AiActionProposal,
  proposalOutcome?: (outcome: "applied" | "stale") => void,
  automated = false,
  quiet = false,
  settleOutcome?: (outcome: DispatchOutcome) => void,
): Promise<DispatchOutcome> {
  try {
    if (!isBoundGameSessionCurrent(session)) {
      return publishDispatchOutcome({ status: "superseded", cause: "abandoned" }, settleOutcome);
    }
    const { gameMode, pendingUndoId } = useGameStore.getState();
    if (gameMode === "spectate" || actor === SPECTATOR_PLAYER_ID) {
      return publishDispatchOutcome({ status: "superseded", cause: "abandoned" }, settleOutcome);
    }
    // An action chosen on the board an undo is taking back must not reach the
    // engine, which may already hold the restored game (see `undoLastAction`).
    // A standing preference bound to the game session is let through: it is not
    // chosen on the board, takes no checkpoint, and belongs on the restored game.
    // Its sender records it as sent once this resolves, so refusing it would
    // lose it for the rest of the game.
    if (pendingUndoId !== null && session === null) {
      debugLog(`dispatch refused during an undo: ${action.type}`, "info");
      return publishDispatchOutcome({ status: "superseded", cause: "undo" }, settleOutcome);
    }

    const submittedAction = actor === getPlayerId() ? applySpellPaymentPreference(action) : action;
    // Snapshot the prompt object that caused this action. The same action from
    // the same actor is a duplicate only while it answers the same prompt.
    const currentWaitingFor = useGameStore.getState().waitingFor;

    if (isAnimating) {
      // Same action + same actor + same prompt is a duplicate. A changed prompt
      // is a new decision even when the payload is structurally identical. An
      // Un-card touch is an event, not a decision: each one is its own instance,
      // so a repeat while an earlier touch is in flight is never a duplicate.
      const repeatable = isRepeatableEvent(submittedAction);
      if (
        !repeatable &&
        inFlightLocalAction &&
        inFlightLocalAction.actor === actor &&
        sameBoundGameSession(inFlightLocalAction.session, session) &&
        actionsEqual(inFlightLocalAction.action, submittedAction) &&
        Object.is(inFlightLocalAction.waitingFor, currentWaitingFor)
      ) {
        return publishDispatchOutcome({ status: "superseded", cause: "duplicate" }, settleOutcome);
      }
      for (const pending of repeatable ? [] : pendingQueue) {
        if (
          pending.kind === "local" &&
          pending.actor === actor &&
          sameBoundGameSession(pending.session, session) &&
          actionsEqual(pending.action, submittedAction) &&
          Object.is(pending.waitingFor, currentWaitingFor)
        ) {
          return publishDispatchOutcome({ status: "superseded", cause: "duplicate" }, settleOutcome);
        }
      }
      debugLog(`dispatch queued (mutex held): ${submittedAction.type}, queue=${pendingQueue.length}`, "warn");
      return new Promise<DispatchOutcome>((settle, reject) => {
        pendingQueue.push({
          kind: "local",
          action: submittedAction,
          actor,
          session,
          waitingFor: currentWaitingFor,
          proposal,
          proposalOutcome,
          automated,
          quiet,
          settleOutcome,
          settle: settleOutcome
            ? (outcome) => { settleOutcome(outcome); settle(outcome); }
            : settle,
          reject: (error) => {
            settleOutcome?.({ status: "refused", error });
            reject(error);
          },
        });
      });
    }

    const generation = dispatchGeneration;
    isAnimating = true;
    inFlightLocalAction = {
      action: submittedAction,
      actor,
      session,
      waitingFor: currentWaitingFor,
    };
    try {
      return await processAction(submittedAction, actor, generation, session, proposal, proposalOutcome, automated, settleOutcome);
    } catch (e) {
      if (!isDispatchContextCurrent(generation, session)) {
        return publishDispatchOutcome({ status: "superseded", cause: lostContextCause(generation) }, settleOutcome);
      }
      debugLog(`dispatch error for ${submittedAction.type}: ${e instanceof Error ? e.message : String(e)}`);
      if (!quiet) reportActionError(e, submittedAction);
      throw e;
    } finally {
      if (isCurrentDispatchGeneration(generation)) inFlightLocalAction = null;
      releaseDispatchMutex(generation);
    }
  } catch (error) {
    // Also covers synchronous admission failures before active processing begins.
    settleOutcome?.({ status: "refused", error });
    throw error;
  }
}

export function dispatchAction(
  action: GameAction,
  actor: number = getPlayerId(),
  opts?: { automated?: boolean },
): Promise<void> {
  return dispatchActionInternal(action, actor, null, undefined, undefined, opts?.automated ?? false)
    .then(() => undefined);
}

/**
 * Report the committed-pair outcome without a generic refusal toast.
 * Engine panic/timeout recovery still runs through the ordinary pipeline.
 * Decisions publish synchronously through the same settle-once observer;
 * generation invalidation settles only observers still awaiting a decision.
 * Neither path cancels underlying work or changes the legacy void API.
 */
export function dispatchActionWithOutcome(
  action: GameAction,
  actor: number = getPlayerId(),
): Promise<DispatchOutcome> {
  const generation = dispatchGeneration;
  const settlers = generation.outcomeSettlers ??= new Set();
  return new Promise<DispatchOutcome>((resolve) => {
    const settle = (outcome: DispatchOutcome) => {
      if (!settlers.delete(settle)) return;
      resolve(outcome);
    };
    settlers.add(settle);
    dispatchActionInternal(action, actor, null, undefined, undefined, false, true, settle)
      .then(settle, (error: unknown) => settle({ status: "refused", error }));
  });
}

/** Dispatch an engine-issued AI proposal without ever reconstructing its action. */
export async function dispatchAiActionProposal(
  proposal: AiActionProposal,
): Promise<{ status: "applied" | "stale" }> {
  let outcome: "applied" | "stale" = "stale";
  await dispatchActionInternal(proposal.action, proposal.actor, null, proposal, (submitted) => {
    outcome = submitted;
  });
  return { status: outcome };
}

/**
 * Submit an engine-authored interaction response through the same adapter and
 * atomic snapshot boundary used by ordinary game actions.  The response is
 * opaque: UI callers cannot materialize or reinterpret a GameAction.
 */
export async function dispatchInteraction(
  submission: InteractionSubmission,
  actor: number = getPlayerId(),
): Promise<{ status: "applied" | "stale" }> {
  const { adapter, gameState, gameMode, gameSessionGeneration, pendingUndoId } = useGameStore.getState();
  if (!adapter || !gameState || gameMode === "spectate" || actor === SPECTATOR_PLAYER_ID) {
    return { status: "stale" };
  }
  // A response to a prompt on the board an undo is taking back (see `undoLastAction`).
  if (pendingUndoId !== null) {
    debugLog("interaction refused during an undo", "info");
    return { status: "stale" };
  }

  const generation = dispatchGeneration;
  const session: BoundGameSession = { adapter, generation: gameSessionGeneration };

  try {
    if (!adapter.submitInteraction) {
      throw new AdapterError(
        AdapterErrorCode.UNSUPPORTED,
        "This game connection does not support interaction responses",
        false,
      );
    }
    const result = await adapter.submitInteraction(submission, actor);
    if (!isDispatchContextCurrent(generation, session)) return { status: "stale" };

    const snapshot = await adapter.getSnapshot();
    if (!isDispatchContextCurrent(generation, session)) return { status: "stale" };

    const committed = useGameStore.getState().commitEngineSnapshot(snapshot, {
      events: result.events,
      logEntries: result.log_entries ?? [],
      extraState: { restoredStackAutomation: null },
    });
    return { status: committed ? "applied" : "stale" };
  } catch (err) {
    if (!isDispatchContextCurrent(generation, session)) return { status: "stale" };

    reportActionError(err);
    throw err;
  }
}

/**
 * Ask the active adapter to preview an interaction response. Resolving `null` means this
 * transport cannot preview, or the engine advanced while the request ran — in both cases the
 * caller renders its own defined no-answer state rather than an error. An adapter or transport
 * FAILURE rejects, exactly as the mana-payment preview does; the caller catches it.
 */
export async function previewInteractionResponse(
  request: InteractionPreviewRequest,
  actor: number = getPlayerId(),
): Promise<InteractionPreview | null> {
  const { adapter, gameState, gameMode } = useGameStore.getState();
  if (!adapter || !gameState || gameMode === "spectate" || actor === SPECTATOR_PLAYER_ID) {
    return null;
  }
  if (!adapter.previewInteraction) return null;
  const previewEpoch = useGameStore.getState().engineCommitEpoch;
  const preview = await adapter.previewInteraction(request, actor);
  return useGameStore.getState().engineCommitEpoch === previewEpoch ? preview : null;
}

/** Dispatch a standing preference only while its captured game lifecycle is
 * still current. A late response from a disposed or resumed session is dropped
 * before snapshot fetch/commit, so it cannot overwrite the replacement game. */
export function dispatchActionForGameSession(
  action: GameSessionPreferenceAction,
  adapter: EngineAdapter,
  generation: number,
  actor: number = getPlayerId(),
): Promise<void> {
  return dispatchActionInternal(action, actor, { adapter, generation }).then(() => undefined);
}

/**
 * Inner implementation for remote state updates — runs the animation pipeline.
 */
async function processRemoteUpdateInner(
  snapshot: EngineSnapshot,
  events: GameEvent[],
  logEntries: GameLogEntry[] = [],
  generation: DispatchGeneration,
  rewindTargets?: RewindOption[],
  skipPresentation = false,
): Promise<void> {
  if (!isCurrentDispatchGeneration(generation)) return;
  const state = snapshot.state;
  const stale = snapshot.seq < useGameStore.getState().lastCommittedSeq;
  // Hidden and merged batches have no intermediate snapshots to present.
  const skipAnimation = isDocumentHidden() || skipPresentation || stale;

  // 1. Capture positions before updating state (for lookups during animation)
  currentSnapshot = useAnimationStore.getState().captureSnapshot();

  // 2. Flash turn banner (the latest turn start: a coalesced batch can span several)
  const turnEvent = [...events].reverse().find((e) => e.type === "TurnStarted");
  if (!stale && turnEvent && "data" in turnEvent) {
    const turnPlayerId = (turnEvent.data as { player_id: number }).player_id;
    const isYourTurn = turnPlayerId === getPlayerId();
    const bannerText = turnBannerText(turnPlayerId, isYourTurn);
    // CR 500: per-player turn count from the post-update state.
    const turnNumber = state.players[turnPlayerId]?.turns_taken ?? 1;
    useUiStore.getState().flashTurnBanner(bannerText, turnNumber, isYourTurn);
  }

  // A catch-up or stale batch queues no per-event notices; history is retained.
  if (!skipAnimation) {
    flashInGameRolls(events);
    flashCompletedScry(events);
    flashUnActionEvents(events);
  }

  // 3. Normalize events into animation steps
  const pacingMultipliers = usePreferencesStore.getState().pacingMultipliers;
  // The store has not committed this update yet (step 5): its gameState is the
  // state before `events`, while `state` is the post-update snapshot.
  const preEventState = useGameStore.getState().gameState;
  const steps = skipAnimation
    ? []
    : normalizeEvents(events, {
        pacingMultipliers,
        announcementState: announcementStateFor(state),
        preEventState,
      });

  // 4. Play animations through the Director (the one clock, paced by speed ×
  //    stack pressure on this remote path too).
  if (steps.length > 0) {
    await director.play({ steps, snapshotSeq: snapshot.seq, state });
  }

  // 5. Commit the pair after animations complete — revision-gated, so a remote
  //    update that was superseded while its animation played is dropped rather
  //    than clobbering the newer state.
  if (!isCurrentDispatchGeneration(generation)) return;
  const committed = useGameStore.getState().commitEngineSnapshot(snapshot, {
    events,
    logEntries,
    extraState: { restoredStackAutomation: null },
  });
  // Written INSIDE the generation gate, alongside the snapshot it describes:
  // outside it, a superseded update would clobber the list with a stale one.
  // `undefined` means "this transport does not publish rollback targets" (p2p,
  // draft) and leaves the store alone; `[]` means "the server published none"
  // and clears it. The two are deliberately not collapsed.
  if (committed && rewindTargets) {
    useGameStore.getState().setRewindTargets(rewindTargets);
  }
  if (!committed) return;

  // 6. Play victory/defeat stinger on GameOver
  const gameOverEvent = events.find((e) => e.type === "GameOver");
  if (gameOverEvent && gameOverEvent.type === "GameOver") {
    const winner = (gameOverEvent.data as { winner: number | null }).winner;
    if (winner === null) {
      audioManager.stopMusic(2.0);
    } else {
      const myId = getPlayerId();
      audioManager.playStinger(winner === myId ? "victory" : "defeat");
    }
  }
}

/**
 * Process an incoming remote state update (opponent's action in multiplayer/P2P).
 * Shares the animation mutex with dispatchAction so remote updates queue behind
 * local actions and vice versa — no overlapping animations.
 */
export async function processRemoteUpdate(
  snapshot: EngineSnapshot,
  events: GameEvent[],
  logEntries?: GameLogEntry[],
  rewindTargets?: RewindOption[],
): Promise<void> {
  if (isAnimating) {
    return enqueueRemoteUpdate(snapshot, events, logEntries, rewindTargets);
  }

  const generation = dispatchGeneration;
  isAnimating = true;
  try {
    await processRemoteUpdateInner(snapshot, events, logEntries, generation, rewindTargets);
  } finally {
    releaseDispatchMutex(generation);
  }
}

/**
 * Queue a remote update behind the work in flight, coalescing it into the
 * queue's last remote entry when both arrivals were hidden or the backlog is full.
 *
 * Remote updates are full engine snapshots, so only the newest one matters for
 * state; the older ones contribute history. The merged entry therefore keeps
 * the higher-`seq` snapshot (the same ordering `commitEngineSnapshot` gates
 * on, so an out-of-order older update never wins), concatenates events and log
 * entries in arrival order so the game log stays complete, and carries the
 * rewind targets published alongside the winning snapshot. A queued local
 * action is never overtaken: coalescing only looks at the LAST entry, so a
 * `remote, local, remote` queue keeps all three in order.
 *
 * Every coalesced caller's promise settles together with the merged entry.
 */
function enqueueRemoteUpdate(
  snapshot: EngineSnapshot,
  events: GameEvent[],
  logEntries: GameLogEntry[] | undefined,
  rewindTargets: RewindOption[] | undefined,
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const last = pendingQueue[pendingQueue.length - 1];
    const hiddenAtArrival = isDocumentHidden();
    if (last?.kind !== "remote"
      || (!(hiddenAtArrival && last.hiddenAtArrival) && pendingQueue.length < MAX_ANIMATED_BACKLOG)) {
      const waiters: RemoteWaiter[] = [{ resolve, reject }];
      pendingQueue.push({
        kind: "remote",
        snapshot,
        events,
        logEntries,
        rewindTargets,
        merged: false,
        hiddenAtArrival,
        waiters,
        ...sharedRemoteSettlement(waiters),
      });
      return;
    }

    const incomingIsNewest = snapshot.seq >= last.snapshot.seq;
    if (incomingIsNewest) last.snapshot = snapshot;
    // From its first merge the entry owns its sidecar arrays (the first
    // caller's arrays are not mutated); later merges append in place rather
    // than recopying the accumulated history on every update.
    if (!last.merged) {
      last.events = [...last.events];
      if (last.logEntries) last.logEntries = [...last.logEntries];
    }
    for (const event of events) last.events.push(event);
    if (logEntries && logEntries.length > 0) {
      const merged = (last.logEntries ??= []);
      for (const entry of logEntries) merged.push(entry);
    }
    // `undefined` means "this transport publishes no rewind targets" and must
    // not erase a list that was published; otherwise the winner's list wins.
    last.rewindTargets = incomingIsNewest
      ? (rewindTargets ?? last.rewindTargets)
      : (last.rewindTargets ?? rewindTargets);
    last.merged = true;
    last.waiters.push({ resolve, reject });
  });
}

/**
 * Restore a previously captured game-state snapshot or trusted persistence envelope.
 * Returns null on success, or an error message string on failure.
 */
export async function restoreGameState(
  state: PersistedGameState,
  options: { preserveCheckpoints?: boolean; source?: "external" } = {},
): Promise<string | null> {
  const { adapter, gameId } = useGameStore.getState();
  if (!adapter) return "No adapter available";

  abandonPendingDispatches();
  useGameStore.setState((s) => ({ rewindCount: s.rewindCount + 1 }));
  try {
    if (options.source === "external") await adapter.restoreState(state, options.source);
    else await adapter.restoreState(state);
  } catch (err) {
    if (options.source === "external" && typeof err === "string") return err;
    return err instanceof Error ? err.message : "Failed to restore state";
  }

  // Post-restore fetch — newest-by-construction, so it always passes the gate.
  const snapshot = await adapter.getSnapshot();
  const preservedCheckpoints = options.preserveCheckpoints
    ? useGameStore.getState().turnCheckpoints
    : [];
  useGameStore.getState().commitEngineSnapshot(snapshot, {
    extraState: {
      // A restore that keeps this game's checkpoints rewinds the same game; any
      // other restore (an import) replaces it, so it starts a new game session
      // and session-bound work (e.g. the Show AI Hand request) re-binds to it.
      ...(options.preserveCheckpoints
        ? {}
        : { gameSessionGeneration: nextGameSessionGeneration() }),
      events: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
      stateHistory: [],
      turnCheckpoints: preservedCheckpoints,
      restoredStackAutomation: null,
    },
  });
  if (gameId) {
    await saveAuthoritativeGame(gameId, adapter, snapshot.state);
    await saveCheckpoints(gameId, preservedCheckpoints);
  }

  return null;
}

/** Numbers each undo begun, across games, so an undo clears only its own `pendingUndoId`. */
let latestUndoId = 0;

/**
 * Undo back to the newest checkpoint on the undo ring: the local player's last
 * undoable action, and anything still in flight after it. The one entry point
 * for the Undo button and the Z shortcut, and the one owner of an undo.
 *
 * Like `restoreGameState`, the undo replaces the engine state wholesale, so it
 * abandons the dispatch pipeline's queued and in-flight work first. A play still
 * animating would otherwise commit after the rewind: its log lines into the
 * rewound log, which the next LLM prompt is built from, and its checkpoint onto
 * the ring, where the next undo would redo it. Pressed while one of the
 * player's own undoable actions animates, the undo takes that action back too:
 * it never committed, and the restored checkpoint precedes it. A store
 * `dispatch` begun before the press needs no fence: both engine transports
 * answer in call order, so it commits before the undo does, and the undo's
 * commit takes its log lines and checkpoint back.
 *
 * While `pendingUndoId` is set, no choice made on the board reaches the
 * engine: the store still shows the board being undone, so an action chosen
 * on it could land on the restored game, and a failed read after the restore
 * would then re-sync a board holding that action while dropping its log line
 * and checkpoint. The pipeline, the store's `dispatch` and
 * `dispatchInteraction` refuse every such submit, and the AI controller drops
 * its decision and starts none. A standing preference sent through
 * `dispatchActionForGameSession` still goes through, onto the restored game.
 *
 * Nothing is abandoned when there is nothing to undo, or during an undo, so
 * such a press leaves the work in flight alone. Nothing is rethrown: the Undo
 * controls fire and forget.
 */
export async function undoLastAction(): Promise<void> {
  const store = useGameStore.getState();
  if (!canUndo(store)) return;
  const { adapter, stateHistory } = store;
  const session: BoundGameSession = { adapter, generation: store.gameSessionGeneration };
  const previous = stateHistory[stateHistory.length - 1];

  // The restore rewinds the engine, not this store's log: drop every entry
  // from the undone action on, a line logged during the restore included, so
  // the log is read as it stands at the commit. `nextLogSeq` keeps counting, so
  // a seq still names one entry only, for anything that remembers one (the log
  // panel keys its rows by seq). The ring keeps step with the log: it is the
  // ring this undo found, less the checkpoint it restores, so a checkpoint
  // pushed during the restore goes too.
  const commitRestoredBoard = (snapshot: EngineSnapshot) => {
    const { commitEngineSnapshot, logHistory } = useGameStore.getState();
    commitEngineSnapshot(snapshot, {
      extraState: {
        events: [],
        logHistory: logHistory.filter((entry) => entry.seq < previous.logSeq),
        stateHistory: stateHistory.slice(0, -1),
        restoredStackAutomation: null,
      },
    });
  };

  abandonPendingDispatches({ cause: "undo" });
  // Before the first await: from the restore on, the engine may hold the
  // restored state while the store still shows the one being undone.
  latestUndoId += 1;
  const undoId = latestUndoId;
  useGameStore.setState((s) => ({ pendingUndoId: undoId, rewindCount: s.rewindCount + 1 }));
  try {
    try {
      await adapter.restoreState(previous.state);
    } catch (err) {
      // The engine presumably holds what it held, abandoned work included.
      await recoverFromFailedUndo(err, session, (snapshot) => {
        useGameStore.getState().commitEngineSnapshot(snapshot);
      });
      return;
    }
    // Commit the snapshot's OWN state, not `previous`: post-restore the engine
    // is the source of truth, and taking both halves from one snapshot is what
    // keeps the pair coherent. Newest-by-construction, so it passes the gate.
    let snapshot: EngineSnapshot;
    try {
      snapshot = await adapter.getSnapshot();
    } catch (err) {
      // The engine holds the restored game, so the rewound history goes with
      // its board, once that board can be read.
      await recoverFromFailedUndo(err, session, commitRestoredBoard);
      return;
    }
    // A game torn down or replaced while the undo ran is not the one it
    // restored, and must not take its snapshot.
    if (!isBoundGameSessionCurrent(session)) return;
    commitRestoredBoard(snapshot);
  } finally {
    // Cleared once the undo is over, its board committed or its failure
    // handled, and only by this undo: a newer game's undo may hold the field.
    if (useGameStore.getState().pendingUndoId === undoId) {
      useGameStore.setState({ pendingUndoId: null });
    }
  }
}

/**
 * Handle an undo that failed with the store still showing the undone board.
 * `commitBoard` commits the engine's board, with whatever history belongs to
 * it.
 *
 * A panic or a lost engine goes to the recovery path, which leaves the store
 * as it is: its board and its history still agree, and a reload resumes the
 * saved game. Any other failure is reported, and the engine's board is read
 * again and committed, so the board and every seat's next decision agree with
 * the engine. Abandoned work's log lines and checkpoint are lost, as under
 * `restoreGameState`.
 */
async function recoverFromFailedUndo(
  err: unknown,
  session: BoundGameSession,
  commitBoard: (snapshot: EngineSnapshot) => void,
): Promise<void> {
  // An undo whose game was torn down or replaced meanwhile has no board to
  // repair, and its failure (a disposed worker) is no news to the player. The
  // console, not the game log, which by now belongs to another game.
  if (!isBoundGameSessionCurrent(session)) {
    console.info(`[undo] failed after its game ended: ${err instanceof Error ? err.message : String(err)}`);
    return;
  }
  if (await recoverFromEngineFailure(err, "undo")) return;
  reportActionError(err);
  try {
    const snapshot = await session.adapter.getSnapshot();
    if (!isBoundGameSessionCurrent(session)) return;
    commitBoard(snapshot);
  } catch (resyncErr) {
    // The engine cannot be read, so the board cannot be shown as it is.
    if (isBoundGameSessionCurrent(session) && !(await recoverFromEngineFailure(resyncErr, "undo-resync"))) {
      notifyEngineLost("undo-resync");
    }
  }
}

/**
 * Hand an engine failure during an undo to the recovery path: a panic goes to
 * `routePanic`, and an unresponsive or lost engine goes straight to
 * `notifyEngineLost`. Unlike `processAction`, no rehydrate is tried for a lost
 * engine, because the store's board is the state being undone. Returns false
 * for any other failure, which the caller reports itself.
 */
async function recoverFromEngineFailure(err: unknown, reason: string): Promise<boolean> {
  if (isEnginePanic(err)) {
    await routePanic(`${reason}-panic`, err.panic);
    return true;
  }
  if (isEngineUnresponsive(err) || isStateLost(err)) {
    notifyEngineLost(reason);
    return true;
  }
  return false;
}

/**
 * Begin the engine-owned Resolve All consent transaction. The final grant
 * installs and runs the shared stack-resolution session in the engine; the
 * browser never drains a Ready prefix or selects which future entries pass.
 */
export async function dispatchResolveAll(requester: number): Promise<void> {
  await dispatchAction(
    // CR 117.3d: the button is the requester's own pre-commitment. `Own` cannot
    // be blocked by a seat that declines or an AI seat that never answers;
    // `Shared` (the table-wide consent proposal the engine uses for stack
    // compression) is deliberately not reachable from this control.
    {
      type: "BeginResolveAll",
      data: { max_resolutions: 0, scope: { type: "Own" } },
    },
    requester,
  );
}
