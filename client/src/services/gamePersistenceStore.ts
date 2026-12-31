import { createStore, type UseStore } from "idb-keyval";
import type { PersistedGameState } from "../adapter/types";

// Each realm opens its own connection to the same store. ActiveGameMeta stays
// in localStorage; the trusted envelope can exceed localStorage's quota.
let gameStore: UseStore | undefined;

export function getGameStore(): UseStore {
  return gameStore ??= createStore("phase-game-state", "phase-game-state");
}

export function isTerminalPersistedState(state: PersistedGameState): boolean {
  const publicState = "state" in state ? state.state : state;
  return (
    publicState.match_phase === "Completed"
    || (!publicState.match_phase && publicState.waiting_for.type === "GameOver")
  );
}
