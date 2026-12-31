/** Own recovery for one installed engine and fence only its abandoned decisions. */
import { debugLog } from "./debugLog";
import { claimEngine, currentEngineClaim, isEngineRecovering } from "../stores/engineRecoveryGate";
import {
  discardTimedOutLocalPublication, getLocalGameBinding, isLocalGameBindingCurrent, nextGameSessionGeneration, recoverLocalGame,
  resumeWithGameplayPreferences, retainsRecoveryBinding, useGameStore, wakeLocalRecoveryPublication,
  type LocalGameBinding, type LocalGameRecovery,
} from "../stores/gameStore";
import { loadCheckpoints, loadGameForRecovery } from "../services/gamePersistence";
import { trackEvent } from "../services/telemetry";
import { AdapterError, AdapterErrorCode, type EngineAdapter } from "../adapter/types";

export const RECOVERY_DEADLINE_MS = 60_000;

interface RecoveryOwner {
  adapter: EngineAdapter | null;
  gameId: string | null;
  generation: number;
  rewindCount: number;
  claim: number;
}

type Panic = { reason: string; panic?: string };
type FlightResult = LocalGameRecovery | { kind: "legacy-restored" | "timedOut" | "refused" };
interface Flight extends RecoveryOwner {
  binding?: LocalGameBinding;
  fence?: () => void;
  panic?: Panic;
  reason?: string;
  promise: Promise<FlightResult>;
}

let inFlightRecovery: Flight | undefined;

function ownerNow(): RecoveryOwner {
  const state = useGameStore.getState();
  return {
    adapter: state.adapter, gameId: state.gameId, generation: state.gameSessionGeneration,
    rewindCount: state.rewindCount, claim: currentEngineClaim(),
  };
}

function ownerIsCurrent(owner: RecoveryOwner): boolean {
  const current = ownerNow();
  return owner.claim === current.claim && owner.adapter === current.adapter && owner.gameId === current.gameId
    && owner.generation === current.generation && owner.rewindCount === current.rewindCount;
}

function matchingFlight(owner: RecoveryOwner, binding?: LocalGameBinding): Flight | undefined {
  const flight = inFlightRecovery;
  if (!flight || flight.claim !== owner.claim || flight.adapter !== owner.adapter
    || flight.gameId !== owner.gameId || flight.generation !== owner.generation
    || flight.rewindCount !== owner.rewindCount || (binding && flight.binding !== binding)
    || (flight.binding && !retainsRecoveryBinding(flight.binding))) return;
  return flight;
}

function reportPanic({ reason, panic }: Panic, fatal: boolean): void {
  const { gameMode, gameState } = useGameStore.getState();
  trackEvent("engine_panic", { fatal, reason, panic, game_mode: gameMode, turn: gameState?.turn_number ?? null });
  if (fatal) notifyEngineLost(reason, panic);
  else for (const listener of nonFatalPanicListeners) listener({ reason, panic });
}

function settleFlightNotice(flight: Flight, result: FlightResult): void {
  if (currentEngineClaim() !== flight.claim || result.kind === "superseded") return;
  const success = result.kind === "installed" || result.kind === "current" || result.kind === "legacy-restored";
  if (flight.panic) reportPanic(flight.panic, !success);
  else if (result.kind === "refused") notifyEngineLost("recovery-commit-refused");
  else if (result.kind === "failed" && flight.reason) notifyEngineLost(flight.reason);
}

