import type { AcceptedLimitedRegistrations } from "./engine-worker-client";
import { PLAYER_ID } from "../constants/game";
import { boundedDiagnosticProbe, recordDiagnostic, registerEngineDiagnostics } from "../services/troubleshooting";
import type { EngineDiagnosticSnapshot } from "../services/troubleshooting";
import { trackEvent } from "../services/telemetry";
import type { SleeveRef } from "../services/sleeves";
import { draftSessionAuthorityOf } from "../services/draftFormatConfig";
import type {
  AiActionProposal,
  AiDecisionDiagnosticReceipt,
  AiDecisionDiagnosticsCapability,
  AiLlmProposalResult,
  AiProposalSubmission,
  ContestClickInput,
  ContestDriveResult,
  DebugHandRevealCapability,
  DeckPrinting,
  EngineAdapter,
  EngineSnapshot,
  FormatConfig,
  GameAction,
  GameEvent,
  GameLogEntry,
  GameState,
  GameRestoreSource,
  LocalCheckpoint,
  TrustedGameStateEnvelope,
  LocalCaptureWire,
  LocalCaptureResult,
  LocalGamePosition,
  LocalInstallAdmission,
  LocalMutationAdmission,
  LocalMutationRequest,
  LocalMutationResult,
  LocalMutationWire,
  LocalResumeExecution,
  LocalResumeInstall,
  LocalResumeObserver,
  LocalRecoveryIntent,
  LocalResumePreferences,
  LocalResumeWireReply,
  LocalSnapshotPair,
  LegalActionsResult,
  LlmClockReading,
  LlmDecisionRequestResult,
  MatchConfig,
  ObjectId,
  PersistedGameState,
  PlayerId,
  RestoredGameStateResult,
  RestoredStackAutomationPresentation,
  SubmitResult,
  TakebackNotice,
  TakebackReply,
  TakebackVote,
  UndoOutcome,
  ViewerSnapshot,
  ViewerTransitionSnapshot,
} from "./types";
import type {
  InteractionPreview,
  InteractionPreviewRequest,
  InteractionSubmission,
} from "./generated/interaction";
import {
  actionRejectionError,
  AdapterError,
  AdapterErrorCode,
  appliedSubmitResult,
  decodeTrustedCheckpoint,
  isActionOutcome,
  isStateLostMessage,
  nextSnapshotSeq,
  unwrapClientGameState,
} from "./types";
import type {
  BracketDeckRequest,
  BracketEstimate,
  BracketEstimateRequest,
} from "../types/bracketEstimate";
import { isBracketEstimate } from "../types/bracketEstimate";
import type { DeckSignals } from "../types/deckSignals";
import { isDeckSignals } from "../types/deckSignals";
import { boundedSleeveInput } from "./sleeve-input";
import { EngineWorkerClient } from "./engine-worker-client";
import { clearLocalInstallationInline, LocalInstallationSuperseded, resumeLocalGameInline, runLocalMutationInline } from "./types";
import {
  ENGINE_QUERIES,
  runEngineQuery,
  type EngineModule,
  type EngineQueryArgs,
  type EngineQueryName,
  type EngineQueryResult,
} from "./engine-queries";
import { isMemoryConstrainedDevice } from "../utils/device";
import { classifyInitFailure } from "./init-envelope";
import { callLocalRestore, CardDatabaseUnavailable, EngineRestoreRefusal, isIncompatibleSaveRefusal } from "./restore-refusal";
import { AiWorkerPool } from "./ai-worker-pool";
import type { AiCardDataMode, AiPoolCardDbPlan } from "./card-db-subset";
import {
  applyAiPoolCardDbPlan,
  DEFAULT_AI_CARD_DATA_MODE,
  resolveAiPoolCardDbPlan,
} from "./card-db-subset";
import {
  STATE_CODEC_DECODE_TIMEOUT_MS,
  StateCodecLifecycleError,
  StateCodecRuntime,
  type StateCodecDecodeResult,
  type StateCodecSession,
} from "./state-codec-runtime";

const INITIALIZATION_CANCELED_MESSAGE = "Adapter initialization was canceled. Please try again.";

// Parallel scoring is optional. Bound its queued restore-and-score work so a
// stalled score worker cannot make a healthy local game appear hung.
const AI_POOL_SCORE_TIMEOUT_MS = 5_000;
const DEBUG_CREATE_CARD_DB_MISSING = "Engine error: card database not loaded";

function isDebugCreateCard(action: GameAction): boolean {
  return action.type === "Debug" && action.data.type === "CreateCard";
}

function isDebugCreateCardDbMissing(error: unknown): boolean {
  return error instanceof Error && error.message === DEBUG_CREATE_CARD_DB_MISSING;
}

function unwrapAppliedOutcome(
  value: unknown,
): { status: "applied"; result: unknown; takeback?: TakebackNotice; is_saying?: boolean } {
  if (typeof value === "string") throw new Error(value);
  if (!isActionOutcome(value)) {
    throw new AdapterError(
      AdapterErrorCode.ACTION_REJECTED,
      "The engine rejected that action.",
      true,
    );
  }
  if (value.status === "rejected") {
    throw actionRejectionError(value.rejection);
  }
  return value;
}

class AiPoolScoreTimeoutError extends Error {
  constructor() {
    super(`AI worker pool timed out after ${AI_POOL_SCORE_TIMEOUT_MS}ms`);
    this.name = "AiPoolScoreTimeoutError";
  }
}

export { unwrapClientGameState } from "./types";

/**
 * Classify an unknown error thrown by the engine worker or main-thread
 * fallback. If the Rust sentinel prefix is present, escalate to an
 * `AdapterError` — STATE_LOST when the cell was simply emptied, or
 * ENGINE_PANIC when the panic hook captured a message (which means the
 * loss was caused by a Rust panic and retrying will re-panic).
 *
 * Async because the panic drain (`take_last_panic_message`) is a worker
 * round-trip; the choice between STATE_LOST and ENGINE_PANIC depends on
 * whether a panic was observed during this call.
 */
async function classifyEngineErrorAsync(
  err: unknown,
  takePanic: () => Promise<string | null>,
): Promise<Error> {
  if (err instanceof AdapterError) return err;
  // Returns (rather than throws) the error to surface so call sites can
  // write `throw await classifyEngineErrorAsync(...)`. TypeScript doesn't
  // always narrow control flow through an awaited `Promise<never>`, so
  // making the throw explicit keeps the surrounding methods type-clean.
  const message = err instanceof Error ? err.message : String(err);
  if (isStateLostMessage(message)) {
    let panic: string | null = null;
    try {
      // Drain BEFORE deciding — `take_last_panic_message` is consuming, so a
      // panic that occurred during this call is observed exactly once.
      panic = await takePanic();
    } catch {
      // takePanic itself failed (worker dead, etc.) — fall through to
      // STATE_LOST. The recovery layer's existing rehydrate-then-retry
      // path is the safe default when we can't prove a panic occurred.
    }
    if (panic) {
      return new AdapterError(AdapterErrorCode.ENGINE_PANIC, message, false, panic);
    }
    return new AdapterError(AdapterErrorCode.STATE_LOST, message, true);
  }
  return err instanceof Error ? err : new Error(message);
}

/**
 * Caller-visible deadline around a queued main-thread operation. The queued
 * work cannot be cancelled (synchronous WASM), so a late result is dropped by
 * settling once; whatever cleanup the caller enqueues runs behind it.
 */
function withDeadline<T>(promise: Promise<T>, timeoutMs: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`State codec decode timed out after ${timeoutMs}ms`));
    }, timeoutMs);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error instanceof Error ? error : new Error(String(error)));
      },
    );
  });
}

/**
 * Module-level singleton for AI/local games.
 *
 * Keeping the WASM worker alive across game sessions preserves V8's TurboFan-compiled
 * code. The first WASM instantiation runs on V8's Liftoff (unoptimized) baseline compiler
 * while TurboFan optimizes in the background. Terminating the worker discards this work;
 * reusing it means AI computation runs at full speed from the second game onward.
 * The card database and AI worker pool are also preserved.
 */
let sharedAdapter: WasmAdapter | null = null;

type CardDbReadyListener = () => void;
const sharedCardDbReadyListeners = new Set<CardDbReadyListener>();

function notifySharedCardDbReady(): void {
  if (sharedCardDbReadyListeners.size === 0) return;
  for (const listener of [...sharedCardDbReadyListeners]) {
    try {
      listener();
    } catch (err) {
      console.warn("Shared card-DB ready listener failed:", err);
    }
  }
}

/**
 * Subscribe to the shared WasmAdapter's card database transitioning to loaded.
 * Fires whenever the active shared adapter finishes loading its card database
 * (including after an earlier failed load or after disposal and recreation).
 */
export function subscribeSharedCardDbReady(listener: CardDbReadyListener): () => void {
  sharedCardDbReadyListeners.add(listener);
  return () => {
    sharedCardDbReadyListeners.delete(listener);
  };
}

/** Opaque caller-held identity for a main-thread multiplayer host lease. */
export type HostSessionOwner = symbol;

export function createHostSessionOwner(): HostSessionOwner {
  return Symbol("wasm-host-session-owner");
}

type MainThreadRuntime = {
  wasm: EngineModule;
  mainThread: typeof import("./main-thread-engine");
  queue: Promise<void>;
  nextHostGeneration: number;
  hostGeneration: number | null;
  hostOwner: HostSessionOwner | null;
  /** Shared decoder-session registry for every fallback facade on this runtime. */
  codecs: StateCodecRuntime | null;
};

// Main-thread fallback adapters share one @wasm/engine module instance. Keep
// their calls on one queue and fence host teardown with a caller-held owner
// plus a runtime generation; an adapter object is not a runtime ownership
// boundary.
let mainThreadRuntimePromise: Promise<MainThreadRuntime> | null = null;

function getMainThreadRuntime(): Promise<MainThreadRuntime> {
  if (!mainThreadRuntimePromise) {
    mainThreadRuntimePromise = (async () => {
      const mainThread = await import("./main-thread-engine");
      await mainThread.ensureWasmInit();
      const wasm = await mainThread.loadEngineModule();
      return {
        wasm,
        mainThread,
        queue: Promise.resolve(),
        nextHostGeneration: 0,
        hostGeneration: null,
        hostOwner: null,
        codecs: null,
      };
    })();
  }
  return mainThreadRuntimePromise;
}

/** Get or create the shared WasmAdapter singleton for AI/local games. */
export function getSharedAdapter(): WasmAdapter {
  if (!sharedAdapter) sharedAdapter = new WasmAdapter();
  return sharedAdapter;
}

/**
 * Engine for a P2P host session. Memory-constrained devices reuse the shared
 * worker (one WASM module + one card DB for the whole tab) and pay for it in
 * serialized engine calls; everywhere else the host keeps a private worker so
 * its authoritative game state can never interleave with local play. Mirrors
 * the AI-pool trade at `ensureAiPool`, which likewise returns null on these
 * devices rather than spending a second resident allocation.
 */
export function getHostAdapter(): WasmAdapter {
  return isMemoryConstrainedDevice() ? getSharedAdapter() : new WasmAdapter();
}

/**
 * WASM-backed implementation of EngineAdapter.
 *
 * Delegates all engine operations to a Web Worker that owns its own WASM instance.
 * The main thread never loads WASM — keeping the UI thread free from engine computation.
 *
 * Falls back to direct main-thread WASM calls if Worker creation fails
 * (e.g., restrictive CSP, very old browser).
 */
/** How much of a card-database load failure to put in a user-facing message.
 *  serde's "unknown variant" error enumerates every variant of the enum it
 *  rejected, which runs to thousands of characters; everything diagnostic is in
 *  the opening clause, so the tail is noise in a toast. */
const CARD_DB_ERROR_MAX_CHARS = 180;

function describeCardDbError(err: unknown): string {
  const message = err instanceof Error ? err.message : String(err ?? "");
  if (!message) return "";
  const trimmed =
    message.length > CARD_DB_ERROR_MAX_CHARS
      ? `${message.slice(0, CARD_DB_ERROR_MAX_CHARS)}…`
      : message;
  return `: ${trimmed}`;
}

