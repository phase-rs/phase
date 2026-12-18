import { drawMotionPreference } from "./cardFlightTiming.ts";

/** A draw can reach its provisional slot before the destination is committed.
 * Keep the handoff alive independently of the Director and dispatch. */
const DRAW_TAIL_WATCHDOG_MS = 8_000;

interface Tail {
  active: Set<() => void>;
  watchdog?: ReturnType<typeof setTimeout>;
}
const tails = new Map<number, Tail>();
let motionQuery: MediaQueryList | undefined;

function onMotionChange({ matches }: MediaQueryListEvent): void {
  if (matches) cancelPresentationTails();
}

export function trackFlight(seq: number, cancel: () => void): () => void {
  if (seq <= 0) return () => {};
  if (tails.size === 0) {
    motionQuery = drawMotionPreference();
    motionQuery?.addEventListener?.("change", onMotionChange);
  }
  let tail = tails.get(seq);
  if (!tail) tails.set(seq, tail = { active: new Set() });
  const tracked = tail;
  tracked.active.add(cancel);
  return () => {
    if (!tracked.active.delete(cancel)) return;
    if (tracked.active.size === 0 && tails.get(seq) === tracked) discardPresentationTail(seq);
  };
}

/** Once committed, bound how long a stalled renderer may keep a hand slot veiled. */
export function commitPresentationTail(seq: number): void {
  const tail = tails.get(seq);
  if (tail && tail.watchdog === undefined) {
    tail.watchdog = setTimeout(discardPresentationTail, DRAW_TAIL_WATCHDOG_MS, seq);
  }
}

export function discardPresentationTail(seq: number): void {
  const tail = tails.get(seq);
  if (!tail) return;
  tails.delete(seq);
  if (tails.size === 0) {
    motionQuery?.removeEventListener?.("change", onMotionChange);
    motionQuery = undefined;
  }
  clearTimeout(tail.watchdog);
  for (const cancel of tail.active) cancel();
}

let cancelEpoch = 0;

/** Bumped by every `cancelPresentationTails()`. Work offered before a cancel
 *  but not yet tracked (a draw still waiting for its face, or about to fall
 *  back to Classic) compares this to know it may no longer start. */
export function presentationCancelEpoch(): number {
  return cancelEpoch;
}

/** Whether a draw offered before a cancel may no longer start or fall back. */
export function drawCancelled(draw: { signal?: AbortSignal; cancelEpoch: number }): boolean {
  return draw.signal?.aborted === true || draw.cancelEpoch !== presentationCancelEpoch();
}

export function cancelPresentationTails(): void {
  cancelEpoch += 1;
  for (const seq of tails.keys()) discardPresentationTail(seq);
}