function startRecovery(
  owner: RecoveryOwner,
  request: { binding?: LocalGameBinding; fence?: () => void; panic?: Panic; reason?: string },
): Promise<FlightResult> {
  if (!ownerIsCurrent(owner)) return Promise.resolve({ kind: "superseded" });
  const { binding, fence, panic, reason } = request;
  const existing = matchingFlight(owner, binding);
  if (existing) {
    existing.fence ??= fence;
    existing.panic ??= panic;
    existing.reason ??= reason;
    return existing.promise;
  }
  const state = useGameStore.getState();
  if (state.pendingUndoId !== null || !owner.adapter || !owner.gameId
    || (state.gameMode !== "ai" && state.gameMode !== "local")
    || (owner.adapter.mutateLocal && !binding)
    || (binding && !isLocalGameBindingCurrent(binding))) {
    if (binding && !isLocalGameBindingCurrent(binding)) return Promise.resolve({ kind: "superseded" });
    if (panic) reportPanic(panic, true);
    else if (reason) notifyEngineLost(reason);
    return Promise.resolve({ kind: "failed" });
  }

  let resolveFlight!: (result: FlightResult) => void;
  const promise = new Promise<FlightResult>((resolve) => { resolveFlight = resolve; });
  const flight: Flight = { ...owner, binding, fence, panic, reason, promise };
  inFlightRecovery = flight;
  const finish = (result: FlightResult) => {
    if (inFlightRecovery === flight) {
      inFlightRecovery = undefined;
      const current = useGameStore.getState();
      if (current.engineRecoverySession === flight.generation && current.engineRecoveryClaim === flight.claim) {
        useGameStore.setState({ engineRecoverySession: null, engineRecoveryClaim: null });
        if (flight.binding && result.kind !== "superseded" && result.kind !== "timedOut"
          && !inFlightRecovery && ownerIsCurrent(flight)) wakeLocalRecoveryPublication(flight.binding);
      }
    }
    resolveFlight(result);
  };
  const admit = () => inFlightRecovery === flight && ownerIsCurrent(owner);
  let fenced = false;
  const beforeCommit = () => {
    if (!fenced) {
      fenced = true;
      flight.fence?.();
    }
  };
  const timer = setTimeout(() => {
    if (!admit()) return finish({ kind: "superseded" });
    debugLog("engine-recovery: gave up after the deadline", "warn");
    const { gameMode, gameState } = useGameStore.getState();
    const panic = flight.panic;
    if (flight.binding) discardTimedOutLocalPublication(flight.binding);
    claimEngine();
    if (panic) {
      trackEvent("engine_panic", {
        fatal: true, ...panic, game_mode: gameMode, turn: gameState?.turn_number ?? null,
      });
      notifyEngineLost(panic.reason, panic.panic);
    } else notifyEngineLost("recovery-timeout");
    finish({ kind: "timedOut" });
  }, RECOVERY_DEADLINE_MS);
  useGameStore.setState({ engineRecoverySession: flight.generation, engineRecoveryClaim: flight.claim });
  const complete = (result: FlightResult) => {
    clearTimeout(timer);
    if (inFlightRecovery !== flight) {
      resolveFlight({ kind: "superseded" });
      return;
    }
    if (flight.claim !== currentEngineClaim()) result = { kind: "superseded" };
    settleFlightNotice(flight, result);
    finish(result);
  };
  const work = binding
    ? recoverLocalGame(binding, { gameNumber: binding.lastVerifiedGameNumber, admit, beforeCommit })
    : restoreSavedGame(owner.adapter, owner.gameId, admit, beforeCommit);
  void work.then(complete, (error: unknown) => {
    if (admit()) debugLog(`engine-recovery: restore threw: ${error}`, "error");
    complete({ kind: admit() ? "failed" : "superseded" });
  });
  return promise;
}

export function attemptStateRehydrate(binding: LocalGameBinding): Promise<LocalGameRecovery>;
export function attemptStateRehydrate(fence?: () => void, sentClaim?: number): Promise<boolean>;
export function attemptStateRehydrate(
  bindingOrFence?: LocalGameBinding | (() => void), sentClaim?: number,
): Promise<LocalGameRecovery | boolean> {
  const owner = ownerNow();
  if (typeof bindingOrFence === "object") return attemptOwnedStateRehydrate(bindingOrFence);
  if (sentClaim !== undefined && owner.claim !== sentClaim) return Promise.resolve(true);
  const binding = matchingFlight(owner)?.binding ?? getLocalGameBinding();
  return startRecovery(owner, { binding, fence: bindingOrFence })
    .then((result) => result.kind !== "failed" && result.kind !== "refused" && result.kind !== "timedOut");
}

export async function attemptOwnedStateRehydrate(
  binding: LocalGameBinding, fence?: () => void, sentClaim = currentEngineClaim(), reason?: string,
): Promise<LocalGameRecovery> {
  const owner = ownerNow();
  if (owner.claim !== sentClaim) return { kind: "superseded" };
  const result = await startRecovery(owner, { binding, fence, reason });
  if (result.kind === "legacy-restored" || result.kind === "timedOut" || result.kind === "refused") return { kind: "failed" };
  return result as LocalGameRecovery;
}

export async function handleOwnedLocalEngineFailure(
  error: unknown, binding: LocalGameBinding, reason: string, unreadable = false,
  sentClaim = currentEngineClaim(), fence?: () => void,
): Promise<boolean> {
  const owner = ownerNow();
  const current = owner.claim === sentClaim
    && (isLocalGameBindingCurrent(binding) || !!matchingFlight(owner, binding));
  if (!current) return true;
  if (isEnginePanic(error)) {
    await routePanic(`${reason}-panic`, error.panic, binding, sentClaim, fence);
    return true;
  }
  if (error instanceof AdapterError && error.code === AdapterErrorCode.STATE_LOST) {
    await attemptOwnedStateRehydrate(binding, fence, sentClaim, reason);
    return true;
  }
  if (isLocalGameBindingCurrent(binding)) {
    if (error instanceof AdapterError && error.code === AdapterErrorCode.ENGINE_UNRESPONSIVE) {
      notifyEngineLost(`${reason}-timeout`);
    } else if (unreadable) notifyEngineLost(reason);
  }
  return false;
}

