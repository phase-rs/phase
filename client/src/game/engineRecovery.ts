/**
 * Transparent engine-state recovery for the STATE_LOST failure mode.
 *
 * Background: the WASM engine keeps game state in a thread-local
 * `RefCell<Option<GameState>>`. When that cell becomes `None` mid-session
 * (worker restart, PWA update activation race, panic recovery, or an
 * explicit `clear_game_state()` without a corresponding store reset), every
 * subsequent engine call fails with the Rust sentinel `NOT_INITIALIZED: ...`.
 * The rendered board is a viewer projection, not a save. Restore the game's
 * trusted persistence record; its decision may differ from the lost one.
 *
 * Mode matrix:
 * - `ai` / `local` → local trusted save, or latest turn checkpoint.
 * - `p2p-host`     → Host recovery requires the full resume-from-persisted
 *                    session path (guest seat reservations, WebRTC grace
 *                    windows, multiplayer-flag flip via
 *                    `resumeMultiplayerHostState`). The P2PHostAdapter
 *                    doesn't expose those on the EngineAdapter interface,
 *                    and a mid-recovery hiccup could desync seats. We
 *                    punt to the Layer 3 reload path, which triggers the
 *                    host's existing `initialize()` resume flow from IDB.
 * - `p2p-join`     → Guests do not hold authoritative WASM state; their
 *                    failure mode is host-disconnect, handled by the P2P
 *                    adapter's auto-reconnect loop. Skipped here.
 * - `online` (WS)  → Server is authoritative; local rehydrate is impossible.
 *                    The WS adapter has its own reconnection logic.
 *
 * Recovery is best-effort. `false` means the caller must escalate to the
 * user-facing Layer 3 reload prompt via `notifyEngineLost`.
 */
import { debugLog } from "./debugLog";
import { claimEngine, currentEngineClaim, isEngineRecovering } from "../stores/engineRecoveryGate";
import { nextGameSessionGeneration, resumeWithGameplayPreferences, useGameStore } from "../stores/gameStore";
import { loadCheckpoints, loadGame } from "../services/gamePersistence";
import { trackEvent } from "../services/telemetry";
import { AdapterError, AdapterErrorCode, type EngineAdapter, type PersistedGameState } from "../adapter/types";

/**
 * Repopulate the lost worker, fencing abandoned decisions and undo history
 * before publishing the restored board. Callers must not replay old actions.
 * A caller with a dispatch queue fences it synchronously at the commit boundary.
 *
 * `true` means there is nothing left for the caller to do: the game was
 * restored, or `sentClaim` shows the request belonged to an owner a takeover
 * replaced and nothing was touched. `false` means escalate to the reload prompt.
 */
export function attemptStateRehydrate(beforeRestoreCommit?: () => void, sentClaim?: number): Promise<boolean> {
  // A caller whose request was SENT under an older claim reports for an owner a
  // takeover has since replaced: nothing is restored and nothing is shown.
  if (sentClaim !== undefined && sentClaim !== currentEngineClaim()) return Promise.resolve(true);
  const { adapter, pendingUndoId } = useGameStore.getState();
  // An undo owns the engine until it commits; recovery must not clobber it.
  if (pendingUndoId !== null) {
    debugLog("engine-recovery: refused during an undo", "warn");
    return Promise.resolve(false);
  }
  // Single flight: two callers that lose the engine together share one
  // restore, so the second cannot overwrite a game the first already resumed.
  const generation = useGameStore.getState().gameSessionGeneration;
  const claim = currentEngineClaim();
  if (inFlightRecovery && inFlightRecovery.adapter === adapter
    && inFlightRecovery.generation === generation && inFlightRecovery.claim === claim) {
    return inFlightRecovery.promise;
  }
  const promise = withRecoveryDeadline(recoverFromTrustedSave(claim, beforeRestoreCommit), claim).finally(() => {
    if (inFlightRecovery?.promise === promise) inFlightRecovery = null;
    // A recovery clears only its own marker: one that a restore or a newer
    // recovery replaced while this one was still reading its save leaves the
    // newer holder's marker alone.
    useGameStore.setState((s) => (
      s.engineRecoverySession === generation && s.engineRecoveryClaim === claim
        ? { engineRecoverySession: null, engineRecoveryClaim: null }
        : {}
    ));
  });
  inFlightRecovery = { adapter, generation, claim, promise };
  return promise;
}

