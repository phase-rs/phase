import type { PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePlayerId } from "./usePlayerId.ts";

/** The seat that "you" names in text; `undefined` for a watcher, who has none. A knocked-out
 *  player keeps theirs, which is why this asks the game mode and not `useSpectatorMode()`. */
export function useOwnSeat(): PlayerId | undefined {
  const gameMode = useGameStore((s) => s.gameMode);
  const playerId = usePlayerId();
  return gameMode === "spectate" ? undefined : playerId;
}