async function restoreSavedGame(
  adapter: EngineAdapter, gameId: string, admit: () => boolean, beforeCommit: () => void,
): Promise<FlightResult> {
  const saved = await loadGameForRecovery(gameId) ?? (await loadCheckpoints(gameId).catch((error: unknown) => {
    debugLog(`engine-recovery: IDB checkpoint load failed: ${error}`, "warn");
    return [];
  })).at(-1);
  if (!admit()) return { kind: "superseded" };
  if (!saved) return { kind: "failed" };
  await adapter.restoreState(saved);
  if (!admit()) return { kind: "superseded" };
  const resumed = await resumeWithGameplayPreferences(adapter, admit);
  if (!admit()) return { kind: "superseded" };
  const pair = resumed?.snapshot ?? await adapter.getSnapshot();
  if (!admit()) return { kind: "superseded" };
  beforeCommit();
  if (!admit()) return { kind: "superseded" };
  const accepted = useGameStore.getState().commitEngineSnapshot(pair, {
    extraState: {
      gameSessionGeneration: nextGameSessionGeneration(), restoredStackAutomation: resumed?.presentation ?? null,
      stateHistory: [], turnCheckpoints: [], rewindTargets: [], events: [], eventHistory: [],
      logHistory: (resumed?.presentation.logEntries ?? []).map((entry, seq) => ({ ...entry, seq })),
      nextLogSeq: resumed?.presentation.logEntries.length ?? 0,
      engineRecoverySession: null, engineRecoveryClaim: null,
    },
  });
  if (!accepted) return { kind: "refused" };
  debugLog("engine-recovery: restored trusted save; discarded pre-recovery decisions", "warn");
  return { kind: "legacy-restored" };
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
 * instrumentation, or the owned installation was recovered).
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
 * `attemptStateRehydrate` returns a current failure during a dispatch or AI action — or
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
 * Route a captured panic through a rehydrate-first triage: if the engine's
 * state survived (or can be rebuilt from its latest trusted capture), emit a
 * non-fatal notification so the user keeps playing. Only on rehydrate
 * failure does the blocking "Engine crashed" modal fire.
 *
 * Covers the common case where the panic happened in a side path
 * (instrumentation, a debug assertion in a helper) and the engine's
 * thread-local game state is still intact — the user saw the scary modal
 * even though nothing was actually broken. This keeps the modal reserved
 * for genuinely unrecoverable crashes.
 */
export async function routePanic(
  reason: string, panic?: string,
  bindingOrFence?: LocalGameBinding | (() => void) | null,
  sentClaim = currentEngineClaim(),
  typedFence?: () => void,
): Promise<void> {
  const owner = ownerNow();
  if (owner.claim !== sentClaim) return;
  const diagnostic = { reason, panic };
  const binding = typeof bindingOrFence === "object" && bindingOrFence !== null ? bindingOrFence : undefined;
  const fence = typeof bindingOrFence === "function" ? bindingOrFence : typedFence;
  const flight = matchingFlight(owner, binding);
  if (flight) {
    void startRecovery(owner, { binding: binding ?? flight.binding, fence, panic: diagnostic });
    return;
  }
  const currentBinding = binding ?? getLocalGameBinding();
  if (currentBinding || owner.adapter?.mutateLocal) {
    await startRecovery(owner, { binding: currentBinding, fence, panic: diagnostic });
    return;
  }
  const { gameMode, pendingUndoId } = useGameStore.getState();
  if (owner.adapter && pendingUndoId === null && (gameMode === "local" || gameMode === "ai")) {
    try {
      const snapshot = await owner.adapter.getSnapshot();
      if (!ownerIsCurrent(owner)) return;
      if (matchingFlight(owner)) {
        void startRecovery(owner, { fence, panic: diagnostic });
        return;
      }
      const current = useGameStore.getState();
      if (current.pendingUndoId !== null || isEngineRecovering(current) || !current.commitEngineSnapshot(snapshot)) return;
      reportPanic(diagnostic, false);
      return;
    } catch (error) {
      if (!ownerIsCurrent(owner)) return;
      const intervening = matchingFlight(owner);
      if (intervening) {
        void startRecovery(owner, { binding: intervening.binding, fence, panic: diagnostic });
        return;
      }
      if (error instanceof AdapterError && error.code === AdapterErrorCode.STATE_LOST) {
        await startRecovery(owner, { fence, panic: diagnostic });
        return;
      }
    }
  }
  reportPanic(diagnostic, true);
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
