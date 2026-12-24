/**
 * The "waiting for a disconnected player" notices of a server game: which seat
 * each one names, and when it stops being true.
 */
import { useEffect } from "react";

import type { EngineSnapshot, GameState } from "../adapter/types.ts";
import { type GameStore, useGameStore } from "../stores/gameStore.ts";
import { type AbsenceBaseline, playerToastKey, useMultiplayerStore } from "../stores/multiplayerStore.ts";

/**
 * The seat a server notice is about. A server that names none is a two-player
 * one, where it is the other seat.
 */
export function absentSeat(playerId: number | undefined, myId: number | null): number {
  return playerId ?? ((myId ?? 0) === 0 ? 1 : 0);
}

/**
 * Starts waiting for `seat`. Notices are handled on arrival while the board is
 * written only after its animations, so what the notice is compared with is
 * `newest`, the last state received before it, not the board.
 */
export function raiseSeatAbsence(seat: number, newest: EngineSnapshot | undefined): void {
  useMultiplayerStore.getState().setPlayerDisconnected(
    seat,
    newest && {
      newestSeq: newest.seq,
      alreadyOut: newest.state.eliminated_players?.includes(seat) ?? false,
    },
  );
}

/** Stops waiting for `playerId`. Returns whether any seat is still awaited. */
export function clearSeatAbsence(playerId: number): boolean {
  const store = useMultiplayerStore.getState();
  store.setPlayerReconnected(playerId);
  store.clearToast(playerToastKey(playerId));
  return useMultiplayerStore.getState().disconnectedPlayers.size > 0;
}

/**
 * Whether `state`, received as `seq`, has `seat` knocked out since `raised`. A
 * two-player game ends with its first elimination, and the loser of one game of
 * a match is still to sideboard, so only a larger table has seats that are out
 * while play goes on. A seat already out when announced is one the server still
 * waits for.
 */
function outSince(seat: number, raised: AbsenceBaseline | undefined, state: GameState, seq: number): boolean {
  return state.players.length > 2
    && !raised?.alreadyOut
    && seq > (raised?.newestSeq ?? Number.NEGATIVE_INFINITY)
    && (state.eliminated_players?.includes(seat) ?? false);
}

const isUnsure = (raised: AbsenceBaseline | undefined) => !raised || raised.returnMayBeMissed === true;

/**
 * The server says `playerId` is back. Returns whether any seat is still awaited.
 *
 * Any return also ends every wait that no later message may end by name: one
 * raised before the first state, since removing a seat before the start drops
 * it or moves it down one, and one from before this viewer's own reconnect,
 * since the seat's return may have been missed. So does one for a seat knocked
 * out by `newest`, the last state received: the server sends no return for a seat
 * it settled while another player was away.
 */
export function clearAbsenceOnReturn(playerId: number, newest?: EngineSnapshot): boolean {
  const { disconnectedPlayers, absenceBaselines } = useMultiplayerStore.getState();
  [...disconnectedPlayers]
    .filter((seat) => {
      const raised = absenceBaselines.get(seat);
      return seat === playerId
        || isUnsure(raised)
        || (newest !== undefined && outSince(seat, raised, newest.state, newest.seq));
    })
    .forEach(clearSeatAbsence);
  return useMultiplayerStore.getState().disconnectedPlayers.size > 0;
}

/** The awaited seats that no longer have a part in the game `game` shows. */
function endedSeats(
  { waitingFor, gameState, lastCommittedSeq }: GameStore,
  { disconnectedPlayers, absenceBaselines, activePlayerId }: ReturnType<typeof useMultiplayerStore.getState>,
): number[] {
  const awaited = [...disconnectedPlayers];
  if (waitingFor?.type === "GameOver") return awaited;
  if (!gameState) return [];
  // The server plays on without a knocked-out seat only while a human is still
  // in; with AI seats alone left, its timer runs on and ends the game. The one
  // human this page can be sure of is its own viewer.
  const viewer = gameState.players.find(({ id }) => id === activePlayerId);
  if (!viewer || gameState.eliminated_players?.includes(viewer.id)) return [];
  return awaited.filter((seat) => outSince(seat, absenceBaselines.get(seat), gameState, lastCommittedSeq));
}

/**
 * Stops waiting for a seat that no longer has a part in the game: one knocked
 * out while this viewer plays on, or any seat once the game is over. For a
 * knocked-out seat the server sends a return only on its next sweep (about 10
 * seconds), and holds it back while another player still in the game is away;
 * for the end of the game it sends nothing. So both are read from the state. A
 * viewer who is out, or has no seat, waits for the next return the server reports.
 *
 * A notice also belongs to the one game it was raised in: leaving that game
 * drops it, so it cannot hold the next game's popup open.
 */
export function useClearEndedAbsences(
  gameId: string | undefined,
  onNoneAwaited: () => void,
): void {
  const awaited = useMultiplayerStore((s) => s.disconnectedPlayers);
  // A string, so that a commit re-renders only when the answer changes.
  const ended = useGameStore((s) => endedSeats(s, useMultiplayerStore.getState()).join(","));

  useEffect(
    () => () => {
      [...useMultiplayerStore.getState().disconnectedPlayers].forEach(clearSeatAbsence);
      onNoneAwaited();
    },
    [gameId, onNoneAwaited],
  );

  useEffect(() => {
    if (!ended) return;
    // Read again: a notice may have been replaced since this render.
    const seats = endedSeats(useGameStore.getState(), useMultiplayerStore.getState());
    if (seats.length === 0) return;
    const stillAwaited = seats.map(clearSeatAbsence).at(-1);
    if (!stillAwaited) onNoneAwaited();
  }, [awaited, ended, onNoneAwaited]);
}
