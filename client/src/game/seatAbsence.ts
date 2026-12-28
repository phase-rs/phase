/**
 * The "waiting for a disconnected player" notices of a server game: the seats
 * the server is waiting for, and when they stop being true.
 */
import { useEffect } from "react";

import { playerToastKey, useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { useGameStore } from "../stores/gameStore.ts";

export interface AwaitedSeat {
  playerId: number;
  graceSeconds: number;
}

/** The server rounds the seconds up, and a message takes a moment to arrive. */
const SAME_END_SLACK_MS = 2_000;

export function clearSeatAbsence(playerId: number): void {
  const store = useMultiplayerStore.getState();
  store.setPlayerReconnected(playerId);
  store.clearToast(playerToastKey(playerId));
}

/**
 * Replaces the server's awaited seats with `seats`, which is the complete list.
 * Seats no longer listed lose their mark and countdown toast. A listed seat
 * whose toast already says the same keeps it, so a repeated list does not
 * restart it. Returns whether any seat is awaited.
 */
export function applyAwaitedSeats(
  seats: readonly AwaitedSeat[],
  toastMessage: (seat: number) => string,
): boolean {
  const listed = new Set(seats.map(({ playerId }) => playerId));
  for (const seat of [...useMultiplayerStore.getState().disconnectedPlayers]) {
    if (!listed.has(seat)) clearSeatAbsence(seat);
  }
  const now = Date.now();
  for (const { playerId, graceSeconds } of seats) {
    const store = useMultiplayerStore.getState();
    if (!store.disconnectedPlayers.has(playerId)) store.setPlayerDisconnected(playerId);
    const key = playerToastKey(playerId);
    // Lapsed, but listed until the server ends the game: nothing left to count.
    if (graceSeconds === 0) {
      store.clearToast(key);
      continue;
    }
    const toast = store.toasts.get(key);
    const message = toastMessage(playerId);
    const endsAt = now + graceSeconds * 1000;
    if (toast?.message === message && Math.abs(toast.expiresAt - endsAt) <= SAME_END_SLACK_MS) continue;
    store.showToast(message, { countdownSeconds: graceSeconds, key });
  }
  return seats.length > 0;
}

/**
 * Stops waiting for every seat once the game is over or the page moves to
 * another game, when the server sends no empty list.
 */
export function useClearEndedAbsences(
  gameId: string | undefined,
  onNoneAwaited: () => void,
): void {
  const awaited = useMultiplayerStore((s) => s.disconnectedPlayers);
  const over = useGameStore((s) => s.waitingFor?.type === "GameOver");

  useEffect(
    () => () => {
      [...useMultiplayerStore.getState().disconnectedPlayers].forEach(clearSeatAbsence);
      onNoneAwaited();
    },
    [gameId, onNoneAwaited],
  );

  useEffect(() => {
    if (!over || awaited.size === 0) return;
    [...awaited].forEach(clearSeatAbsence);
    onNoneAwaited();
  }, [awaited, over, onNoneAwaited]);
}