export class WasmAdapter
  implements EngineAdapter, AiDecisionDiagnosticsCapability, DebugHandRevealCapability
{
  private initialized = false;
  private disposed = false;
  private unregisterDiagnostics: (() => void) | null = null;

  constructor() {
    this.registerDiagnostics();
  }

  private diagnosticSnapshot(): EngineDiagnosticSnapshot {
    return {
      observedAt: Date.now(),
      initialized: this.initialized,
      initializing: !this.initialized && this.initPromise !== null,
      disposed: this.disposed,
      execution: this.engine ? "worker" : this.fallback ? "main-thread" : "unavailable",
    };
  }

  private registerDiagnostics(): void {
    this.unregisterDiagnostics ??= registerEngineDiagnostics({
      snapshot: () => this.diagnosticSnapshot(),
      ping: () => this.initialized ? boundedDiagnosticProbe(() => this.ping()) : Promise.reject(new Error("Engine unavailable")),
    });
  }

  cardDbLoaded = false;

  // Worker-based engine (primary path)
  private engine: EngineWorkerClient | null = null;

  // Score-only workers are an optional VeryHard optimization. They never own
  // proposals or action submission authority.
  private aiPool: AiWorkerPool | null = null;
  private aiPoolPromise: Promise<AiWorkerPool | null> | null = null;
  private aiPoolGeneration = 0;
  private aiPoolFailed = false;
  private aiPoolUnboundedGame = false;
  private aiCardDataMode: AiCardDataMode = DEFAULT_AI_CARD_DATA_MODE;

  // Fallback: direct WASM on main thread (only used if Worker fails)
  private fallback: MainThreadFallback | null = null;

  /**
   * Close hooks for decoder sessions this facade opened. Sessions belong to a
   * facade's lifecycle, not to the shared runtime: disposing or replacing one
   * adapter must not touch another's baseline.
   */
  private readonly stateCodecLeases = new Set<() => void>();

  // In-flight init dedupe. The `initialized` flag only flips *after* the worker
  // handshake resolves, so without this a second concurrent `initialize()`
  // (e.g. menu card-DB warm racing an un-gated Resume click) would pass the
  // flag check and spawn a second EngineWorkerClient, orphaning the first
  // worker's ~90 MB instance. Concurrent callers share one promise.
  private initPromise: Promise<void> | null = null;
  private lifecycleGeneration = 0;
  private aiDecisionDiagnosticsEnabled = false;
  private aiDecisionDiagnosticsEpoch = 0;
  private readonly receiptByToken = new Map<string, AiDecisionDiagnosticReceipt>();
  private readonly tokenBySemanticOwner = new Map<PlayerId, string>();
  private readonly aiDecisionDiagnosticListeners = new Set<(receipt: AiDecisionDiagnosticReceipt) => void>();

  // ── #7920: pod-issued whole-match concede ──────────────────────────────
  // Mirrors the P2P adapters' conditional MatchConcedeCapability: the duck-
  // typed `supportsMatchConcede(adapter)` guard passes only after a pod
  // match binding installs the members. Plain AI games never bind it, so
  // their menu keeps the engine-dispatch concede path.
  supportsMatchConcede?: true;
  sendMatchConcede?: () => void;

  /** Installed only by a pod-issued bot-match binding (multiplayerDraftStore). */
  bindMatchConcede(run: () => void): void {
    this.supportsMatchConcede = true;
    this.sendMatchConcede = run;
  }

  /** Invalidate local observations whenever the WASM authority invalidates proposals. */
  private invalidateAiDecisionDiagnostics(): void {
    this.aiDecisionDiagnosticsEpoch += 1;
    this.receiptByToken.clear();
    this.tokenBySemanticOwner.clear();
  }

  setAiDecisionDiagnosticsEnabled(enabled: boolean): void {
    if (this.aiDecisionDiagnosticsEnabled === enabled) return;
    this.aiDecisionDiagnosticsEnabled = enabled;
    this.invalidateAiDecisionDiagnostics();
  }

  subscribeAiDecisionDiagnostics(listener: (receipt: AiDecisionDiagnosticReceipt) => void): () => void {
    this.aiDecisionDiagnosticListeners.add(listener);
    return () => this.aiDecisionDiagnosticListeners.delete(listener);
  }

  private retainAiDecisionDiagnostic(
    startEpoch: number,
    proposal: AiActionProposal,
    receipt: AiDecisionDiagnosticReceipt,
  ): void {
    if (!this.aiDecisionDiagnosticsEnabled || startEpoch !== this.aiDecisionDiagnosticsEpoch) return;
    const previous = this.tokenBySemanticOwner.get(proposal.semanticOwner);
    if (previous) this.receiptByToken.delete(previous);
    this.tokenBySemanticOwner.set(proposal.semanticOwner, proposal.token);
    this.receiptByToken.set(proposal.token, receipt);
  }

  private takeAiDecisionDiagnostic(token: string): AiDecisionDiagnosticReceipt | undefined {
    const receipt = this.receiptByToken.get(token);
    if (!receipt) return undefined;
    this.receiptByToken.delete(token);
    if (this.tokenBySemanticOwner.get(receipt.semanticOwner) === token) {
      this.tokenBySemanticOwner.delete(receipt.semanticOwner);
    }
    return receipt;
  }

  async initialize(): Promise<void> {
    this.disposed = false;
    this.registerDiagnostics();
    if (this.initialized) return;
    if (this.initPromise) return this.initPromise;
    const generation = this.lifecycleGeneration;
    const pending = (async () => {
      let candidateEngine: EngineWorkerClient | null = null;
      try {
        candidateEngine = new EngineWorkerClient();
        await candidateEngine.initialize();
        if (this.lifecycleGeneration !== generation) {
          throw new AdapterError(
            AdapterErrorCode.NOT_INITIALIZED,
            INITIALIZATION_CANCELED_MESSAGE,
            true,
          );
        }
        this.engine = candidateEngine;
      } catch (error) {
        candidateEngine?.dispose();
        if (this.lifecycleGeneration !== generation) {
          throw new AdapterError(
            AdapterErrorCode.NOT_INITIALIZED,
            INITIALIZATION_CANCELED_MESSAGE,
            true,
          );
        }
        // Worker creation or initialization failed — fall back to main-thread WASM
        console.warn(
          "Web Worker initialization failed, falling back to main-thread WASM",
          error,
        );
        const candidateFallback = await createMainThreadFallback();
        if (this.lifecycleGeneration !== generation) {
          throw new AdapterError(
            AdapterErrorCode.NOT_INITIALIZED,
            INITIALIZATION_CANCELED_MESSAGE,
            true,
          );
        }
        this.fallback = candidateFallback;
      }
      this.initialized = true;
    })();
    // If init rejects (worker AND fallback both fail), clear the cached promise
    // so a later call retries instead of replaying a stuck rejection forever.
    // `pending` is returned so the current caller still sees the error; only
    // future callers get a fresh attempt — matching the pre-dedupe semantics.
    pending.catch(() => {
      if (this.initPromise === pending) this.initPromise = null;
    });
    this.initPromise = pending;
    return pending;
  }

  // In-flight card-DB load dedupe. `cardDbLoaded` only flips true *after* the
  // ~3-5s fetch+parse completes, so without this every caller that arrives
  // during that window (menu warm racing bracket/compat/feed prewarm, all of
  // which call ensureCardDb directly and bypass cardDataStore's warmInFlight)
  // sees the flag still false and queues its own `loadCardDbFromUrl` on the
  // worker. The worker drains its queue serially, re-fetching and re-parsing
  // the full ~90 MB DB for each — a staggered burst of redundant loads.
  // Concurrent callers now share one load; mirrors `initPromise` above.
  private cardDbPromise: Promise<void> | null = null;

  // Why the failure is kept rather than only logged: `ensureCardDb` is
  // best-effort by design and resolves even when the load failed, so callers
  // that require the database cannot tell *why* it is absent. Without this the
  // engine worker answers them with "Card database not loaded", which names a
  // missing call rather than the real cause -- a schema-rejected pool reads as
  // a forgotten `loadCardDb`.
  private cardDbError: unknown = null;

  private ensureCardDb(): Promise<void> {
    if (this.cardDbLoaded) return Promise.resolve();
    if (this.cardDbPromise) return this.cardDbPromise;
    let becameReady = false;
    const pending = (async () => {
      try {
        if (this.engine) {
          const count = await this.engine.loadCardDbFromUrl();
          console.log(`Card database loaded in worker: ${count} cards`);
        } else if (this.fallback) {
          const count = await this.fallback.ensureCardDatabase();
          console.log(`Card database loaded: ${count} cards`);
        }
        if (this.disposed) return;
        this.cardDbLoaded = true;
        becameReady = true;
        if (this.engine && this.aiPool && !this.aiPool.isCardDbLoaded) {
          await this.ensureAiPool();
        }
        this.cardDbError = null;
      } catch (err) {
        this.cardDbError = err;
        console.warn("Failed to load card database:", err);
      }
    })();
    // Clear the in-flight ref once settled so a *failed* load (cardDbLoaded
    // still false) can be retried by a later caller. A successful load
    // short-circuits on the `cardDbLoaded` latch above and never re-enters.
    this.cardDbPromise = pending.finally(() => {
      this.cardDbPromise = null;
      if (becameReady && !this.disposed && sharedAdapter === this) {
        notifySharedCardDbReady();
      }
    });
    return this.cardDbPromise;
  }

  /** Drain the captured panic, defaulting to `null` for the main-thread
   *  fallback (no separate worker to query) or when the worker has died.
   *
   *  Bounded by a 250ms timer because a STATE_LOST sentinel can mean the
   *  worker itself crashed/restarted — in which case the round-trip never
   *  resolves and would hang every error path indefinitely. A live worker
   *  responds in <10ms (the read is a synchronous thread-local take); the
   *  timer only fires for dead workers, where treating the panic as
   *  "uncaptured" correctly falls back to the legacy STATE_LOST flow.
   */
  private takePanic = (): Promise<string | null> => {
    if (!this.engine) return Promise.resolve(null);
    const drain = this.engine.takeLastPanic().catch(() => null);
    const timeout = new Promise<null>((resolve) => setTimeout(() => resolve(null), 250));
    return Promise.race([drain, timeout]);
  };

  /**
   * Host a running Eye to Eye / Mouth to Mouth contest on this local engine: the
   * engine's state machine is advanced to the caller's clock and given the clicks
   * collected since the last call. See `drive_contest_js` in engine-wasm.
   */
  async driveContest(
    nowMs: number,
    aiPlayers: PlayerId[],
    clicks: ContestClickInput[],
    awayPlayers: PlayerId[] = [],
  ): Promise<ContestDriveResult> {
    this.assertInitialized("driveContest");
    try {
      const result = this.engine
        ? await this.engine.driveContest(nowMs, aiPlayers, awayPlayers, clicks)
        : await this.fallback!.driveContest(nowMs, aiPlayers, awayPlayers, clicks);
      this.invalidateAiDecisionDiagnostics();
      return result;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /** Open a takeback vote for `actor` on the hosted ledger (`request_takeback_js`). */
  async requestTakeback(actor: PlayerId, aiPlayers: PlayerId[]): Promise<TakebackReply> {
    this.assertInitialized("requestTakeback");
    try {
      const reply = this.engine
        ? await this.engine.requestTakeback(actor, aiPlayers)
        : await this.fallback!.requestTakeback(actor, aiPlayers);
      this.invalidateAiDecisionDiagnostics();
      return reply;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /** Record `actor`'s vote on the open takeback (`respond_takeback_js`). */
  async respondTakeback(
    actor: PlayerId,
    approve: boolean,
    aiPlayers: PlayerId[],
  ): Promise<TakebackReply> {
    this.assertInitialized("respondTakeback");
    try {
      const reply = this.engine
        ? await this.engine.respondTakeback(actor, approve, aiPlayers)
        : await this.fallback!.respondTakeback(actor, approve, aiPlayers);
      this.invalidateAiDecisionDiagnostics();
      return reply;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /** Withdraw `actor`'s own open takeback request (`cancel_takeback_js`). */
  async cancelTakeback(actor: PlayerId): Promise<TakebackReply> {
    this.assertInitialized("cancelTakeback");
    try {
      return this.engine
        ? await this.engine.cancelTakeback(actor)
        : await this.fallback!.cancelTakeback(actor);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /** The open takeback vote, if any (`pending_takeback_js`). */
  async pendingTakeback(): Promise<TakebackVote | null> {
    this.assertInitialized("pendingTakeback");
    try {
      return this.engine
        ? await this.engine.pendingTakeback()
        : await this.fallback!.pendingTakeback();
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async submitAction(action: GameAction, actor: PlayerId): Promise<SubmitResult> {
    this.assertInitialized("submitAction");
    try {
      const submit = () => this.engine
        ? this.engine.submitAction(actor, action)
        : this.fallback!.submitAction(action, actor);
      let result: SubmitResult;
      try {
        result = await submit();
      } catch (error) {
        if (!isDebugCreateCard(action) || !isDebugCreateCardDbMissing(error)) throw error;
        await this.ensureCardDb();
        result = await submit();
      }
      this.invalidateAiDecisionDiagnostics();
      return result;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async submitInteraction(
    submission: InteractionSubmission,
    actor: PlayerId,
    atMs?: number,
  ): Promise<SubmitResult> {
    this.assertInitialized("submitInteraction");
    try {
      const outcome = this.engine
        ? await this.engine.submitInteraction(actor, submission, atMs)
        : await this.fallback!.submitInteraction(submission, actor, atMs);
      this.invalidateAiDecisionDiagnostics();
      if (outcome && typeof outcome === "object" && "status" in outcome) {
        const interactionOutcome = outcome as { status: "Applied" | "Rejected"; result?: { events?: GameEvent[]; log_entries?: GameLogEntry[] }; is_saying?: boolean; rejection?: unknown };
        if (interactionOutcome.status === "Applied") {
          return {
            events: interactionOutcome.result?.events ?? [],
            log_entries: interactionOutcome.result?.log_entries ?? [],
            is_saying: interactionOutcome.is_saying ?? false,
          };
        } else {
          throw new AdapterError("WASM_ERROR", "Interaction rejected", true);
        }
      }
      // Fallback for native bridge compatibility
      return outcome as SubmitResult;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async previewManaPayment(action: GameAction, actor: PlayerId): Promise<ObjectId[]> {
    this.assertInitialized("previewManaPayment");
    try {
      if (this.engine) return await this.engine.previewManaPayment(actor, action);
      return await this.fallback!.previewManaPayment(action, actor);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async previewInteraction(
    request: InteractionPreviewRequest,
    actor: PlayerId,
  ): Promise<InteractionPreview> {
    this.assertInitialized("previewInteraction");
    try {
      if (this.engine) return await this.engine.previewInteraction(actor, request);
      return await this.fallback!.previewInteraction(request, actor);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getState(): Promise<GameState> {
    this.assertInitialized("getState");
    try {
      // WASM `get_game_state` now returns ClientGameState { state, derived }.
      // Flatten to the store's GameState shape by attaching `derived` as an
      // optional field on the state object. Components that don't consume
      // derived (the vast majority) see no change.
      const wrapped = this.engine
        ? await this.engine.getState()
        : await this.fallback!.getState();
      return unwrapClientGameState(wrapped);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /**
   * Ask the engine to disclose every hand in this seat's projection (the
   * "Show AI Hand" toggle). The engine honors it only for a seat with debug
   * identity access; the next snapshot carries the result.
   */
  async setDebugHandReveal(enabled: boolean): Promise<void> {
    // Every engine game install starts with hands hidden, so withdrawing the
    // request from an engine that is not (or no longer) running is a no-op —
    // e.g. the game page's cleanup racing adapter disposal.
    if (!enabled && !this.initialized) return;
    this.assertInitialized("setDebugHandReveal");
    try {
      if (this.engine) await this.engine.setDebugHandReveal(enabled);
      else await this.fallback!.setDebugHandReveal(enabled);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getFilteredState(viewerId: number): Promise<GameState> {
    this.assertInitialized("getFilteredState");
    try {
      const wrapped = this.engine
        ? await this.engine.getFilteredState(viewerId)
        : await this.fallback!.getFilteredState(viewerId);
      return unwrapClientGameState(wrapped);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  // The in-browser engine serves one local seat (`PLAYER_ID`); every legal-action
  // read below asks the engine for that seat's own list.
  async getLegalActions(): Promise<LegalActionsResult> {
    this.assertInitialized("getLegalActions");
    try {
      if (this.engine) return await this.engine.getLegalActions(PLAYER_ID);
      return await this.fallback!.getLegalActions(PLAYER_ID);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getLegalActionsForViewer(viewerId: number): Promise<LegalActionsResult> {
    this.assertInitialized("getLegalActionsForViewer");
    try {
      if (this.engine) return await this.engine.getLegalActionsForViewer(viewerId);
      return await this.fallback!.getLegalActionsForViewer(viewerId);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /**
   * Atomic state + legal-actions pair, stamped when the response ARRIVES.
   *
   * Worker responses post in worker-processing order and awaiting callers
   * resume in resolution order, so stamping here reproduces engine order even
   * with concurrent callers. The `state` half gets the same
   * `unwrapClientGameState` envelope flatten `getState` applies — without it a
   * raw `{ state, derived }` envelope would reach the store and silently break
   * every `derived` consumer.
   */
  async getSnapshot(): Promise<EngineSnapshot> {
    this.assertInitialized("getSnapshot");
    try {
      const raw = this.engine
        ? await this.engine.getSnapshot(PLAYER_ID)
        : await this.fallback!.getSnapshot(PLAYER_ID);
      return normalizeLocalSnapshot(raw);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getViewerSnapshot(viewerId: number): Promise<ViewerSnapshot> {
    this.assertInitialized("getViewerSnapshot");
    try {
      const wrapped = this.engine
        ? await this.engine.getViewerSnapshot(viewerId)
        : await this.fallback!.getViewerSnapshot(viewerId);
      // The `state` field needs the same client-side unwrap as `getFilteredState`
      // to normalize serde-wasm-bindgen oddities (Map-as-Object conversion etc).
      return { ...wrapped, state: unwrapClientGameState(wrapped.state) };
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getViewerTransitionSnapshot(
    viewerId: number,
    events: GameEvent[],
  ): Promise<ViewerTransitionSnapshot> {
    this.assertInitialized("getViewerTransitionSnapshot");
    try {
      const wrapped = this.engine
        ? await this.engine.getViewerTransitionSnapshot(viewerId, events)
        : await this.fallback!.getViewerTransitionSnapshot(viewerId, events);
      return { ...wrapped, state: unwrapClientGameState(wrapped.state) };
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getAiActionProposal(
    difficulty: string,
    playerId: number,
  ): Promise<AiActionProposal | null> {
    this.assertInitialized("getAiActionProposal");
    try {
      const captureEpoch = this.aiDecisionDiagnosticsEpoch;
      const capture = this.aiDecisionDiagnosticsEnabled;
      if (capture) {
        // Preserve the existing VeryHard score-worker route. Capturing may
        // observe its rebinding receipt, but never chooses a different path.
        if (difficulty === "VeryHard" && this.engine) {
          try {
            const state = unwrapClientGameState(await this.engine!.getState());
            if (state.waiting_for.type === "Priority") {
              const scores = await this.getAiPoolScores(this.engine, difficulty, playerId);
              if (scores?.length) {
                const captured = await this.engine!.getAiActionProposalFromScoresWithDiagnostics(
                  JSON.stringify(scores),
                  difficulty,
                  playerId,
                  Date.now(),
                );
                if (captured) {
                  this.retainAiDecisionDiagnostic(captureEpoch, captured.proposal, captured.receipt);
                  return captured.proposal;
                }
              }
            }
          } catch (error) {
            if (error instanceof Error && isStateLostMessage(error.message)) throw error;
            if (error instanceof AiPoolScoreTimeoutError) {
              const captured = await this.engine!.getAiTacticalActionProposalWithDiagnostics(
                difficulty,
                playerId,
              );
              if (captured) {
                this.retainAiDecisionDiagnostic(captureEpoch, captured.proposal, captured.receipt);
                return captured.proposal;
              }
            }
            console.warn("AI worker pool failed; using authoritative single worker", error);
          }
        }
        const captured = this.engine
          ? await this.engine.getAiActionProposalWithDiagnostics(difficulty, playerId)
          : await this.fallback!.getAiActionProposalWithDiagnostics(difficulty, playerId);
        if (captured) this.retainAiDecisionDiagnostic(captureEpoch, captured.proposal, captured.receipt);
        return captured?.proposal ?? null;
      }
      if (difficulty === "VeryHard" && this.engine) {
        try {
          // A snapshot can become stale while scoring. That is safe: the main
          // worker rebinds every score against a newly-issued contract below.
          const state = unwrapClientGameState(await this.engine.getState());
          if (state.waiting_for.type === "Priority") {
            const scores = await this.getAiPoolScores(this.engine, difficulty, playerId);
            if (scores?.length) {
              const proposal = await this.engine.getAiActionProposalFromScores(
                JSON.stringify(scores),
                difficulty,
                playerId,
                Date.now(),
              );
              if (proposal) return proposal;
            }
          }
        } catch (error) {
          if (error instanceof Error && isStateLostMessage(error.message)) throw error;
          if (error instanceof AiPoolScoreTimeoutError) {
            const proposal = await this.engine.getAiTacticalActionProposal(difficulty, playerId);
            if (proposal) return proposal;
          }
          console.warn("AI worker pool failed; using authoritative single worker", error);
        }
      }
      if (this.engine) return await this.engine.getAiActionProposal(difficulty, playerId);
      return await this.fallback!.getAiActionProposal(difficulty, playerId);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getAiLoopKeyProposal(seats: readonly number[]): Promise<AiActionProposal | null> {
    this.assertInitialized("getAiLoopKeyProposal");
    try {
      if (this.engine) return await this.engine.getAiLoopKeyProposal(seats);
      return await this.fallback!.getAiLoopKeyProposal(seats);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getAiTacticalActionProposal(
    difficulty: string,
    playerId: number,
  ): Promise<AiActionProposal | null> {
    this.assertInitialized("getAiTacticalActionProposal");
    try {
      if (this.engine) return await this.engine.getAiTacticalActionProposal(difficulty, playerId);
      return await this.fallback!.getAiTacticalActionProposal(difficulty, playerId);
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /**
   * Engine-authored LLM request for this seat's current decision.
   *
   * Returns `null` on any engine error rather than throwing: an LLM seat that
   * cannot build a request falls back to the heuristic AI, and a network-shaped
   * failure must never take the game down with it.
   */
  async buildLlmDecisionRequest(
    difficulty: string,
    playerId: number,
    endpointJson: string,
    historyJson: string,
    settingsRevision: number,
    clock: LlmClockReading,
  ): Promise<LlmDecisionRequestResult | null> {
    this.assertInitialized("buildLlmDecisionRequest");
    try {
      if (this.engine) {
        return await this.engine.buildLlmDecisionRequest(
          difficulty,
          playerId,
          endpointJson,
          historyJson,
          settingsRevision,
          clock,
        );
      }
      return await this.fallback!.buildLlmDecisionRequest(
        difficulty,
        playerId,
        endpointJson,
        historyJson,
        settingsRevision,
        clock,
      );
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async getAiActionProposalFromLlmResponse(
    playerId: number,
    fingerprint: string,
    threadTurn: number | null,
    provider: string,
    status: number,
    responseBody: string,
    clock: LlmClockReading,
  ): Promise<AiLlmProposalResult | null> {
    this.assertInitialized("getAiActionProposalFromLlmResponse");
    try {
      if (this.engine) {
        return await this.engine.getAiActionProposalFromLlmResponse(
          playerId,
          fingerprint,
          threadTurn,
          provider,
          status,
          responseBody,
          clock,
        );
      }
      return await this.fallback!.getAiActionProposalFromLlmResponse(
        playerId,
        fingerprint,
        threadTurn,
        provider,
        status,
        responseBody,
        clock,
      );
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  async llmProviderCatalog(): Promise<unknown> {
    this.assertInitialized("llmProviderCatalog");
    if (this.engine) return await this.engine.llmProviderCatalog();
    return this.fallback!.llmProviderCatalog();
  }

  async submitAiActionProposal(
    proposal: AiActionProposal,
  ): Promise<AiProposalSubmission> {
    this.assertInitialized("submitAiActionProposal");
    try {
      const outcome = this.engine
        ? await this.engine.submitAiActionProposal(proposal)
        : await this.fallback!.submitAiActionProposal(proposal);
      if (outcome.status === "applied") {
        const receipt = this.takeAiDecisionDiagnostic(proposal.token);
        if (receipt && this.aiDecisionDiagnosticsEnabled) {
          for (const listener of this.aiDecisionDiagnosticListeners) listener(receipt);
        }
        this.invalidateAiDecisionDiagnostics();
      } else if (outcome.status === "stale") {
        this.takeAiDecisionDiagnostic(proposal.token);
      }
      return outcome;
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  private trackAiPoolWork(pending: Promise<AiWorkerPool | null>): Promise<AiWorkerPool | null> {
    this.aiPoolPromise = pending;
    const clear = () => {
      if (this.aiPoolPromise === pending) this.aiPoolPromise = null;
    };
    void pending.then(clear, clear);
    return pending;
  }

  /** Discard an optional scorer without affecting the authoritative worker. */
  private disableAiPool(generation: number): void {
    if (generation !== this.aiPoolGeneration) return;
    this.aiPoolGeneration += 1;
    this.aiPoolPromise = null;
    this.aiPool?.dispose();
    this.aiPool = null;
    this.aiPoolFailed = true;
  }

  private async getAiPoolScores(
    engine: EngineWorkerClient,
    difficulty: string,
    playerId: number,
  ): Promise<[GameAction, number][] | null> {
    const pool = await this.ensureAiPool();
    if (!pool) return null;
    const generation = this.aiPoolGeneration;
    const stateJson = await engine.exportState();
    if (generation !== this.aiPoolGeneration) return null;
    let timeoutId: ReturnType<typeof setTimeout> | undefined;

    try {
      return await Promise.race([
        pool.getAiScoredCandidates(stateJson, difficulty, playerId),
        new Promise<never>((_, reject) => {
          timeoutId = setTimeout(() => {
            reject(new AiPoolScoreTimeoutError());
          }, AI_POOL_SCORE_TIMEOUT_MS);
        }),
      ]);
    } catch (error) {
      this.disableAiPool(generation);
      throw error;
    } finally {
      if (timeoutId !== undefined) clearTimeout(timeoutId);
    }
  }

  private async reloadAiPoolGameDb(
    engine: EngineWorkerClient,
    pool: AiWorkerPool,
    generation: number,
  ): Promise<AiWorkerPool | null> {
    try {
      const plan = await resolveAiPoolCardDbPlan(this.aiCardDataMode, engine);
      if (generation !== this.aiPoolGeneration || pool !== this.aiPool) return null;
      if (plan.kind === "unbounded") {
        pool.dispose();
        this.aiPool = null;
        this.aiPoolUnboundedGame = true;
        return null;
      }
      await applyAiPoolCardDbPlan(plan, pool);
      if (generation !== this.aiPoolGeneration || pool !== this.aiPool) {
        // A reset may have started a new game while this old subset loaded.
        // Never let that result become usable by the next decision.
        pool.invalidateCardDb();
        return null;
      }
      return pool;
    } catch (error) {
      if (generation === this.aiPoolGeneration && pool === this.aiPool) {
        console.warn("Failed to load bounded card DB into AI pool", error);
      }
      return null;
    }
  }

  private ensureAiPool(): Promise<AiWorkerPool | null> {
    if (!this.engine || !this.cardDbLoaded || this.aiPoolUnboundedGame || isMemoryConstrainedDevice()) {
      return Promise.resolve(null);
    }
    if (this.aiPoolPromise) return this.aiPoolPromise;
    if (this.aiPool) {
      return this.aiPool.isCardDbLoaded
        ? Promise.resolve(this.aiPool)
        : this.trackAiPoolWork(this.reloadAiPoolGameDb(this.engine, this.aiPool, this.aiPoolGeneration));
    }
    if (this.aiPoolFailed) return Promise.resolve(null);
    return this.trackAiPoolWork(this.createAiPool(this.aiPoolGeneration));
  }

  private async createAiPool(generation: number): Promise<AiWorkerPool | null> {
    let candidate: AiWorkerPool | null = null;
    try {
      const plan: AiPoolCardDbPlan = await resolveAiPoolCardDbPlan(this.aiCardDataMode, this.engine!);
      if (generation !== this.aiPoolGeneration) return null;
      if (plan.kind === "unbounded") {
        this.aiPoolUnboundedGame = true;
        return null;
      }
      const workers = Math.max(2, Math.min((navigator.hardwareConcurrency ?? 0) - 1, 4));
      candidate = new AiWorkerPool(workers);
      await candidate.initialize();
      await applyAiPoolCardDbPlan(plan, candidate);
      if (generation !== this.aiPoolGeneration) {
        candidate.dispose();
        return null;
      }
      this.aiPool = candidate;
      return candidate;
    } catch (error) {
      candidate?.dispose();
      if (generation === this.aiPoolGeneration) {
        this.aiPool = null;
        this.aiPoolFailed = true;
      }
      console.warn("AI worker pool unavailable; using authoritative single worker", error);
      return null;
    }
  }

  private async requireCardDb(): Promise<void> {
    await this.ensureCardDb();
    // Soft-failed ensureCardDb leaves cardDbLoaded false and skips
    // rehydrate_game_from_card_db — restored CardName NamedChoices then have
    // empty legal actions and softlock the AI (#6393). Refuse DB-less restore
    // / P2P host resume the same way warmCardDatabase surfaces load failure.
    // Every caller that reads CARD_DB goes through here, so the cause travels
    // with the refusal instead of staying behind in a console warning.
    if (!this.cardDbLoaded) {
      // `new Error(msg, { cause })` is ES2022 and this bundle targets ES2020,
      // so the cause is attached the way `network/connection.ts` does it.
      const error = new CardDatabaseUnavailable(
        `Card database failed to load${describeCardDbError(this.cardDbError)}`,
      );
      Object.assign(error, { cause: this.cardDbError });
      throw error;
    }
  }

  async restoreState(state: PersistedGameState, source?: GameRestoreSource, admit?: LocalInstallAdmission): Promise<void> {
    this.assertInitialized("restoreState");
    try {
      await this.requireCardDb();
      const json = JSON.stringify(state);
      const backend = this.engine ?? this.fallback!;
      if (admit && !admit()) throw new LocalInstallationSuperseded();
      if (source !== undefined) await backend.restoreState(json, source);
      else await backend.restoreState(json);
    } catch (error) {
      if (admit && !admit()) throw new LocalInstallationSuperseded();
      throw normalizeRestoreError(error);
    }
    this.invalidateAiDecisionDiagnostics();
  }

  /**
   * Asks the engine whether it accepts a save from outside, without keeping it:
   * the game's route restores it again from storage. A game installed after
   * this one is left alone.
   */
  async admitExternalSave(state: PersistedGameState): Promise<void> {
    this.assertInitialized("admitExternalSave");
    try {
      await this.requireCardDb();
      const json = JSON.stringify(state);
      const engine = this.engine;
      const fallback = engine ? undefined : this.fallback!;
      const backend = engine ?? fallback!;
      // Posted back to back: the engine runs these in order with nothing in
      // between, so the snapshot names the installation this restore made.
      const restored = backend.restoreState(json, "external");
      const snapshot = backend.getSnapshot(PLAYER_ID);
      const [, read] = await Promise.all([restored, snapshot.catch(() => null)]);
      const installation = read?.localPosition?.installation;
      if (!installation) return;
      if (engine) await engine.resetGame(installation);
      else await fallback!.resetGameState(installation);
    } catch (error) {
      throw normalizeRestoreError(error);
    }
    this.invalidateAiDecisionDiagnostics();
  }

  async captureLocalCheckpoint(expectedPosition?: string): Promise<LocalCaptureResult> {
    this.assertInitialized("captureLocalCheckpoint");
    const engine = this.engine;
    const backend = engine ?? this.fallback!;
    let captured: LocalCaptureWire;
    try {
      captured = await backend.captureLocalCheckpoint(expectedPosition);
    } catch (error) {
      throw await classifyEngineErrorAsync(error, this.takePanic);
    }
    if (engine && captured.kind === "captured") {
      const { json, context } = captured;
      let state: TrustedGameStateEnvelope | undefined;
      return {
        kind: "captured", context, json,
        get state() { return state ??= decodeTrustedCheckpoint(json); },
      };
    }
    return decodeLocalCapture(captured);
  }

  async resumeLocalGame(
    saved: PersistedGameState | null,
    checkpoints: readonly PersistedGameState[],
    admit: LocalInstallAdmission,
    recovery?: LocalRecoveryIntent,
    readPreferences?: () => LocalResumePreferences,
    observer?: LocalResumeObserver,
  ): Promise<LocalResumeInstall> {
    this.assertInitialized("resumeLocalGame");
    let execution: LocalResumeExecution = { kind: "unposted" };
    let admitted = false;
    const onAdmitted = observer && (() => {
      admitted = true;
      execution = { kind: "unknown" };
      observer.admitted();
    });
    try {
      await this.requireCardDb();
      const json = saved === null ? null : JSON.stringify(saved);
      const stored = checkpoints.map((checkpoint) => JSON.stringify(checkpoint));
      if (!admit()) return { kind: "superseded" };
      const engine = this.engine;
      const fallback = engine ? undefined : this.fallback!;
      let resumed: LocalResumeWireReply;
      if (engine) {
        const preferences = readPreferences?.();
        if (onAdmitted) {
          if (!admit()) return { kind: "superseded" };
          resumed = await engine.resumeLocalGame(json, stored, PLAYER_ID, recovery, preferences, onAdmitted);
        } else if (preferences) resumed = await engine.resumeLocalGame(json, stored, PLAYER_ID, recovery, preferences);
        else if (recovery) resumed = await engine.resumeLocalGame(json, stored, PLAYER_ID, recovery);
        else resumed = await engine.resumeLocalGame(json, stored, PLAYER_ID);
      } else if (onAdmitted) {
        resumed = await fallback!.resumeLocalGame(json, stored, PLAYER_ID, admit, recovery, readPreferences, onAdmitted);
      } else {
        resumed = await fallback!.resumeLocalGame(json, stored, PLAYER_ID, admit, recovery, readPreferences);
      }
      if (admitted && !("kind" in resumed)) {
        const pair = resumed.snapshot;
        const position = pair?.localPosition;
        const installation = position?.installation;
        if (typeof installation === "string" && installation && typeof position?.position === "string"
          && position.position && pair.state && pair.legalResult) {
          execution = {
            kind: "installed",
            clearIfCurrent: async () => {
              if (engine && this.engine === engine) return engine.resetGame(installation);
              if (fallback && !this.engine && this.fallback === fallback) {
                return await fallback.resetGameState(installation) === true;
              }
              return false;
            },
          };
        }
      }
      if (!admit()) return { kind: "superseded" };
      if ("kind" in resumed) {
        return resumed.kind === "current"
          ? { kind: "current", snapshot: normalizeLocalSnapshot(resumed.snapshot) }
          : resumed;
      }
      this.invalidateAiDecisionDiagnostics();
      const { persistence, ...result } = resumed;
      const snapshot = normalizeLocalSnapshot(result.snapshot);
      if (persistence.kind === "captured") {
        try {
          const captured = decodeLocalCapture(persistence.captured);
          if (captured.kind !== "captured" || captured.context.position !== snapshot.localPosition?.position) {
            throw new Error("Resumed save capture does not belong to its installed snapshot");
          }
          return { kind: "installed", result: { ...result, snapshot, persistence: { kind: "captured", captured: captured.state } } };
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          return { kind: "installed", result: { ...result, snapshot, persistence: { kind: "failed", message } } };
        }
      }
      return { kind: "installed", result: { ...result, snapshot, persistence } };
    } catch (error) {
      const normalized = error instanceof EngineRestoreRefusal || isIncompatibleSaveRefusal(error)
        ? normalizeRestoreError(error)
        : error;
      if (admitted && normalized instanceof AdapterError && normalized.code === AdapterErrorCode.ENGINE_OCCUPIED) {
        execution = { kind: "occupied" };
      }
      if (!admit()) return { kind: "superseded" };
      const classified = await classifyEngineErrorAsync(normalized, this.takePanic);
      if (!admit()) return { kind: "superseded" };
      throw classified;
    } finally {
      observer?.settled(execution);
    }
  }

  async mutateLocal(
    request: LocalMutationRequest,
    admission: LocalMutationAdmission,
  ): Promise<LocalMutationResult> {
    this.assertInitialized("mutateLocal");
    let posted = false;
    const registerPost = () => {
      posted = true;
      admission.posted();
    };
    try {
      const post = (): Promise<LocalMutationWire> => {
        if (!admission.admit()) throw new LocalInstallationSuperseded();
        if (this.engine) return this.engine.mutateLocal(request, PLAYER_ID, registerPost);
        registerPost();
        return this.fallback!.mutateLocal(request, PLAYER_ID, admission.admit);
      };
      let raw: LocalMutationWire;
      try {
        raw = await post();
      } catch (error) {
        if (request.command.kind !== "action" || !isDebugCreateCard(request.command.action)
          || !isDebugCreateCardDbMissing(error)) throw error;
        // This diagnostic is emitted before applying a creation.
        admission.failed(false);
        posted = false;
        await this.ensureCardDb();
        raw = await post();
      }
      let receipt: LocalMutationResult;
      if (raw.kind === "notApplied") {
        receipt = raw;
      } else {
        let checkpoint: LocalCheckpoint | undefined;
        if (raw.checkpoint?.kind === "captured" && raw.checkpoint.context.scope) {
          checkpoint = {
            state: JSON.parse(raw.checkpoint.json) as PersistedGameState,
            scope: raw.checkpoint.context.scope,
          };
        }
        let pair: Extract<LocalMutationResult, { kind: "completed" }>["pair"];
        if (raw.pair?.kind === "read") {
          try {
            pair = { kind: "read", snapshot: normalizeLocalSnapshot(raw.pair.snapshot) };
          } catch (error) {
            pair = { kind: "failed", message: error instanceof Error ? error.message : String(error) };
          }
        } else {
          pair = raw.pair;
        }
        receipt = { ...raw, checkpoint, pair };
        if (admission.admit() && receipt.after?.position !== receipt.before.position) this.invalidateAiDecisionDiagnostics();
      }
      admission.settled(receipt);
      return receipt;
    } catch (error) {
      admission.failed(posted && !(error instanceof LocalInstallationSuperseded));
      if (error instanceof LocalInstallationSuperseded) throw error;
      throw await classifyEngineErrorAsync(error, this.takePanic);
    }
  }

  async undoToCheckpoint(checkpoint: LocalCheckpoint): Promise<UndoOutcome> {
    this.assertInitialized("undoToCheckpoint");
    await this.requireCardDb();
    const json = JSON.stringify(checkpoint.state);
    try {
      const outcome = this.engine
        ? await this.engine.undoToCheckpoint(json, checkpoint.scope)
        : await this.fallback!.undoToCheckpoint(json, checkpoint.scope);
      if (outcome.status === "restored") this.invalidateAiDecisionDiagnostics();
      return outcome;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (message === "undo_to_checkpoint refused: checkpoint is outside the active game") {
        throw new AdapterError(AdapterErrorCode.STALE_ACTION, message, false);
      }
      throw normalizeRestoreError(await classifyEngineErrorAsync(error, this.takePanic));
    }
  }

  async resumeRestoredGameState(): Promise<RestoredGameStateResult> {
    this.assertInitialized("resumeRestoredGameState");
    try {
      const resumed = this.engine
        ? await this.engine.resumeRestoredGameState(PLAYER_ID)
        : await this.fallback!.resumeRestoredGameState(PLAYER_ID);
      this.invalidateAiDecisionDiagnostics();
      return {
        presentation: resumed.presentation,
        snapshot: normalizeLocalSnapshot(resumed.snapshot),
      };
    } catch (err) {
      throw await classifyEngineErrorAsync(err, this.takePanic);
    }
  }

  /**
   * Export the engine-authored trusted persistence envelope. The local store
   * may retain this opaque JSON, but only the engine decodes its private route
   * runtime on restore.
   */
  async exportPersistenceState(): Promise<string> {
    this.assertInitialized("exportPersistenceState");
    if (this.engine) return this.engine.exportState();
    return this.fallback!.exportState();
  }

  /**
   * Set the engine's multiplayer enforcement flag. While it is set, the Rust
   * side refuses `restore_game_state` (undo) and refuses a local
   * `initializeGame` — defense against any caller rewriting a multiplayer
   * game.
   *
   * Nothing in the client turns it *on*: the engine claims it itself, in the
   * same call that installs the host's game
   * (`initializeMultiplayerHostGame`, `resumeMultiplayerHostState`). This
   * method exists for the release side — `releaseHostSession` clears the flag
   * when a host session ends.
   */
  async setMultiplayerMode(enabled: boolean): Promise<void> {
    this.assertInitialized("setMultiplayerMode");
    if (this.engine) {
      await this.engine.setMultiplayerMode(enabled);
    } else {
      await this.fallback!.setMultiplayerMode(enabled);
    }
    this.invalidateAiDecisionDiagnostics();
  }

  async applySeatMutation(stateJson: string, mutationJson: string): Promise<unknown> {
    this.assertInitialized("applySeatMutation");
    // No `ensureCardDb()` here: `apply_seat_mutation` never reads CARD_DB. Its
    // `WasmDeckResolver` resolves only against the static `STARTER_DECKS` table
    // (crates/engine/src/starter_decks.rs) and otherwise clones the passed-in
    // name list, staying at the name-only layer — `initialize_game` re-resolves
    // against CARD_DB when the game actually starts. (The Rust doc comment on
    // `apply_seat_mutation` claiming it uses "the TLS card database" is stale;
    // read the resolver, not the doc comment.) Warming a ~100 MB DB for every
    // lobby seat change is pure cost, and on a host lobby it is a second
    // resident copy alongside the shared worker's.
    if (this.engine) {
      const result = await this.engine.applySeatMutation(stateJson, mutationJson);
      this.invalidateAiDecisionDiagnostics();
      return result;
    }
    const result = await this.fallback!.applySeatMutation(stateJson, mutationJson);
    this.invalidateAiDecisionDiagnostics();
    return result;
  }

  async projectSeatView(stateJson: string): Promise<unknown> {
    this.assertInitialized("projectSeatView");
    if (this.engine) {
      return this.engine.projectSeatView(stateJson);
    }
    return this.fallback!.projectSeatView(stateJson);
  }

  /**
   * Resume a P2P host session from a persisted `GameState`. Stamps a fresh
   * RNG seed (so continued play diverges from the pre-save sequence) and
   * atomically flips the engine's multiplayer flag. The engine must be
   * in its initial (post-`initialize()`) state — a prior game must be
   * cleared via `clear_game_state` first.
   *
   * Distinct from `restoreState` (undo semantics, deterministic re-seed).
   * Mirrors `server-core::GameSession::from_persisted`.
   */
  async resumeMultiplayerHostState(
    state: PersistedGameState,
    owner?: HostSessionOwner,
  ): Promise<RestoredGameStateResult> {
    this.assertInitialized("resumeMultiplayerHostState");
    // Same CARD_DB requirement as restoreState — resume rehydrates abilities
    // only when the DB is loaded (engine-wasm resume_multiplayer_host_state).
    await this.requireCardDb();
    const json = JSON.stringify(state);
    const resumed = this.engine
      ? await this.engine.resumeMultiplayerHostState(json, PLAYER_ID)
      : await this.fallback!.resumeMultiplayerHostState(json, PLAYER_ID, owner);
    this.invalidateAiDecisionDiagnostics();
    return {
      presentation: resumed.presentation,
      snapshot: {
        state: unwrapClientGameState(resumed.snapshot.state),
        legalResult: resumed.snapshot.legalResult,
        seq: nextSnapshotSeq(),
      },
    };
  }

  /** Clear the WASM game state without terminating the worker. */
  async resetGameState(): Promise<void> {
    this.aiPoolGeneration += 1;
    this.aiPoolPromise = null;
    this.aiPoolFailed = false;
    this.aiPoolUnboundedGame = false;
    if (this.aiCardDataMode !== "full") this.aiPool?.invalidateCardDb();
    if (this.engine) {
      await this.engine.resetGame();
    } else if (this.fallback) {
      await this.fallback.resetGameState();
    }
    this.invalidateAiDecisionDiagnostics();
  }

  async estimateBracket(request: BracketEstimateRequest): Promise<BracketEstimate | null> {
    await this.initialize();
    await this.requireCardDb();
    const estimate = this.engine
      ? await this.engine.estimateBracketForDeck(request)
      : await this.fallback!.estimateBracketForDeck(request);
    if (estimate === null || estimate === undefined) return null;
    if (isBracketEstimate(estimate)) return estimate;
    throw new Error("estimate_bracket_for_deck returned an invalid bracket estimate");
  }

  async deckSignals(deck: BracketDeckRequest): Promise<DeckSignals | null> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) {
      return this.engine.deckSignalsForDeck(deck);
    }
    return this.fallback!.deckSignalsForDeck(deck);
  }

  /**
   * Eagerly load the card database into the shared worker so later compat
   * checks and game init are instant. Public entry point for the menu/page
   * warm. Unlike the best-effort `ensureCardDb` (used by Debug CreateCard),
   * this surfaces failure so `cardDataStore` can show an `error` status — the
   * underlying cause is still logged inside `ensureCardDb`.
   */
  async warmCardDatabase(): Promise<void> {
    await this.initialize();
    await this.requireCardDb();
  }

  /**
   * Run a stateless deck-compatibility check against the shared worker's card
   * database. Replaces the former dedicated compatibility worker — one engine
   * instance now serves both compat checks and gameplay (a CARD_DB read only,
   * no game-state mutation), mirroring the existing `estimateBracket` query.
   */
  async checkDeckCompatibility(request: unknown): Promise<unknown> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) {
      return this.engine.evaluateDeckCompatibility(request);
    }
    return this.fallback!.evaluateDeckCompatibility(request);
  }

  /** The engine's canonical spelling of each of `names`, index-aligned, `null` where it has none. */
  async canonicalCardNames(names: string[]): Promise<(string | null)[]> {
    await this.initialize();
    await this.requireCardDb();
    const answer = this.engine
      ? await this.engine.canonicalCardNames(names)
      : await this.fallback!.canonicalCardNames(names);
    return answer as (string | null)[];
  }

  /**
   * ENFORCING deck/format check. Always returns a DEFINITE verdict —
   * `{ compatible: boolean, reasons: string[] }`, never a tri-state — backed by
   * the same authoritative `validate_deck_for_format` the engine runs at game
   * creation.
   *
   * For gate callers only (today: the P2P host's per-guest deck-kick check,
   * the draft match deck check in `stores/draftStore.ts`, and the imported-deck
   * launch format choice in `services/deckImport.ts`).
   * UI-hint callers must keep using {@link checkDeckCompatibility}: that one
   * deliberately answers "no opinion" for a Custom format, because the engine
   * genuinely cannot evaluate Custom legality yet — the honest answer for a
   * legality chip, and an unacceptable one for a kick decision.
   */
  async evaluateDeckFormatGate(request: unknown): Promise<unknown> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) {
      return this.engine.evaluateDeckFormatGate(request);
    }
    return this.fallback!.evaluateDeckFormatGate(request);
  }

  /**
   * Engine resource-bound check of one guest deck's printings sidecar (the P2P
   * host's admission, `P2PHostAdapter.handleNewGuest`). Resolves when the
   * sidecar is within the engine's bounds and rejects with the engine's reason
   * when it is not. Reads no card database, so it does not wait for one.
   */
  async checkDeckPrintingsBounds(printings: unknown): Promise<void> {
    await this.initialize();
    if (this.engine) {
      return this.engine.checkDeckPrintingsBounds(printings);
    }
    return this.fallback!.checkDeckPrintingsBounds(printings);
  }

  async resolveDeckPrintingFinishes(inputs: unknown): Promise<unknown> {
    await this.initialize();
    return (this.engine ?? this.fallback!).resolveDeckPrintingFinishes(inputs);
  }

  async admitDeckPrintings(printings: unknown): Promise<DeckPrinting[]> {
    await this.initialize();
    return await (this.engine ?? this.fallback!).admitDeckPrintings(printings) as DeckPrinting[];
  }

  async decodeDeckSleeve(sleeve: unknown): Promise<SleeveRef | undefined> {
    const bounded = boundedSleeveInput(sleeve);
    if (!bounded) return;
    await this.initialize();
    const decoded = await (this.engine ?? this.fallback!).decodeDeckSleeve(bounded);
    return (decoded ?? undefined) as SleeveRef | undefined;
  }

  /**
   * Axis A: ask the ENGINE to capture a lobby `FormatConfig` as a saved
   * custom-format definition. Rejects (with the engine's own message) for a
   * source format whose behavior cannot be represented — Planechase, Archenemy,
   * Momir, an already-Custom source, or an empty name. Needs no card database.
   */
  async customFormatFromLobbyConfig(name: string, formatConfig: unknown): Promise<unknown> {
    await this.initialize();
    if (this.engine) {
      return this.engine.customFormatFromLobbyConfig(name, formatConfig);
    }
    return this.fallback!.customFormatFromLobbyConfig(name, formatConfig);
  }

  /**
   * The single authoritative `CustomFormatRules -> FormatConfig` resolver.
   * Total and infallible. Never assemble a Custom `FormatConfig` client-side:
   * the engine re-derives it with this same function on deserialization and
   * rejects anything that differs. Needs no card database.
   */
  async formatConfigForCustomRules(customRules: unknown): Promise<unknown> {
    await this.initialize();
    if (this.engine) {
      return this.engine.formatConfigForCustomRules(customRules);
    }
    return this.fallback!.formatConfigForCustomRules(customRules);
  }

  /**
   * Run a stateless engine query (see `engine-queries.ts`) on this adapter's
   * engine, loading the card database first when the query reads it. This is
   * the only way UI code reaches the engine outside a game, so the tab keeps a
   * single engine instance.
   */
  async query<K extends EngineQueryName>(
    name: K,
    ...args: EngineQueryArgs<K>
  ): Promise<EngineQueryResult<K>> {
    await this.initialize();
    if (ENGINE_QUERIES[name].needsCardDb) await this.requireCardDb();
    if (this.engine) return this.engine.query(name, args);
    return this.fallback!.query(name, args);
  }

  /**
   * Display-only card queries share the authoritative engine worker and its
   * resident card database. Keeping these off the main-thread runtime avoids a
   * second WASM module + corpus allocation when card UI mounts during gameplay.
   */
  async getCardFaceData(cardName: string): Promise<unknown> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) return this.engine.getCardFaceData(cardName);
    return this.fallback!.getCardFaceData(cardName);
  }

  async getCardParseDetails(cardName: string): Promise<unknown> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) return this.engine.getCardParseDetails(cardName);
    return this.fallback!.getCardParseDetails(cardName);
  }

  async getCardRulings(cardName: string): Promise<unknown> {
    await this.initialize();
    await this.requireCardDb();
    if (this.engine) return this.engine.getCardRulings(cardName);
    return this.fallback!.getCardRulings(cardName);
  }

  /**
   * End a multiplayer host session's hold on this adapter — the single
   * authority for undoing a host session.
   *
   * A private host adapter is disposed after its queued reads and release
   * settle. The shared adapter keeps its worker — the card database and
   * TurboFan-compiled code stay resident — and clears only the multiplayer
   * flag plus game state the host installed. Branching on
   * identity (`sharedAdapter === this`) rather than a stored mode flag mirrors
   * `dispose()` below.
   *
   * `claimed` answers "did this host ever install engine state?", which only
   * the caller knows. Main-thread fallback callers also pass the opaque owner
   * handle they created before the install; a stale handle cannot release a
   * later host that reused the same shared runtime. An unclaimed host must
   * leave the shared engine completely untouched: a live local game may be
   * running on it.
   */
  async releaseHostSession(claimed: boolean, owner?: HostSessionOwner): Promise<void> {
    if (sharedAdapter !== this) {
      if (claimed && this.fallback) {
        if (!owner) throw new Error("Main-thread host release requires its owner handle");
        try {
          await this.fallback.releaseHostSession(owner);
        } finally {
          this.dispose();
        }
        return;
      }
      if (claimed && this.engine) {
        // Final recipient reads may already be posted. Release in worker order,
        // just like the shared-worker branch, rather than terminating the worker
        // underneath those reads. No guest receipt participates in this release.
        const flagCleared = this.setMultiplayerMode(false);
        const stateCleared = this.resetGameState();
        try {
          await Promise.all([flagCleared, stateCleared]);
        } finally {
          this.dispose();
        }
        return;
      }
      this.dispose();
      return;
    }
    if (!claimed) return;
    if (this.fallback) {
      if (!owner) throw new Error("Main-thread host release requires its owner handle");
      await this.fallback.releaseHostSession(owner);
      return;
    }
    // No await between the two posts. `EngineWorkerClient.request` posts
    // inside a synchronously-executed promise executor, and neither method
    // awaits before reaching it, so the worker sees them back to back — an
    // `initializeGame` from a later mount cannot land in between.
    const flagCleared = this.setMultiplayerMode(false);
    const stateCleared = this.resetGameState();
    await Promise.all([flagCleared, stateCleared]);
  }

  dispose(): void {
    this.disposed = true;
    this.unregisterDiagnostics?.();
    this.unregisterDiagnostics = null;
    this.setAiDecisionDiagnosticsEnabled(false);
    this.aiDecisionDiagnosticListeners.clear();
    this.lifecycleGeneration += 1;
    this.aiPoolGeneration += 1;
    // Clear the singleton reference so getSharedAdapter() creates a fresh
    // instance if called after dispose (e.g., error recovery code paths).
    if (sharedAdapter === this) sharedAdapter = null;
    // Release this facade's decoder sessions before the worker goes away, so
    // another facade sharing the runtime cannot keep a stale baseline.
    for (const close of [...this.stateCodecLeases]) close();
    this.stateCodecLeases.clear();
    this.engine?.dispose();
    this.engine = null;
    this.aiPool?.dispose();
    this.aiPool = null;
    this.aiPoolPromise = null;
    this.aiPoolFailed = false;
    this.aiPoolUnboundedGame = false;
    this.fallback = null;
    this.initialized = false;
    this.initPromise = null;
    this.cardDbLoaded = false;
    this.cardDbPromise = null;
  }

  async ping(): Promise<string> {
    this.assertInitialized("ping");
    if (this.engine) {
      return this.engine.ping();
    }
    return this.fallback!.ping();
  }

  /**
   * Open one decoder session against this adapter's engine. The endpoint and
   * lifecycle generation are captured now, so a later `getSharedAdapter()`
   * lookup, disposal, or replacement runtime cannot retarget the session.
   *
   * The returned lease is live until `close()`; closing it never resets the
   * game, disposes the shared engine, or affects another session.
   * `ifReady` warms a cold runtime in the background without delaying the
   * caller or allocating a lease when that startup eventually completes.
   * A warm runtime still opens its lease asynchronously; best-effort socket
   * callers must race that promise with capability discovery, not await it.
   */
  async openStateCodecSession(
    startup: "wait" | "ifReady" = "wait",
  ): Promise<StateCodecSession | null> {
    if (startup === "ifReady") {
      if (this.disposed) return null;
      if (!this.initialized) {
        void this.initialize().catch(() => undefined);
        return null;
      }
    } else {
      await this.initialize();
    }
    if (this.disposed) return null;
    const generation = this.lifecycleGeneration;
    if (this.engine) {
      const engine = this.engine;
      const sessionId = await engine.openStateCodec();
      return this.adoptStateCodecSession(
        generation,
        () => engine.closeStateCodec(sessionId),
        (frame) => engine.decodeStateCodec(sessionId, frame),
      );
    }
    const fallback = this.fallback;
    if (!fallback) return null;
    const sessionId = await fallback.openStateCodecSession();
    return this.adoptStateCodecSession(
      generation,
      () => fallback.closeStateCodecSession(sessionId),
      // The fallback cannot preempt synchronous main-thread WASM; the deadline
      // is caller-visible only, and a late result is fenced by settle-once.
      (frame) => withDeadline(
        fallback.decodeStateCodecSession(sessionId, frame),
        STATE_CODEC_DECODE_TIMEOUT_MS,
      ),
    );
  }

  private adoptStateCodecSession(
    generation: number,
    closeRemote: () => Promise<void>,
    decodeRemote: (frame: Uint8Array) => Promise<StateCodecDecodeResult>,
  ): StateCodecSession | null {
    let released = false;
    const close = () => {
      if (released) return;
      released = true;
      this.stateCodecLeases.delete(close);
      void closeRemote().catch(() => undefined);
    };
    if (this.disposed || this.lifecycleGeneration !== generation) {
      // Opened against a runtime this facade no longer owns: release it now
      // rather than orphaning the session.
      close();
      return null;
    }
    const session: StateCodecSession = {
      decode: async (frame) => {
        if (released) throw new StateCodecLifecycleError("State codec session is closed.");
        const result = await decodeRemote(frame);
        if (released || this.disposed || this.lifecycleGeneration !== generation) {
          throw new StateCodecLifecycleError("State codec session is closed.");
        }
        return result;
      },
      close,
    };
    this.stateCodecLeases.add(close);
    return session;
  }

  async initializeGame(
    deckData?: unknown,
    formatConfig?: FormatConfig,
    playerCount?: number,
    matchConfig?: MatchConfig,
    firstPlayer?: number,
    admit?: LocalInstallAdmission,
    acceptedRegistrations?: AcceptedLimitedRegistrations,
  ): Promise<SubmitResult> {
    this.assertInitialized("initializeGame");
    try {
      if (deckData) await this.requireCardDb();
    } catch (error) {
      if (admit && !admit()) throw new LocalInstallationSuperseded();
      throw error;
    }
    const draftMinimum = draftSessionAuthorityOf(formatConfig);
    const seed = Math.floor(Math.random() * Number.MAX_SAFE_INTEGER);
    if (admit && !admit()) throw new LocalInstallationSuperseded();
    if (this.engine) {
      const result = await this.engine.initializeGame(
        deckData ?? null,
        seed,
        formatConfig ?? null,
        matchConfig ?? null,
        playerCount,
        firstPlayer,
        draftMinimum,
        ...(acceptedRegistrations === undefined ? [] : [acceptedRegistrations]),
      );
      this.invalidateAiDecisionDiagnostics();
      return result;
    }
    const result = await this.fallback!.initializeGame(
      deckData ?? null,
      seed,
      formatConfig ?? null,
      matchConfig ?? null,
      playerCount,
      firstPlayer,
      draftMinimum,
      ...(acceptedRegistrations === undefined ? [] : [acceptedRegistrations]),
    );
    this.invalidateAiDecisionDiagnostics();
    return result;
  }

  /**
   * Start a P2P host's game. The engine refuses if it already holds a game and
   * claims the multiplayer flag in the same call that installs the state, so a
   * host sharing this worker with local play can neither destroy nor be
   * destroyed by the other session. Rejects with
   * `AdapterErrorCode.ENGINE_OCCUPIED` when the engine is occupied; nothing in
   * the engine changed on that path, so callers have nothing to compensate.
   */
  async initializeMultiplayerHostGame(
    deckData?: unknown,
    formatConfig?: FormatConfig,
    playerCount?: number,
    matchConfig?: MatchConfig,
    firstPlayer?: number,
    owner?: HostSessionOwner,
    retainedDeckPrintings?: true,
    acceptedRegistrations?: AcceptedLimitedRegistrations,
  ): Promise<SubmitResult> {
    this.assertInitialized("initializeMultiplayerHostGame");
    if (deckData) {
      await this.requireCardDb();
    }
    const draftMinimum = draftSessionAuthorityOf(formatConfig);
    const seed = Math.floor(Math.random() * Number.MAX_SAFE_INTEGER);
    if (this.engine) {
      const result = await this.engine.initializeMultiplayerHostGame(
        deckData ?? null,
        seed,
        formatConfig ?? null,
        matchConfig ?? null,
        playerCount,
        firstPlayer,
        draftMinimum,
        retainedDeckPrintings,
        ...(acceptedRegistrations === undefined ? [] : [acceptedRegistrations]),
      );
      this.invalidateAiDecisionDiagnostics();
      return result;
    }
    const result = await this.fallback!.initializeMultiplayerHostGame(
      deckData ?? null,
      seed,
      formatConfig ?? null,
      matchConfig ?? null,
      playerCount,
      firstPlayer,
      owner,
      draftMinimum,
      retainedDeckPrintings,
      ...(acceptedRegistrations === undefined ? [] : [acceptedRegistrations]),
    );
    this.invalidateAiDecisionDiagnostics();
    return { events: result.events, log_entries: result.log_entries };
  }

  /** Expose the worker client for AI pool state export (Phase 4). */
  getEngineClient(): EngineWorkerClient | null {
    return this.engine;
  }

  private assertInitialized(operation: keyof WasmAdapter): void {
    if (!this.initialized) {
      const engine = this.diagnosticSnapshot();
      recordDiagnostic({ kind: "engine-not-initialized", observedAt: engine.observedAt, operation, engine });
      trackEvent("wasm_not_initialized", {
        operation,
        initializing: engine.initializing,
        disposed: engine.disposed,
        observed_at: engine.observedAt,
      });
      throw new AdapterError(
        AdapterErrorCode.NOT_INITIALIZED,
        "Adapter not initialized. Call initialize() first.",
        true,
      );
    }
  }
}

// ── Main-Thread Fallback ─────────────────────────────────────────────────
// Only used when Web Worker creation fails.

interface MainThreadFallback {
  ensureCardDatabase(): Promise<number>;
  driveContest(
    nowMs: number,
    aiPlayers: PlayerId[],
    awayPlayers: PlayerId[],
    clicks: ContestClickInput[],
  ): Promise<ContestDriveResult>;
  requestTakeback(actor: PlayerId, aiPlayers: PlayerId[]): Promise<TakebackReply>;
  respondTakeback(actor: PlayerId, approve: boolean, aiPlayers: PlayerId[]): Promise<TakebackReply>;
  cancelTakeback(actor: PlayerId): Promise<TakebackReply>;
  pendingTakeback(): Promise<TakebackVote | null>;
  submitAction(action: GameAction, actor: PlayerId): Promise<SubmitResult>;
  submitInteraction(submission: InteractionSubmission, actor: PlayerId, atMs?: number): Promise<SubmitResult>;
  previewManaPayment(action: GameAction, actor: PlayerId): Promise<ObjectId[]>;
  previewInteraction(
    request: InteractionPreviewRequest,
    actor: PlayerId,
  ): Promise<InteractionPreview>;
  getState(): Promise<GameState>;
  setDebugHandReveal(enabled: boolean): Promise<void>;
  getFilteredState(viewerId: number): Promise<GameState>;
  getLegalActions(viewerId: number): Promise<LegalActionsResult>;
  getSnapshot(viewerId: number): Promise<LocalSnapshotPair>;
  getLegalActionsForViewer(viewerId: number): Promise<LegalActionsResult>;
  getViewerSnapshot(viewerId: number): Promise<ViewerSnapshot>;
  getViewerTransitionSnapshot(
    viewerId: number,
    events: GameEvent[],
  ): Promise<ViewerTransitionSnapshot>;
  getAiActionProposal(difficulty: string, playerId: number): Promise<AiActionProposal | null>;
  getAiTacticalActionProposal(difficulty: string, playerId: number): Promise<AiActionProposal | null>;
  getAiLoopKeyProposal(seats: readonly number[]): Promise<AiActionProposal | null>;
  getAiActionProposalWithDiagnostics(
    difficulty: string,
    playerId: number,
  ): Promise<{ proposal: AiActionProposal; receipt: AiDecisionDiagnosticReceipt } | null>;
  submitAiActionProposal(proposal: AiActionProposal): Promise<AiProposalSubmission>;
  buildLlmDecisionRequest(
    difficulty: string,
    playerId: number,
    endpointJson: string,
    historyJson: string,
    settingsRevision: number,
    clock: LlmClockReading,
  ): Promise<LlmDecisionRequestResult | null>;
  getAiActionProposalFromLlmResponse(
    playerId: number,
    fingerprint: string,
    threadTurn: number | null,
    provider: string,
    status: number,
    responseBody: string,
    clock: LlmClockReading,
  ): Promise<AiLlmProposalResult | null>;
  llmProviderCatalog(): Promise<unknown>;
  exportState(): Promise<string>;
  restoreState(stateJson: string, source?: GameRestoreSource): Promise<void>;
  mutateLocal(request: LocalMutationRequest, viewerId: number, admit: LocalInstallAdmission): Promise<LocalMutationWire>;
  undoToCheckpoint(stateJson: string, scope: string): Promise<UndoOutcome>;
  resumeRestoredGameState(viewerId: number): Promise<RestoredFallbackResult>;
  captureLocalCheckpoint(expectedPosition?: string): Promise<LocalCaptureWire>;
  resumeLocalGame(
    stateJson: string | null, checkpoints: string[], viewerId: number, admit: LocalInstallAdmission,
    recovery?: LocalRecoveryIntent, readPreferences?: () => LocalResumePreferences, onAdmitted?: () => void,
  ): Promise<LocalResumeWireReply>;
  resumeMultiplayerHostState(
    stateJson: string,
    viewerId: number,
    owner?: HostSessionOwner,
  ): Promise<RestoredFallbackResult>;
  setMultiplayerMode(enabled: boolean): Promise<void>;
  resetGameState(expectedInstallation?: string): Promise<void | boolean>;
  releaseHostSession(owner: HostSessionOwner): Promise<void>;
  applySeatMutation(stateJson: string, mutationJson: string): Promise<unknown>;
  projectSeatView(stateJson: string): Promise<unknown>;
  ping(): string;
  initializeGame(
    deckData: unknown | null,
    seed: number,
    formatConfig: FormatConfig | null,
    matchConfig: MatchConfig | null,
    playerCount?: number,
    firstPlayer?: number,
    draftSessionMinDeckSize?: number,
    acceptedRegistrations?: AcceptedLimitedRegistrations,
  ): Promise<SubmitResult>;
  initializeMultiplayerHostGame(
    deckData: unknown | null,
    seed: number,
    formatConfig: FormatConfig | null,
    matchConfig: MatchConfig | null,
    playerCount?: number,
    firstPlayer?: number,
    owner?: HostSessionOwner,
    draftSessionMinDeckSize?: number,
    retainedDeckPrintings?: true,
    acceptedRegistrations?: AcceptedLimitedRegistrations,
  ): Promise<SubmitResult>;
  estimateBracketForDeck(request: BracketEstimateRequest): Promise<BracketEstimate | null>;
  deckSignalsForDeck(deck: BracketDeckRequest): Promise<DeckSignals | null>;
  evaluateDeckCompatibility(request: unknown): Promise<unknown>;
  evaluateDeckFormatGate(request: unknown): Promise<unknown>;
  checkDeckPrintingsBounds(printings: unknown): Promise<void>;
  resolveDeckPrintingFinishes(inputs: unknown): Promise<unknown>;
  admitDeckPrintings(printings: unknown): Promise<unknown>;
  decodeDeckSleeve(sleeve: unknown): Promise<unknown>;
  customFormatFromLobbyConfig(name: string, formatConfig: unknown): Promise<unknown>;
  formatConfigForCustomRules(customRules: unknown): Promise<unknown>;
  getCardFaceData(cardName: string): Promise<unknown>;
  getCardParseDetails(cardName: string): Promise<unknown>;
  getCardRulings(cardName: string): Promise<unknown>;
  canonicalCardNames(names: string[]): Promise<unknown>;
  openStateCodecSession(): Promise<number>;
  decodeStateCodecSession(sessionId: number, frame: Uint8Array): Promise<StateCodecDecodeResult>;
  closeStateCodecSession(sessionId: number): Promise<void>;
  query<K extends EngineQueryName>(name: K, args: EngineQueryArgs<K>): Promise<EngineQueryResult<K>>;
}

function normalizeRestoreError(error: unknown): unknown {
  if (error instanceof AdapterError) return error;
  // The main-thread fallback throws the engine's own error; the worker client
  // has already typed it.
  if (isIncompatibleSaveRefusal(error)) {
    return new AdapterError(AdapterErrorCode.RESTORE_INCOMPATIBLE, error.message, false);
  }
  const message = error instanceof Error ? error.message : String(error);
  if (message === "restore_game_state refused: undo is disabled in multiplayer sessions") {
    return new AdapterError(AdapterErrorCode.ENGINE_OCCUPIED, message, false);
  }
  return error;
}

function normalizeLocalSnapshot(raw: LocalSnapshotPair): EngineSnapshot {
  return {
    state: unwrapClientGameState(raw.state),
    legalResult: raw.legalResult,
    seq: nextSnapshotSeq(),
    ...(raw.localPosition ? { localPosition: raw.localPosition } : {}),
  };
}

function decodeLocalCapture(result: LocalCaptureWire): LocalCaptureResult {
  if (result.kind === "stale") return result;
  return { kind: "captured", state: decodeTrustedCheckpoint(result.json), context: result.context };
}

type RestoredFallbackResult = {
  presentation: RestoredStackAutomationPresentation;
  snapshot: LocalSnapshotPair;
};

/**
 * Raise an initialize-envelope failure as the typed error the worker path
 * raises for the same envelope (see `EngineWorkerClient`'s error handling).
 * Both fallback initialize methods go through here — the fallback is a real
 * supported path (worker creation failed), so a refusal must not surface as
 * "Deck validation failed: …" on it either.
 */
function throwInitFailure(result: unknown): void {
  const failure = classifyInitFailure(result);
  if (!failure) return;
  switch (failure.kind) {
    case "bracketViolation":
      throw new AdapterError(
        AdapterErrorCode.BRACKET_VIOLATION,
        failure.reasons.join("; ") || "cEDH bracket violation",
        false,
      );
    case "engineOccupied":
      throw new AdapterError(AdapterErrorCode.ENGINE_OCCUPIED, failure.message, false);
    case "deckValidation":
      throw new Error(failure.message);
  }
}

async function createMainThreadFallback(): Promise<MainThreadFallback> {
  const runtime = await getMainThreadRuntime();
  const { wasm, mainThread } = runtime;

  function enqueue<T>(operation: () => T): Promise<T> {
    const p = runtime.queue.then(() => operation());
    runtime.queue = p.then(
      () => undefined,
      () => undefined,
    );
    return p;
  }

  function readLocalSnapshot(viewerId: number, position?: LocalGamePosition): LocalSnapshotPair {
    const state = wasm.get_game_state() as LocalSnapshotPair["state"] | null;
    const legalResult = wasm.get_legal_actions_for_viewer_js(viewerId) as LegalActionsResult | null;
    if (state === null || legalResult === null) {
      throw new Error("NOT_INITIALIZED: get_game_state/get_legal_actions_for_viewer_js returned null");
    }
    const localPosition = position ?? (wasm.local_game_position() as LocalGamePosition | null);
    return { state, legalResult, localPosition: localPosition ?? undefined };
  }

  return {
    ensureCardDatabase: () => mainThread.ensureCardDatabase(),

    driveContest: (
      nowMs: number,
      aiPlayers: PlayerId[],
      awayPlayers: PlayerId[],
      clicks: ContestClickInput[],
    ) =>
      enqueue(() => {
        const outcome = wasm.drive_contest_js(
          nowMs,
          Uint8Array.from(aiPlayers),
          Uint8Array.from(awayPlayers),
          clicks,
        );
        if (typeof outcome === "string") throw new Error(outcome);
        return outcome as ContestDriveResult;
      }),

    requestTakeback: (actor: PlayerId, aiPlayers: PlayerId[]) =>
      enqueue(() => wasm.request_takeback_js(actor, Uint8Array.from(aiPlayers)) as TakebackReply),

    respondTakeback: (actor: PlayerId, approve: boolean, aiPlayers: PlayerId[]) =>
      enqueue(() => (
        wasm.respond_takeback_js(actor, approve, Uint8Array.from(aiPlayers)) as TakebackReply
      )),

    cancelTakeback: (actor: PlayerId) =>
      enqueue(() => wasm.cancel_takeback_js(actor) as TakebackReply),

    pendingTakeback: () =>
      enqueue(() => (wasm.pending_takeback_js() as TakebackVote | null) ?? null),

    submitAction: (action: GameAction, actor: PlayerId) =>
      enqueue(() => appliedSubmitResult(unwrapAppliedOutcome(wasm.submit_action(actor, action)))),

    submitInteraction: (submission: InteractionSubmission, actor: PlayerId, atMs?: number) =>
      enqueue(() =>
        // The engine returns the same `InteractionOutcome` wrapper as
        // `submit_action`; `appliedSubmitResult` carries its `result` events
        // and its `is_saying` marker to the shared `SubmitResult` shape.
        appliedSubmitResult(unwrapAppliedOutcome(wasm.submit_interaction_js(actor, submission, atMs))),
      ),

    previewManaPayment: (action: GameAction, actor: PlayerId) =>
      enqueue(() => {
        return unwrapAppliedOutcome(wasm.preview_mana_payment_js(actor, action))
          .result as ObjectId[];
      }),

    previewInteraction: (request: InteractionPreviewRequest, actor: PlayerId) =>
      enqueue(() => {
        return unwrapAppliedOutcome(wasm.preview_interaction_js(actor, request))
          .result as InteractionPreview;
      }),

    // null from any of these three getters means WASM `GAME_STATE` is None
    // (worker restart, PWA update desync, panic recovery). Throw with the
    // Rust sentinel so the adapter's classifyEngineError escalates to
    // STATE_LOST. Previously we substituted defaults here, which silently
    // poisoned IndexedDB via dispatch.ts's saveGame call.
    getState: () =>
      enqueue(() => {
        const s = wasm.get_game_state();
        if (s === null) throw new Error("NOT_INITIALIZED: get_game_state returned null");
        return s as GameState;
      }),

    setDebugHandReveal: (enabled: boolean) =>
      enqueue(() => {
        wasm.set_debug_hand_reveal(enabled);
      }),

    getFilteredState: (viewerId: number) =>
      enqueue(() => {
        const s = wasm.get_filtered_game_state(viewerId);
        if (s === null) throw new Error("NOT_INITIALIZED: get_filtered_game_state returned null");
        return s as GameState;
      }),

    getLegalActions: (viewerId: number) =>
      enqueue(() => {
        const r = wasm.get_legal_actions_for_viewer_js(viewerId);
        if (r === null) throw new Error("NOT_INITIALIZED: get_legal_actions_for_viewer_js returned null");
        return r as LegalActionsResult;
      }),

    // Same atomicity guarantee as the worker's `getSnapshot` case: both WASM
    // exports are synchronous and run back-to-back inside ONE `enqueue`
    // callback, so no other queued operation (notably `submit_action`) can
    // interleave between them.
    getSnapshot: (viewerId: number) => enqueue(() => readLocalSnapshot(viewerId)),

    getLegalActionsForViewer: (viewerId: number) =>
      enqueue(() => {
        const r = wasm.get_legal_actions_for_viewer_js(viewerId);
        if (r === null) throw new Error("NOT_INITIALIZED: get_legal_actions_for_viewer_js returned null");
        return r as LegalActionsResult;
      }),

    getViewerSnapshot: (viewerId: number) =>
      enqueue(() => {
        const r = wasm.get_viewer_snapshot_js(viewerId);
        if (r === null) throw new Error("NOT_INITIALIZED: get_viewer_snapshot_js returned null");
        return r as ViewerSnapshot;
      }),

    getViewerTransitionSnapshot: (viewerId: number, events: GameEvent[]) =>
      enqueue(() => {
        const r = wasm.get_viewer_transition_snapshot_js(viewerId, events);
        if (typeof r === "string") throw new Error(r);
        if (r === null) {
          throw new Error("NOT_INITIALIZED: get_viewer_transition_snapshot_js returned null");
        }
        return r as ViewerTransitionSnapshot;
      }),

    getAiActionProposal: (difficulty: string, playerId: number) =>
      enqueue(() => (wasm.get_ai_action_proposal(difficulty, playerId) ?? null) as AiActionProposal | null),

    getAiTacticalActionProposal: (difficulty: string, playerId: number) =>
      enqueue(() => (wasm.get_ai_tactical_action_proposal(difficulty, playerId) ?? null) as AiActionProposal | null),

    getAiLoopKeyProposal: (seats: readonly number[]) =>
      enqueue(() => (wasm.get_ai_loop_key_proposal(Uint8Array.from(seats)) ?? null) as AiActionProposal | null),

    buildLlmDecisionRequest: (
      difficulty: string,
      playerId: number,
      endpointJson: string,
      historyJson: string,
      settingsRevision: number,
      clock: LlmClockReading,
    ) =>
      enqueue(
        () =>
          (wasm.buildLlmDecisionRequest(
            difficulty,
            playerId,
            endpointJson,
            historyJson,
            settingsRevision,
            clock.wallMs,
            clock.monotonicMs,
          ) ?? null) as LlmDecisionRequestResult | null,
      ),

    getAiActionProposalFromLlmResponse: (
      playerId: number,
      fingerprint: string,
      threadTurn: number | null,
      provider: string,
      status: number,
      responseBody: string,
      clock: LlmClockReading,
    ) =>
      enqueue(
        () =>
          (wasm.getAiActionProposalFromLlmResponse(
            playerId,
            fingerprint,
            threadTurn,
            provider,
            status,
            responseBody,
            clock.wallMs,
            clock.monotonicMs,
          ) ?? null) as AiLlmProposalResult | null,
      ),

    llmProviderCatalog: () => enqueue(() => wasm.llmProviderCatalog() as unknown),

    getAiActionProposalWithDiagnostics: (difficulty: string, playerId: number) =>
      enqueue(() => (wasm.get_ai_action_proposal_with_diagnostics(difficulty, playerId) ?? null) as {
        proposal: AiActionProposal;
        receipt: AiDecisionDiagnosticReceipt;
      } | null),

    submitAiActionProposal: (proposal: AiActionProposal) =>
      enqueue(() => wasm.submit_ai_action_proposal(
        proposal.token,
        proposal.actor,
        proposal.action,
      ) as AiProposalSubmission),

    exportState: () => enqueue(() => wasm.export_game_state_json()),

    restoreState: (stateJson: string, source?: GameRestoreSource) =>
      enqueue(() => {
        if (source === "external") return wasm.import_game_state(stateJson);
        return wasm.restore_game_state(stateJson);
      }),

    captureLocalCheckpoint: (expectedPosition?: string) =>
      enqueue(() => wasm.capture_local_checkpoint(expectedPosition) as LocalCaptureWire),

    resumeLocalGame: (stateJson, checkpoints, viewerId, admit, recovery, readPreferences, onAdmitted) =>
      enqueue(() => {
        if (!admit()) return { kind: "superseded" };
        const preferences = readPreferences?.();
        if (onAdmitted && !admit()) return { kind: "superseded" };
        return resumeLocalGameInline(
          () => {
            onAdmitted?.();
            callLocalRestore(() => wasm.restore_game_state(stateJson!));
          },
          () => callLocalRestore(() => wasm.resume_restored_game_state()) as RestoredStackAutomationPresentation,
          (position) => readLocalSnapshot(viewerId, position),
          () => wasm.eligible_local_checkpoints(checkpoints) as number[],
          (position) => wasm.capture_local_checkpoint(position) as LocalCaptureWire,
          () => { if (!wasm.is_multiplayer_mode()) wasm.clear_game_state(); },
          recovery && {
            intent: recovery, hasTrustedState: stateJson !== null,
            position: () => wasm.local_game_position() as LocalGamePosition | null,
          },
          preferences && { viewerId, preferences, action: wasm.submit_action },
        );
      }),

    mutateLocal: (request: LocalMutationRequest, viewerId: number, admit: LocalInstallAdmission) =>
      enqueue(() => {
        if (!admit()) throw new LocalInstallationSuperseded();
        return runLocalMutationInline(request, {
          position: () => wasm.local_game_position() as LocalGamePosition | null,
          capture: (position) => wasm.capture_local_checkpoint(position) as LocalCaptureWire,
          snapshot: (position) => readLocalSnapshot(viewerId, position),
          action: (actor, action) => wasm.submit_action(actor, action),
          interaction: (actor, submission) => wasm.submit_interaction_js(actor, submission),
          proposal: ({ token, actor, action }) => wasm.submit_ai_action_proposal(token, actor, action) as AiProposalSubmission,
          contest: (command) => wasm.drive_contest_js(
            command.nowMs, Uint8Array.from(command.aiPlayers), Uint8Array.from(command.awayPlayers), command.clicks,
          ),
        });
      }),

    undoToCheckpoint: (stateJson: string, scope: string) =>
      enqueue(() => wasm.undo_to_checkpoint(stateJson, scope) as UndoOutcome),

    resumeRestoredGameState: (viewerId: number) =>
      enqueue(() => ({
        presentation: wasm.resume_restored_game_state() as RestoredStackAutomationPresentation,
        snapshot: readLocalSnapshot(viewerId),
      })),

    resumeMultiplayerHostState: (stateJson: string, viewerId: number, owner?: HostSessionOwner) =>
      enqueue(() => {
        const presentation = wasm.resume_multiplayer_host_state(stateJson) as RestoredStackAutomationPresentation;
        if (owner) {
          runtime.hostGeneration = ++runtime.nextHostGeneration;
          runtime.hostOwner = owner;
        }
        return {
          presentation,
          snapshot: {
            state: wasm.get_game_state() as GameState,
            legalResult: wasm.get_legal_actions_for_viewer_js(viewerId) as LegalActionsResult,
          },
        };
      }),

    setMultiplayerMode: (enabled: boolean) =>
      enqueue(() => {
        wasm.set_multiplayer_mode(enabled);
      }),

    resetGameState: (expectedInstallation) => enqueue(() => {
      // A host release owns the only path that may clear a live multiplayer
      // game. An unowned local reset must not erase a host that reused the
      // shared main-thread runtime.
      if (expectedInstallation !== undefined) {
        return runtime.hostOwner === null && clearLocalInstallationInline(
          expectedInstallation,
          () => wasm.local_game_position() as LocalGamePosition | null,
          wasm.clear_game_state,
        );
      }
      if (runtime.hostOwner !== null) return;
      wasm.clear_game_state();
    }),

    releaseHostSession: (owner: HostSessionOwner) =>
      enqueue(() => {
        if (runtime.hostOwner !== owner) return;
        wasm.set_multiplayer_mode(false);
        wasm.clear_game_state();
        runtime.hostOwner = null;
        runtime.hostGeneration = null;
      }),

    applySeatMutation: (stateJson: string, mutationJson: string) =>
      enqueue(() => wasm.apply_seat_mutation(stateJson, mutationJson)),

    projectSeatView: (stateJson: string) =>
      enqueue(() => wasm.project_seat_view(stateJson)),

    ping: () => wasm.ping(),

    initializeGame: async (
      deckData: unknown | null,
      seed: number,
      formatConfig: FormatConfig | null,
      matchConfig: MatchConfig | null,
      playerCount?: number,
      firstPlayer?: number,
      draftSessionMinDeckSize?: number,
      acceptedRegistrations?: AcceptedLimitedRegistrations,
    ) => {
      await mainThread.ensureComboTable();
      return enqueue(() => {
        const r = draftSessionMinDeckSize === undefined && acceptedRegistrations === undefined
          ? wasm.initialize_game(
            deckData, seed, formatConfig, matchConfig, playerCount ?? undefined, firstPlayer ?? undefined,
          )
          : wasm.initialize_draft_match_game(
            deckData, seed, formatConfig, matchConfig, playerCount ?? undefined, firstPlayer ?? undefined,
            {
              session_min_deck_size: draftSessionMinDeckSize,
              accepted_registrations: acceptedRegistrations,
            },
          );
        throwInitFailure(r);
        return { events: r.events ?? [], log_entries: r.log_entries ?? [] };
      });
    },

    initializeMultiplayerHostGame: async (
      deckData: unknown | null,
      seed: number,
      formatConfig: FormatConfig | null,
      matchConfig: MatchConfig | null,
      playerCount?: number,
      firstPlayer?: number,
      owner?: HostSessionOwner,
      draftSessionMinDeckSize?: number,
      retainedDeckPrintings?: true,
      acceptedRegistrations?: AcceptedLimitedRegistrations,
    ) => {
      await mainThread.ensureComboTable();
      return enqueue(() => {
        const r = draftSessionMinDeckSize === undefined && acceptedRegistrations === undefined
          ? wasm.initialize_multiplayer_host_game(
            deckData, seed, formatConfig, matchConfig, playerCount ?? undefined, firstPlayer ?? undefined,
            retainedDeckPrintings,
          )
          : wasm.initialize_draft_match_host_game(
            deckData, seed, formatConfig, matchConfig, playerCount ?? undefined, firstPlayer ?? undefined,
            {
              session_min_deck_size: draftSessionMinDeckSize,
              accepted_registrations: acceptedRegistrations,
            },
          );
        throwInitFailure(r);
        if (owner) {
          runtime.hostGeneration = ++runtime.nextHostGeneration;
          runtime.hostOwner = owner;
        }
        return {
          events: r.events ?? [],
          log_entries: r.log_entries ?? [],
        };
      });
    },

    estimateBracketForDeck: async (request: BracketEstimateRequest) => {
      await mainThread.ensureComboTable();
      return enqueue(() => wasm.estimate_bracket_for_deck(request));
    },


    deckSignalsForDeck: (deck: BracketDeckRequest) =>
      enqueue(() => {
        const r = wasm.deck_signals_for_deck(deck);
        if (r === null || r === undefined) return null;
        if (isDeckSignals(r)) return r;
        throw new Error("deck_signals_for_deck returned invalid deck signals");
      }),

    // Card DB is loaded into this same `@wasm/engine` module singleton by
    // `ensureCardDatabase` (main-thread-engine), so the query reads it directly.
    evaluateDeckCompatibility: (request: unknown) =>
      enqueue(() => wasm.evaluate_deck_compatibility_js(request)),

    // The ENFORCING sibling — distinct binding, never the one above, so this
    // fallback cannot silently inherit the UI-hint path's Custom downgrade.
    evaluateDeckFormatGate: (request: unknown) =>
      enqueue(() => wasm.evaluateDeckFormatGate(request)),

    checkDeckPrintingsBounds: (printings: unknown) =>
      enqueue(() => wasm.checkDeckPrintingsBounds(printings)),
    resolveDeckPrintingFinishes: (inputs: unknown) =>
      enqueue(() => wasm.resolveDeckPrintingFinishes(inputs)),
    admitDeckPrintings: (printings: unknown) =>
      enqueue(() => wasm.admitDeckPrintings(printings)),
    decodeDeckSleeve: (sleeve: unknown) => enqueue(() => wasm.decodeDeckSleeve(sleeve)),

    customFormatFromLobbyConfig: (name: string, formatConfig: unknown) =>
      enqueue(() => wasm.customFormatFromLobbyConfig(name, formatConfig)),

    formatConfigForCustomRules: (customRules: unknown) =>
      enqueue(() => wasm.formatConfigForCustomRules(customRules)),

    getCardFaceData: (cardName: string) =>
      enqueue(() => wasm.get_card_face_data(cardName)),

    getCardParseDetails: (cardName: string) =>
      enqueue(() => wasm.get_card_parse_details(cardName)),

    getCardRulings: (cardName: string) =>
      enqueue(() => wasm.get_card_rulings(cardName)),

    canonicalCardNames: (names: string[]) =>
      enqueue(() => wasm.canonicalCardNames(names)),

    // Decoder sessions share this runtime's registry and its single queue.
    // Closing one session only drops that session's baseline.
    openStateCodecSession: () =>
      enqueue(() => {
        runtime.codecs ??= new StateCodecRuntime(wasm);
        return runtime.codecs.open();
      }),

    decodeStateCodecSession: (sessionId: number, frame: Uint8Array) =>
      enqueue(() => {
        const codecs = runtime.codecs;
        if (!codecs) throw new StateCodecLifecycleError("State codec session was never opened.");
        return codecs.decode(sessionId, frame);
      }),

    closeStateCodecSession: (sessionId: number) =>
      enqueue(() => {
        runtime.codecs?.close(sessionId);
      }),

    query: <K extends EngineQueryName>(name: K, args: EngineQueryArgs<K>) =>
      enqueue(() => runEngineQuery(wasm, name, args)),
  };
}
