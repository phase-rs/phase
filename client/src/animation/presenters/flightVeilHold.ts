import type { GameState } from "../../adapter/types.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const SURFACE_POLL_MS = 16;
const SURFACE_WAIT_MS = 5000;

/** Give each presenter its own hold. A late release must not uncover a card
 * another presenter is still replacing. */
const holdersByObject = new Map<number, Set<symbol>>();

export function holdFlightVeil(objectId: number): () => void {
  const token = Symbol();
  const holders = holdersByObject.get(objectId) ?? new Set<symbol>();
  if (holders.size === 0) holdersByObject.set(objectId, holders);
  holders.add(token);
  if (!useAnimationStore.getState().flightVeiledObjectIds.has(objectId)) {
    useAnimationStore.getState().veilFlight(objectId);
  }
  return () => {
    if (!holders.delete(token) || holders.size !== 0) return;
    holdersByObject.delete(objectId);
    if (useAnimationStore.getState().flightVeiledObjectIds.has(objectId)) {
      useAnimationStore.getState().unveilFlight(objectId);
    }
  };
}

interface FlightVeilHoldOptions {
  mountedSelector?: string;
  removedSelector?: string;
  shouldRelease?: (state: GameState | null) => boolean;
  signal?: AbortSignal;
}

/** Release an owner's hold on commit, after React has mounted or retired the
 * relevant surface when requested. Both stores remain subscribed throughout
 * the mount wait: a session change or an abandoned snapshot wins over commit.
 * Cancelling the wait alone transfers responsibility back to the caller. */
export function releaseFlightVeilOnCommit(
  snapshotSeq: number,
  release: () => void,
  { mountedSelector, removedSelector, shouldRelease, signal }: FlightVeilHoldOptions = {},
): () => void {
  const initial = useGameStore.getState();
  let settled = false;
  const stops: Array<() => void> = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let waitedMs = 0;

  const cancel = () => {
    if (settled) return;
    settled = true;
    clearTimeout(timer);
    for (const stop of stops) stop();
    signal?.removeEventListener("abort", finish);
  };
  const finish = () => {
    if (settled) return;
    cancel();
    release();
  };
  const settle = () => {
    if (settled) return;
    const game = useGameStore.getState();
    const animation = useAnimationStore.getState();
    if (signal?.aborted || snapshotSeq <= 0 || animation.abandonedSnapshotSeq >= snapshotSeq
      || game.gameSessionGeneration !== initial.gameSessionGeneration || game.rewindCount !== initial.rewindCount
      || game.pendingUndoId !== initial.pendingUndoId) {
      finish();
      return;
    }
    if (game.lastCommittedSeq < snapshotSeq) return;
    if (shouldRelease?.(game.gameState)) {
      finish();
      return;
    }
    if (timer !== undefined) return;
    const ready = typeof document === "undefined" || (
      (!mountedSelector || document.querySelector(mountedSelector) !== null)
      && (!removedSelector || document.querySelector(removedSelector) === null)
    );
    if (ready || waitedMs >= SURFACE_WAIT_MS) {
      finish();
      return;
    }
    timer = setTimeout(() => {
      timer = undefined;
      waitedMs += SURFACE_POLL_MS;
      settle();
    }, SURFACE_POLL_MS);
  };
  stops.push(useGameStore.subscribe(settle), useAnimationStore.subscribe(settle));
  signal?.addEventListener("abort", finish, { once: true });
  settle();
  return cancel;
}
