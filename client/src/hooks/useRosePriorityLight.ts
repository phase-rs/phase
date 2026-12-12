import { useCallback, useEffect, useSyncExternalStore } from "react";

import type { GameState } from "../adapter/types.ts";
import { windowIdentity, windowKey } from "../game/priorityAttention.ts";
import { useGameStore } from "../stores/gameStore.ts";
import {
  PRIORITY_PAUSE_MS,
  priorityWaitSeat,
} from "../viewmodel/stateDisplay.ts";

/**
 * The one clock behind an ordinary priority window's chrome, in every tone.
 *
 * A quick priority pass is not a decision, so the table wash, the plate pulse
 * and the seat light must not flash for it — rose on an opponent's window,
 * emerald on the bottom seat's own, amber while an auto-pass is armed. The
 * clock is keyed on the seat the game is waiting on and on its priority window
 * (turn, step, stack): a new seat or a new window restarts the pause, while
 * any number of state updates that leave the same seat holding the same
 * priority window keep it running — including a presentation that
 * switches between rose, emerald and amber. The key comes from the
 * authoritative store, observed outside React rendering, so two commits
 * batched into one render still reach it: priority passing to seat 2 and back
 * to seat 1 in one batch is an interruption and restarts the pause, even
 * though no surface ever rendered seat 2. Components only read the result, so
 * a surface that mounts late (a tab switch, a layout change) sees the elapsed
 * pause instead of starting its own. When the last reader unmounts, the timer
 * is dropped: no clock survives leaving the game.
 *
 * The clock measures one start time; the threshold is the display's answer
 * (`priorityPauseThreshold`), so the same pause can present rose at 2000 ms,
 * emerald at 800 ms, or amber at 2000 ms without a second clock.
 */

interface PriorityPauseClock {
  key: string | null;
  sinceMs: number;
  /** The threshold the current presentation is waiting for. */
  thresholdMs: number;
  lit: boolean;
  timer: ReturnType<typeof setTimeout> | null;
}

const clock: PriorityPauseClock = {
  key: null,
  sinceMs: 0,
  thresholdMs: PRIORITY_PAUSE_MS,
  lit: false,
  timer: null,
};
/** The threshold the display last asked for, per wait key. A batch that moves
 *  priority away and back between two renders restarts the clock from the store
 *  observer while the display's own inputs look unchanged, so the observer must
 *  already know that wait's threshold. */
const requestedThresholds = new Map<string, number>();
const MAX_REMEMBERED_WAITS = 16;
const listeners = new Set<() => void>();
let subscribers = 0;

function notify(): void {
  for (const listener of [...listeners]) listener();
}

function clearTimer(): void {
  if (clock.timer !== null) {
    clearTimeout(clock.timer);
    clock.timer = null;
  }
}

function arm(nowMs: number): void {
  clearTimer();
  // With no reader nothing can be notified, and no timer may survive leaving
  // the game; the start time is kept and the first reader resumes the pause.
  if (subscribers === 0) return;
  const remaining = Math.max(0, clock.sinceMs + clock.thresholdMs - nowMs);
  clock.timer = setTimeout(() => {
    clock.timer = null;
    if (clock.key !== null) {
      clock.lit = true;
      notify();
    }
  }, remaining);
}

/** Light an already-elapsed pause. A throttled or delayed timer (a hidden tab,
 *  a blocked main thread) must not hold a wait that has already run out. */
function lightIfElapsed(nowMs: number): void {
  if (clock.key === null || clock.lit) return;
  if (clock.sinceMs + clock.thresholdMs <= nowMs) {
    clearTimer();
    clock.lit = true;
    notify();
  }
}

/**
 * Point the clock at the seat whose ordinary priority window the table is
 * waiting on, or clear it with `null`. The same key is a no-op except for a
 * threshold correction and a catch-up when the pause has already elapsed, so
 * every observation of every reader agrees on one start time.
 *
 * `thresholdMs` is supplied by the display before its first read; a key
 * change observed from the store starts at the long pause until that read
 * arrives. A threshold change never moves `sinceMs`: switching presentation
 * during the same wait cannot restart the pause into a flash.
 */
function attendPriorityPause(
  key: string | null,
  thresholdMs?: number,
  nowMs = Date.now(),
): void {
  if (key !== null && thresholdMs !== undefined) {
    requestedThresholds.delete(key);
    requestedThresholds.set(key, thresholdMs);
    // Windows are keyed one by one, so only the most recent few matter: a batch
    // that moves away and back revisits a window it has only just left.
    while (requestedThresholds.size > MAX_REMEMBERED_WAITS) {
      const oldest = requestedThresholds.keys().next().value;
      if (oldest === undefined) break;
      requestedThresholds.delete(oldest);
    }
  }
  if (key === clock.key) {
    if (thresholdMs === undefined || thresholdMs === clock.thresholdMs) {
      lightIfElapsed(nowMs);
      return;
    }
    clock.thresholdMs = thresholdMs;
    if (clock.sinceMs + clock.thresholdMs <= nowMs) {
      if (!clock.lit) {
        clearTimer();
        clock.lit = true;
        notify();
      }
      return;
    }
    // The wait now needs longer than the elapsed time. Fade the light back out
    // rather than showing the new tone ahead of its own pause.
    if (clock.lit) {
      clock.lit = false;
      notify();
    }
    arm(nowMs);
    return;
  }
  clearTimer();
  if (key !== null) forgetOtherSessions(key);
  clock.key = key;
  clock.sinceMs = nowMs;
  clock.thresholdMs = thresholdMs
    ?? (key === null ? undefined : requestedThresholds.get(key))
    ?? PRIORITY_PAUSE_MS;
  clock.lit = false;
  if (key !== null) arm(nowMs);
}

