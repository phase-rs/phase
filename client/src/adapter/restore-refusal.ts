/**
 * Single authority for reading the code on a failed restore.
 *
 * The engine decides which refusals mean "this save is incompatible with this
 * version" and throws those as an `Error` with this `code`
 * (`restore_failure_to_js` in engine-wasm). The engine worker and the
 * main-thread fallback both read it here, so neither inspects the message.
 *
 * Deliberately dependency-free: `engine-worker.ts` imports it into the worker
 * bundle, which must not pull in the main-thread adapter types.
 */
const INCOMPATIBLE_SAVE_ERROR_CODE = "RESTORE_INCOMPATIBLE";

/** Whether the engine refused to restore a save as incompatible. */
export function isIncompatibleSaveRefusal(error: unknown): error is Error {
  return error instanceof Error
    && (error as Error & { code?: unknown }).code === INCOMPATIBLE_SAVE_ERROR_CODE;
}

/** A refusal from a local WASM restore export, not a client or worker failure. */
export class EngineRestoreRefusal extends Error {}

export class CardDatabaseUnavailable extends Error {}

export function callLocalRestore<T>(restore: () => T): T {
  try {
    return restore();
  } catch (error) {
    // These WASM exports throw bare strings for ordinary refusals and coded
    // Errors for incompatible saves. A runtime trap is not a refusal.
    if (typeof error === "string") throw new EngineRestoreRefusal(error);
    throw error;
  }
}