/** How long a recovery may run before it is given up and the reload prompt shows. */
export const RECOVERY_DEADLINE_MS = 60_000;

/**
 * A restore that never settles would hold the recovery marker forever: clicks,
 * undo and the AI refused, and no prompt shown. At the deadline the recovery's
 * claim ends (a late finish writes nothing) and the caller sees a failed
 * recovery, which shows the reload prompt.
 */
function withRecoveryDeadline(work: Promise<boolean>, claim: number): Promise<boolean> {
  return new Promise<boolean>((resolve, reject) => {
    const timer = setTimeout(() => {
      // A recovery that a takeover already replaced has nothing to give up: the
      // game it belonged to is gone and the player is not asked to reload.
      if (currentEngineClaim() !== claim) {
        resolve(true);
        return;
      }
      debugLog("engine-recovery: gave up after the deadline", "warn");
      claimEngine();
      // Shown here, not left to the caller: ending the claim also ends the
      // caller's own attempt (the AI's), which then never reaches its prompt.
      notifyEngineLost("recovery-timeout");
      resolve(false);
    }, RECOVERY_DEADLINE_MS);
    work.then(
      (recovered) => { clearTimeout(timer); resolve(recovered); },
      (err) => { clearTimeout(timer); reject(err); },
    );
  });
}

let inFlightRecovery: {
  adapter: EngineAdapter | null;
  generation: number;
  claim: number;
  promise: Promise<boolean>;
} | null = null;

async function recoverFromTrustedSave(claim: number, beforeRestoreCommit?: () => void): Promise<boolean> {
  const { adapter, gameMode, gameId, gameSessionGeneration } = useGameStore.getState();

  if (!adapter) {
    debugLog("engine-recovery: no adapter", "warn");
    return false;
  }

  // Only AI/local games rehydrate locally. Other modes either can't
  // (guest/WS) or need a full resume flow (p2p-host). See module header.
  if (gameMode !== "ai" && gameMode !== "local") {
    debugLog(`engine-recovery: mode=${gameMode} not locally recoverable`, "warn");
    return false;
  }

  if (!gameId) return false;
  // From here the engine is about to hold the restored game while the store
  // still shows the old board: hold off choices made on that board.
  useGameStore.setState({ engineRecoverySession: gameSessionGeneration, engineRecoveryClaim: claim });
  return restoreSavedGame(adapter, gameId, gameSessionGeneration, claim, beforeRestoreCommit);
}

async function restoreSavedGame(
  adapter: EngineAdapter,
  gameId: string,
  gameSessionGeneration: number,
  claim: number,
  beforeRestoreCommit?: () => void,
): Promise<boolean> {
  // Local games share one worker, and a replacement game publishes its session
  // only after its first snapshot, so the claim is what says this recovery
  // still owns the engine: any setup, load, restore or teardown that began
  // since ends it, and it writes nothing more.
  const currentSession = () => {
    const current = useGameStore.getState();
    return current.adapter === adapter
      && current.gameSessionGeneration === gameSessionGeneration
      && currentEngineClaim() === claim;
  };
  let snapshot: PersistedGameState | null = await loadGame(gameId);
  if (!snapshot) {
    try {
      const checkpoints = await loadCheckpoints(gameId);
      if (checkpoints.length > 0) {
        snapshot = checkpoints[checkpoints.length - 1];
      }
    } catch (err) {
      debugLog(`engine-recovery: IDB checkpoint load failed: ${err}`, "warn");
    }
  }

  if (!currentSession()) return true;
  if (!snapshot) {
    debugLog("engine-recovery: no trusted save for current session", "warn");
    return false;
  }

  try {
    // `restoreState` on WasmAdapter pushes state JSON into the worker's
    // thread-local via `restore_game_state`. Safe when the thread-local is
    // None (our case — we got here because it WAS None). The engine refuses
    // restore when `MULTIPLAYER_MODE` is set, but we've already short-
    // circuited non-ai/non-local modes above.
    await adapter.restoreState(snapshot);
    if (!currentSession()) return true;
    const resumed = await resumeWithGameplayPreferences(adapter, currentSession);
    if (!currentSession()) return true;
    const pair = resumed?.snapshot ?? await adapter.getSnapshot();
    if (!currentSession()) return true;
    beforeRestoreCommit?.();
    const accepted = useGameStore.getState().commitEngineSnapshot(pair, {
      extraState: {
        gameSessionGeneration: nextGameSessionGeneration(),
        restoredStackAutomation: resumed?.presentation ?? null,
        stateHistory: [], turnCheckpoints: [], rewindTargets: [],
        events: [], eventHistory: [],
        logHistory: (resumed?.presentation.logEntries ?? []).map((entry, seq) => ({ ...entry, seq })),
        nextLogSeq: resumed?.presentation.logEntries.length ?? 0,
        engineRecoverySession: null,
        engineRecoveryClaim: null,
      },
    });
    if (!accepted) {
      // A newer pair was committed first, so the new session and the history
      // reset above were not applied. Report it rather than claim recovery.
      debugLog("engine-recovery: restored board was not committed", "error");
      // The caller's dispatch was abandoned at the fence, so it cannot report
      // this itself.
      notifyEngineLost("recovery-commit-refused");
      return false;
    }
    debugLog("engine-recovery: restored trusted save; discarded pre-recovery decisions", "warn");
    return true;
  } catch (err) {
    // A request that failed after a takeover is the replaced game's failure.
    // The claim alone says so: this recovery's own commit moves the generation.
    if (currentEngineClaim() !== claim) return true;
    debugLog(
      `engine-recovery: restoreState threw: ${err instanceof Error ? err.message : String(err)}`,
      "error",
    );
    return false;
  }
}