/** The remembered thresholds belong to one game session (the key's leading
 *  generation). A replaced game starts a new session, so the old session's
 *  entries can never be read again and are dropped when its first wait begins. */
function forgetOtherSessions(key: string): void {
  const session = `${key.slice(0, key.indexOf(":"))}:`;
  for (const remembered of [...requestedThresholds.keys()]) {
    if (!remembered.startsWith(session)) requestedThresholds.delete(remembered);
  }
}

/** Keep the pause's start time while no surface reads it, but drop its timer.
 *  A StrictMode setup → cleanup → setup therefore resumes the same pause
 *  instead of restarting it, and nothing is left ticking once the game is
 *  gone. */
function suspend(): void {
  clearTimer();
}

function resume(nowMs: number): void {
  if (clock.key === null || clock.lit) return;
  if (clock.sinceMs + clock.thresholdMs <= nowMs) {
    clock.lit = true;
    return;
  }
  arm(nowMs);
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  subscribers += 1;
  if (subscribers === 1) {
    installStoreObserver();
    resume(Date.now());
  }
  return () => {
    listeners.delete(listener);
    subscribers -= 1;
    if (subscribers === 0) suspend();
  };
}

function litForKey(key: string | null): boolean {
  return key !== null && clock.key === key && clock.lit;
}

/**
 * Whether the shared pause has elapsed for the key the display names. The
 * snapshot is false for any other key, so a change of seat cannot show the
 * old seat's lit state for a frame; the store observer starts the new pause
 * outside rendering and this hook only reads it.
 */
export function usePriorityPause(
  key: string | null,
  thresholdMs: number | null,
): boolean {
  const snapshot = useCallback(() => litForKey(key), [key]);
  const lit = useSyncExternalStore(subscribe, snapshot, () => false);
  // The display names the threshold; this corrects the long pause the store
  // observer started with, without moving the pause's start time.
  useEffect(() => {
    if (key !== null && thresholdMs !== null) {
      attendPriorityPause(key, thresholdMs);
    }
  }, [key, thresholdMs]);
  return lit;
}

/**
 * The clock key for one wait: the session that owns it (generation and rewind
 * count) and the priority window. When the engine publishes its window identity
 * (`derived.priority_window_identity`, including 0) that identity alone names
 * the window: the client never second-guesses it from the board. Only a frame
 * that omits it (an older server) falls back to the state-field `windowKey`
 * (turn, step occurrence, seat, lands played and stack identity). Updates inside
 * one window (a new snapshot object, a hand reorder, a preference write) keep the
 * key and so the elapsed pause. Shared by the rendered display and the store
 * observer so the two cannot name the pause differently.
 */
export function priorityPauseClockKey(
  prioritySeat: number | null,
  sessionGeneration: number,
  gameState: GameState | null,
  rewindCount = 0,
): string | null {
  if (prioritySeat === null || gameState === null) return null;
  const session = `${sessionGeneration}.${rewindCount}:priority`;
  const identity = windowIdentity(gameState);
  return identity === ""
    ? `${session}:board:${windowKey(gameState, prioritySeat)}`
    : `${session}:engine:${identity}`;
}

/** The pause the authoritative store names right now. */
function currentPauseKey(): string | null {
  const { waitingFor, gameState, gameSessionGeneration, rewindCount } = useGameStore.getState();
  return priorityPauseClockKey(priorityWaitSeat(waitingFor), gameSessionGeneration, gameState, rewindCount);
}

/**
 * Observe every authoritative store transition that can change the wait,
 * outside React rendering, so a batch cannot hide an interruption. Installed
 * once, on the first reader, and kept for the page: with no reader the timer
 * stays dropped, but the start time still tracks the wait, so the next surface
 * to mount reads it.
 */
let observingStores = false;

function installStoreObserver(): void {
  if (observingStores) return;
  observingStores = true;
  const sync = (): void => attendPriorityPause(currentPauseKey());
  useGameStore.subscribe(sync);
  sync();
}

/**
 * Timers are throttled while a tab is hidden, so a pause can elapse without
 * its callback running. Re-observing the clock on the browser's visibility
 * turn lights it immediately instead of waiting for the delayed timer.
 */
if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", () => {
    attendPriorityPause(currentPauseKey());
  });
}

/** Whether a pause timer is armed. A surface that leaves the game drops it;
 *  tests read this to prove no timer survives. */
export function priorityPauseTimerArmed(): boolean {
  return clock.timer !== null;
}

/** How many waits' thresholds are remembered; tests read this to prove a
 *  replaced game does not keep the old session's. */
export function priorityPauseRememberedWaits(): number {
  return requestedThresholds.size;
}

/** Drop the clock and its timer. A surface that leaves the game drops the
 *  timer through `suspend`; tests use this to start from a clean pause. */
export function resetPriorityPauseClock(): void {
  clearTimer();
  clock.key = null;
  clock.sinceMs = 0;
  clock.thresholdMs = PRIORITY_PAUSE_MS;
  clock.lit = false;
  requestedThresholds.clear();
}
