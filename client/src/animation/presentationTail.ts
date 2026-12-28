import { drawMotionPreference } from "./cardFlightTiming.ts";

/** A draw can reach its provisional slot before the destination is committed.
 * Keep the handoff alive independently of the Director and dispatch. */
const DRAW_TAIL_WATCHDOG_MS = 8_000;

interface Tail {
  active: Set<() => void>;
  /** The `active` cancels that belong to a draw. */
  draws: Set<() => void>;
  landedVeils: Set<() => void>;
  watchdog?: ReturnType<typeof setTimeout>;
}
// Null groups independently timed cues that do not own a publication handoff.
const tails = new Map<number | null, Tail>();
let motionQuery: MediaQueryList | undefined;

function onMotionChange({ matches }: MediaQueryListEvent): void {
  if (matches) cancelPresentationTails();
}

function track(seq: number | null, cancel: () => void, kind: "active" | "landedVeils", isDraw = false): () => void {
  if (seq !== null && seq <= 0) return () => {};
  if (tails.size === 0) {
    motionQuery = drawMotionPreference();
    motionQuery?.addEventListener?.("change", onMotionChange);
  }
  let tail = tails.get(seq);
  if (!tail) tails.set(seq, tail = { active: new Set(), draws: new Set(), landedVeils: new Set() });
  const tracked = tail;
  tracked[kind].add(cancel);
  if (isDraw) tracked.draws.add(cancel);
  return () => {
    tracked.draws.delete(cancel);
    if (!tracked[kind].delete(cancel) || tails.get(seq) !== tracked || tracked.active.size > 0) return;
    // The flights are done; only a landed veil's DOM handoff may remain.
    clearTimeout(tracked.watchdog);
    tracked.watchdog = undefined;
    if (tracked.landedVeils.size === 0) discardTail(seq);
  };
}

/** `draw` marks a flight a hand-surface change cuts (a draw or a cancelled
 *  cast's return): opening or closing the hand cuts only those. */
export function trackFlight(seq: number, cancel: () => void, draw = false): () => void {
  return track(seq, cancel, "active", draw);
}

/** Cancellable by presentation resets, but not by the publication watchdog. */
export function trackPresentationCue(cancel: () => void): () => void {
  return track(null, cancel, "active");
}

/** A landed veil stays cancellable until its DOM handoff is done. */
export function trackLandedVeil(seq: number, cancel: () => void): () => void {
  return track(seq, cancel, "landedVeils");
}

/** Once committed, bound how long a stalled renderer may keep a hand slot veiled. */
export function commitPresentationTail(seq: number): void {
  const tail = tails.get(seq);
  if (tail && tail.active.size > 0 && tail.watchdog === undefined) {
    tail.watchdog = setTimeout(discardPresentationTail, DRAW_TAIL_WATCHDOG_MS, seq);
  }
}

export function discardPresentationTail(seq: number): void {
  discardTail(seq);
}

function discardTail(seq: number | null): void {
  const tail = tails.get(seq);
  if (!tail) return;
  tails.delete(seq);
  if (tails.size === 0) {
    motionQuery?.removeEventListener?.("change", onMotionChange);
    motionQuery = undefined;
  }
  clearTimeout(tail.watchdog);
  for (const cancel of tail.active) cancel();
  for (const cancel of tail.landedVeils) cancel();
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
  for (const seq of tails.keys()) discardTail(seq);
}

/** Cuts only the draws in flight, leaving every other tracked cue (a quiet
 *  departure, a pulse) to finish. Like `cancelPresentationTails` it also bumps
 *  the epoch, so a draw still waiting for its face cannot start afterwards. */
export function cancelDrawTails(): void {
  cancelEpoch += 1;
  for (const tail of [...tails.values()]) {
    for (const cancel of [...tail.draws]) cancel();
  }
}
