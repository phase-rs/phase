/**
 * The "waiting for a disconnected player" notices of a server game: which seat
 * each one names, and when it stops being true.
 */
import { useEffect } from "react";

import { useGameStore } from "../stores/gameStore.ts";
import { playerToastKey, useMultiplayerStore } from "../stores/multiplayerStore.ts";

/**
 * The seat a server notice is about. A server that names none is a two-player
 * one, where it is the other seat.
 */
export function absentSeat(playerId: number | undefined, myId: number | null): number {
  return playerId ?? ((myId ?? 0) === 0 ? 1 : 0);
}

/** Stops waiting for `playerId`. Returns whether any seat is still awaited. */
export function clearSeatAbsence(playerId: number): boolean {
  const store = useMultiplayerStore.getState();
  store.setPlayerReconnected(playerId);
  store.clearToast(playerToastKey(playerId));
  return useMultiplayerStore.getState().disconnectedPlayers.size > 0;
}

/**
 * Stops waiting for a seat that no longer has a part in the game: one knocked
 * out of a game that goes on, or any seat once the game is over. The server
 * sends no message for either, so both are read from the game state.
 *
 * A notice also belongs to the one game it was raised in: leaving that game
 * drops it, so it cannot hold the next game's popup open.
 */
export function useClearEndedAbsences(
  gameId: string | undefined,
  onNoneAwaited: () => void,
): void {
  const awaited = useMultiplayerStore((s) => s.disconnectedPlayers);
  const gameOver = useGameStore((s) => s.waitingFor?.type === "GameOver");
  // A two-player game ends with its first elimination, and the loser of one
  // game of a match is still to sideboard, so only a larger table has seats
  // that are out while play goes on.
  const eliminated = useGameStore((s) =>
    (s.gameState?.players.length ?? 0) > 2 ? s.gameState?.eliminated_players : undefined,
  );

  useEffect(
    () => () => {
      [...useMultiplayerStore.getState().disconnectedPlayers].forEach(clearSeatAbsence);
      onNoneAwaited();
    },
    [gameId, onNoneAwaited],
  );

  useEffect(() => {
    const ended = [...awaited].filter((seat) => gameOver || eliminated?.includes(seat));
    if (ended.length === 0) return;
    const stillAwaited = ended.map(clearSeatAbsence).at(-1);
    if (!stillAwaited) onNoneAwaited();
  }, [awaited, gameOver, eliminated, onNoneAwaited]);
}
