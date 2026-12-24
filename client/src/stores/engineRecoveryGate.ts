import { AdapterError, AdapterErrorCode } from "../adapter/types";

/**
 * The one ownership rule. The engine has one owner at a time, named by a claim
 * number. Every path that takes the engine over (a new game's setup, a
 * saved-game load, an explicit restore or import, leaving the game, a reset)
 * claims it when it BEGINS, and that ends every older holder: a lost-state
 * report, a recovery and its marker each carry the claim they began under, are
 * compared with the current claim wherever they act, and do nothing once it
 * has moved. The session generation cannot do this job alone: local games
 * share one worker, a new game publishes its generation only after its first
 * snapshot, and a restore of this game's checkpoint keeps it.
 */
let engineClaim = 0;

export function claimEngine(): number {
  engineClaim += 1;
  return engineClaim;
}

export function currentEngineClaim(): number {
  return engineClaim;
}

export interface EngineRecoveryGateState {
  engineRecoverySession: number | null;
  /** The claim the recovery that owns the marker began under. */
  engineRecoveryClaim?: number | null;
  gameSessionGeneration: number;
}

/**
 * Whether a recovery is restoring a save into the engine while the store still
 * shows the board the engine lost. True only while the recovery's session is
 * the current one and nobody has taken the engine over since it began, so a
 * game that replaced the session, or a restore that replaced the recovery, is
 * never held back by it.
 */
export function isEngineRecovering(state: EngineRecoveryGateState): boolean {
  return state.engineRecoverySession !== null
    && state.engineRecoverySession === state.gameSessionGeneration
    && (state.engineRecoveryClaim == null || state.engineRecoveryClaim === engineClaim);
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

/** Whether `err` is the engine reporting that its game state is gone. */
export function isStateLostError(err: unknown): boolean {
  return err instanceof AdapterError && err.code === AdapterErrorCode.STATE_LOST;
}

/**
 * True when `err` was handed to recovery or belongs to an owner that has since
 * been replaced: the caller drops its response either way. `claim` is the
 * engine claim read when the request was SENT; a report that outlived its
 * owner (a checkpoint restore, an import, a new game) starts nothing.
 */
export async function recoverIfStateLost(err: unknown, reason: string, claim: number): Promise<boolean> {
  if (!lostStateHandler) return false;
  if (!isStateLostError(err)) return false;
  if (claim !== engineClaim) return true;
  await lostStateHandler(reason);
  return true;
}
