/**
 * The "waiting for a disconnected player" notices of a server game: which seat
 * each one names, and when it stops being true.
 */
import { useEffect } from "react";

import type { EngineSnapshot } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { type AbsenceBaseline, playerToastKey, useMultiplayerStore } from "../stores/multiplayerStore.ts";

/**
 * The seat a server notice is about. A server that names none is a two-player
 * one, where it is the other seat.
 */
export function absentSeat(playerId: number | undefined, myId: number | null): number {
  return playerId ?? ((myId ?? 0) === 0 ? 1 : 0);
}

/**
 * Whether `seat` is out of a game that goes on. A two-player game ends with its
 * first elimination, and the loser of one game of a match is still to sideboard.
 */
function isOut(seat: number, { state }: EngineSnapshot): boolean {
  return state.players.length > 2 && (state.eliminated_players?.includes(seat) ?? false);
}

/** Starts waiting for `seat`. `newest` is the last state received before the notice. */
export function raiseSeatAbsence(seat: number, newest: EngineSnapshot | undefined): void {
  useMultiplayerStore.getState().setPlayerDisconnected(
    seat,
    newest && { alreadyOut: isOut(seat, newest) },
  );
}

/** Stops waiting for `playerId`. */
export function clearSeatAbsence(playerId: number): void {
  const store = useMultiplayerStore.getState();
  store.setPlayerReconnected(playerId);
  store.clearToast(playerToastKey(playerId));
}

const isUnsure = (raised: AbsenceBaseline | undefined) => !raised || raised.returnMayBeMissed === true;

/**
 * The server says `playerId` is back. Returns whether any seat is still awaited.
 *
 * Any return also ends every wait that no later message may end by name: one
 * raised before the first state, since removing a seat before the start drops
 * it or moves it down one; one from before this viewer's own reconnect, since
 * the seat's return may have been missed; and one from before an approved
 * takeback, which changes who is out, and with it whom the server waits for,
 * without a message for each seat.
 *
 * It also ends the wait for a seat knocked out since its notice: the server
 * sends no return for a seat it settled while another player was away. `newest`,
 * the last state received, tells, not the board, which is written only after its
 * animations. A seat already out when announced is one the server still waits for.
 */
export function clearAbsenceOnReturn(playerId: number, newest?: EngineSnapshot): boolean {
  const { disconnectedPlayers, absenceBaselines } = useMultiplayerStore.getState();
  [...disconnectedPlayers]
    .filter((seat) => {
      const raised = absenceBaselines.get(seat);
      return seat === playerId
        || isUnsure(raised)
        || (newest !== undefined && !raised?.alreadyOut && isOut(seat, newest));
    })
    .forEach(clearSeatAbsence);
  return useMultiplayerStore.getState().disconnectedPlayers.size > 0;
}

/**
 * Stops waiting for every seat once the game is over, for which the server sends
 * no return. A seat knocked out of a game that goes on waits for one: with AI
 * seats alone left, the server's timer runs on and ends the game, and this page
 * can't tell which seats are AI.
 *
 * A notice also belongs to the one game it was raised in: leaving that game
 * drops it, so it cannot hold the next game's popup open.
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
