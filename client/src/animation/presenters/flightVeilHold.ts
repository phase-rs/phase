import type { GameState } from "../../adapter/types.ts";
import { useAnimationStore, type FlightVeilScope } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const SURFACE_POLL_MS = 16;
const SURFACE_WAIT_MS = 5000;

/** Give each presenter its own hold on the surface it is replacing. A late
 * release must not uncover a card another presenter is still replacing, and
 * a hold on the surface a card left never hides the surface it arrives on. */
const holdersByObject = new Map<number, Map<FlightVeilScope, Set<symbol>>>();

export function holdFlightVeil(objectId: number, surface: FlightVeilScope = "all"): () => void {
  const token = Symbol();
  let byScope = holdersByObject.get(objectId);
  if (!byScope) {
    byScope = new Map();
    holdersByObject.set(objectId, byScope);
  }
  let holders = byScope.get(surface);
  if (!holders) {
    holders = new Set();
    byScope.set(surface, holders);
  }
  holders.add(token);
  if (holders.size === 1) {
    const store = useAnimationStore.getState();
    if (surface === "all") store.veilFlight(objectId);
    else store.veilFlight(objectId, surface);
  }
  return () => {
    const scopes = holdersByObject.get(objectId);
    const tokens = scopes?.get(surface);
    if (!tokens?.delete(token) || tokens.size !== 0) return;
    scopes!.delete(surface);
    if (scopes!.size === 0) holdersByObject.delete(objectId);
    const store = useAnimationStore.getState();
    const active = store.flightVeilScopes.get(objectId);
    if (active === undefined || !active.has(surface)) return;
    // A main/global hold keeps the original one-argument call; only a quiet
    // removal's scoped hold passes its surface.
    if (surface === "all" && active.size === 1) store.unveilFlight(objectId);
    else store.unveilFlight(objectId, surface);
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
