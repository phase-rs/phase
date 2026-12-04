import { AdapterError, AdapterErrorCode } from "../adapter/types";

export interface EngineRecoveryGateState {
  engineRecoverySession: number | null;
  gameSessionGeneration: number;
}

/**
 * Whether a recovery is restoring a save into the engine while the store still
 * shows the board the engine lost. True only while the recovery's session is
 * the current one, so a game that replaced the session is never held back.
 */
export function isEngineRecovering(state: EngineRecoveryGateState): boolean {
  return state.engineRecoverySession !== null
    && state.engineRecoverySession === state.gameSessionGeneration;
}

/**
 * Who owns the engine's game. Local games share one worker, and a new game's
 * session generation is published only after its first snapshot is read, so
 * the generation alone cannot tell a recovery's game from the one replacing
 * it. Every path that takes the engine over (setup, a saved-game load, an
 * explicit restore, teardown) claims it when it BEGINS; a recovery records the
 * claim it started under and stops writing once another claim exists.
 */
let engineClaim = 0;

export function claimEngine(): number {
  engineClaim += 1;
  return engineClaim;
}

export function currentEngineClaim(): number {
  return engineClaim;
}

/**
 * Starts recovery for a choice whose submission found the engine's state lost.
 * Registered by the dispatch pipeline, which owns the queue fence, so the store
 * can reach the same recovery without importing it.
 */
type LostStateHandler = (reason: string) => Promise<void>;
let lostStateHandler: LostStateHandler | null = null;

export function setLostStateHandler(handler: LostStateHandler | null): void {
  lostStateHandler = handler;
}

/** True when `err` was handed to recovery: the caller drops its response. */
export async function recoverIfStateLost(err: unknown, reason: string): Promise<boolean> {
  if (!lostStateHandler) return false;
  if (!(err instanceof AdapterError) || err.code !== AdapterErrorCode.STATE_LOST) return false;
  await lostStateHandler(reason);
  return true;
}
