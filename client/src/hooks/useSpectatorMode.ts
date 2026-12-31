import { SPECTATOR_PLAYER_ID } from "../constants/game";
import { useGameStore } from "../stores/gameStore";
import { useMultiplayerStore } from "../stores/multiplayerStore";
import { getPlayerId, usePlayerId } from "./usePlayerId";

/** The same answer as {@link useSpectatorMode}, read from the stores right now,
 *  for event handlers that must not close over a render. */
export function isSpectatorModeNow(): boolean {
  if (useGameStore.getState().gameMode === "spectate") return true;
  if (useMultiplayerStore.getState().isSpectator) return true;
  return getPlayerId() === SPECTATOR_PLAYER_ID;
}

/** True when the local client must not submit game actions (live or eliminated spectator). */
export function useSpectatorMode(): boolean {
  const isSpectator = useMultiplayerStore((s) => s.isSpectator);
  const gameMode = useGameStore((s) => s.gameMode);
  const playerId = usePlayerId();
  if (gameMode === "spectate") return true;
  if (isSpectator) return true;
  return playerId === SPECTATOR_PLAYER_ID;
}