/**
 * Leaving a local game: clear the shared worker's game, and end any recovery
 * still reading its save, which would otherwise restore the old game into the
 * worker just cleared.
 */
export function releaseEngineOnLeave(adapter: { resetGameState(): void }): void {
  claimEngine();
  adapter.resetGameState();
}

/**
 * Subscribe to engine-loss events surfaced to the user. Consumers (e.g. the
 * root React app) render a modal when the listener fires; the user's
 * response triggers a hard reload, which `GameProvider` handles at startup
 * by resuming from IDB (or from the persisted P2P host session for hosts).
 *
 * `panic` is the captured Rust panic message (file:line + payload) when the
 * loss was caused by an engine crash — present for ENGINE_PANIC, absent for
 * transient STATE_LOST. The modal switches between "real crash + report"
 * and "transient loss + reload" based on this field.
 */
export interface EngineLostEvent {
  reason: string;
  panic?: string;
}

type EngineLostListener = (event: EngineLostEvent) => void;
const engineLostListeners = new Set<EngineLostListener>();
const nonFatalPanicListeners = new Set<EngineLostListener>();
const engineSlowListeners = new Set<EngineLostListener>();

export function onEngineLost(listener: EngineLostListener): () => void {
  engineLostListeners.add(listener);
  return () => engineLostListeners.delete(listener);
}

/**
 * Subscribe to non-fatal engine panics — a Rust panic happened but the
 * engine kept working (either the panic was in a side path like trace
 * instrumentation, or recovery from a trusted save succeeded).
 * The user sees a dismissible toast, not the blocking "Engine crashed"
 * modal. Report-link + diagnostic still available so a triager can act
 * on the panic if it was load-bearing.
 */
export function onNonFatalPanic(listener: EngineLostListener): () => void {
  nonFatalPanicListeners.add(listener);
  return () => nonFatalPanicListeners.delete(listener);
}

/**
 * Subscribe to slow-but-still-running engine requests. Unlike
 * [`onEngineLost`], this is not terminal: the worker request remains pending
 * and a late response will still complete the original dispatch.
 */
export function onEngineSlow(listener: EngineLostListener): () => void {
  engineSlowListeners.add(listener);
  return () => engineSlowListeners.delete(listener);
}

/**
 * Escalate to the Layer 3 user-prompt path. Called when
 * `attemptStateRehydrate` returns false during a dispatch or AI action — or
 * when the AI controller hits its hard-failure cap. A single reload carries
 * the user back to a clean state: `GameProvider` resumes from IDB on mount.
 *
 * De-duped: the handler in `EngineLostModal` only shows the modal once per
 * tab session. Repeated calls within the same session are no-ops.
 */
