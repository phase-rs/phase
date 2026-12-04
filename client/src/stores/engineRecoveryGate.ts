/**
 * The recovery gate: whether engine recovery is restoring the CURRENT game
 * session. The store holds the session generation the recovery began under, so
 * a game that replaces that session (a new game, a resumed save, a restore) is
 * never held back by a restore that is still settling for the old one.
 */
export interface EngineRecoveryGateState {
  engineRecoverySession: number | null;
  gameSessionGeneration: number;
}

export function isEngineRecovering(state: EngineRecoveryGateState): boolean {
  return state.engineRecoverySession !== null
    && state.engineRecoverySession === state.gameSessionGeneration;
}
