/** Automatic recovery follows the browser-local installation that reported loss. */
import { trackEvent } from "../services/telemetry";
import { AdapterError, AdapterErrorCode } from "../adapter/types";
import {
  getLocalGameBinding,
  isLocalGameBindingCurrent,
  recoverLocalGame,
  useGameStore,
  type LocalGameBinding,
  type LocalGameRecovery,
} from "../stores/gameStore";

export async function attemptStateRehydrate(binding?: LocalGameBinding): Promise<LocalGameRecovery> {
  return binding ? recoverLocalGame(binding) : { kind: "failed" };
}

export async function handleOwnedLocalEngineFailure(
  error: unknown, binding: LocalGameBinding, reason: string, unreadable = false,
): Promise<void> {
  if (!isLocalGameBindingCurrent(binding)) return;
  if (isEnginePanic(error)) {
    await routePanic(`${reason}-panic`, error.panic, binding);
    return;
  }
  if (error instanceof AdapterError && error.code === AdapterErrorCode.STATE_LOST) {
    const recovery = await attemptStateRehydrate(binding);
    if (recovery.kind === "failed" && isLocalGameBindingCurrent(binding)) notifyEngineLost(reason);
  } else if (error instanceof AdapterError && error.code === AdapterErrorCode.ENGINE_UNRESPONSIVE) {
    notifyEngineLost(`${reason}-timeout`);
  } else if (unreadable) {
    notifyEngineLost(reason);
  }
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
  reason: string, panic?: string, binding: LocalGameBinding | null = getLocalGameBinding() ?? null,
): Promise<void> {
  const source = useGameStore.getState();
  const recovery = await attemptStateRehydrate(binding ?? undefined);
  if (recovery.kind === "superseded") return;
  const rehydrated = recovery.kind === "current" || recovery.kind === "installed";
  if (rehydrated && !isLocalGameBindingCurrent(recovery.binding)) return;
  if (!rehydrated && (binding ? !isLocalGameBindingCurrent(binding)
    : source.gameSessionGeneration !== useGameStore.getState().gameSessionGeneration)) return;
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