export function notifyEngineLost(reason: string, panic?: string): void {
  for (const fn of engineLostListeners) fn({ reason, panic });
}

/**
 * Surface a long-running engine operation without classifying the engine as
 * lost. The request is still alive; this only gives the user a reload escape
 * hatch and a way to export/report the state.
 */
export function notifyEngineSlow(reason: string): void {
  for (const fn of engineSlowListeners) fn({ reason });
}

/**
 * Probe the live engine before considering a restore. Recover only a confirmed
 * missing local state; a panic is not authority to rewind a surviving game.
 *
 * Covers the common case where the panic happened in a side path
 * (instrumentation, a debug assertion in a helper) and the engine's
 * thread-local game state is still intact — the user saw the scary modal
 * even though nothing was actually broken. This keeps the modal reserved
 * for genuinely unrecoverable crashes.
 */
export async function routePanic(
  reason: string,
  panic?: string,
  beforeRestoreCommit?: () => void,
  /** The claim the request that panicked was sent under; default: now. */
  panicClaim?: number,
): Promise<void> {
  // A panic from a request sent before a takeover belongs to the replaced owner.
  if (panicClaim !== undefined && panicClaim !== currentEngineClaim()) return;
  const { adapter, gameMode: mode, pendingUndoId, gameSessionGeneration } = useGameStore.getState();
  // The probe is a request SENT now: a takeover before its answer ends it.
  const sentClaim = currentEngineClaim();
  let rehydrated = false;
  if (adapter && pendingUndoId === null && (mode === "local" || mode === "ai")) {
    try {
      const live = await adapter.getSnapshot();
      const current = useGameStore.getState();
      if (current.adapter !== adapter || current.gameSessionGeneration !== gameSessionGeneration || currentEngineClaim() !== sentClaim
        || current.pendingUndoId != null
        // A recovery owns the session: its restored board is published by its
        // own commit, with the fence and history reset the probe would skip.
        || isEngineRecovering(current)) return;
      // A refused pair means a newer commit already reached the store: the
      // engine is alive and ahead of this read, so there is nothing to report.
      if (!current.commitEngineSnapshot(live)) return;
      rehydrated = true;
    } catch (error) {
      // `initGame` binds a new adapter before it advances the generation, so
      // the generation alone cannot tell this probe's game from the next one.
      const afterProbe = useGameStore.getState();
      if (afterProbe.adapter !== adapter || afterProbe.gameSessionGeneration !== gameSessionGeneration
        || currentEngineClaim() !== sentClaim) return;
      if (error instanceof AdapterError && error.code === AdapterErrorCode.STATE_LOST) {
        rehydrated = await attemptStateRehydrate(beforeRestoreCommit).catch(() => false);
      }
    }
    // A takeover while the recovery ran (it then restored nothing and said
    // `true`) leaves neither a message nor a panic outcome for this probe. A
    // recovery that failed or gave up (`false`) is still this panic's outcome.
    if (useGameStore.getState().adapter !== adapter) return;
    if (rehydrated && currentEngineClaim() !== sentClaim) return;
  }
  // Telemetry fires on both branches regardless of the toast's session
  // suppression — it answers "how often / which build / which mode".
  const { gameMode, gameState } = useGameStore.getState();
  trackEvent("engine_panic", {
    fatal: !rehydrated,
    reason,
    panic,
    game_mode: gameMode,
    turn: gameState?.turn_number ?? null,
  });
  if (rehydrated) {
    for (const fn of nonFatalPanicListeners) fn({ reason, panic });
    return;
  }
  notifyEngineLost(reason, panic);
}

/**
 * True when the error is a Rust panic that was captured by the worker's
 * panic hook. Caller MUST treat this as terminal — retrying the same
 * input will re-panic. Defined here so `dispatch.ts` and `aiController.ts`
 * share one classifier instead of duplicating it.
 *
 * Tightened to `instanceof AdapterError` so a non-adapter object that
 * happens to share the field shape (deserialized wire payload, mocked
 * error in a test, etc.) doesn't trigger panic-flow short-circuits.
 */
export function isEnginePanic(err: unknown): err is AdapterError & { panic: string } {
  return (
    err instanceof AdapterError
    && err.code === AdapterErrorCode.ENGINE_PANIC
    && typeof err.panic === "string"
  );
}
