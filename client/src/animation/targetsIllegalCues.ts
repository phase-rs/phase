import type { ObjectId } from "../adapter/types.ts";
import { reportBoundaryError } from "../services/telemetryEvents.ts";

/** Life of an "all targets illegal" notice in ms: reading time for the
 *  reduced-motion label, the same at every pace above 0. */
export const TARGETS_ILLEGAL_NOTICE_MS = 1200;
/** Life of a held stack card at pace 1. */
export const TARGETS_ILLEGAL_HOLD_MS = 450;

export interface TargetsIllegalRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export type TargetsIllegalCue =
  | { key: string; objectId: ObjectId; mode: "slot" }
  | { key: string; objectId: ObjectId; mode: "notice"; rect: TargetsIllegalRect };

export interface TargetsIllegalHold {
  readonly key: string;
  readonly objectId: ObjectId;
  /** Keeps the hold open past its timer until every returned release runs. */
  keepOpen(): () => void;
  whenEnded(callback: (how: "left" | "cancelled") => void): () => void;
  cancel(): void;
}

type HoldEnd = "left" | "cancelled";

interface HoldRecord {
  readonly key: string;
  readonly objectId: ObjectId;
  readonly cue: TargetsIllegalCue;
  readonly callbacks: Set<(how: HoldEnd) => void>;
  readonly signal: AbortSignal | undefined;
  onAbort: () => void;
  handle: TargetsIllegalHold | null;
  endAt: number;
  timer: ReturnType<typeof setTimeout> | undefined;
  gates: number;
  ended: boolean;
  endedHow: HoldEnd | undefined;
}

const EMPTY_CUES: readonly TargetsIllegalCue[] = [];
const listeners = new Set<() => void>();
const clearListeners = new Set<() => void>();
const cues = new Map<string, TargetsIllegalCue>();
/** Releases a shown cue's listeners and timeout, without touching the snapshot. */
const releases = new Map<string, () => void>();
/** Live holds. Each owns a unique slot cue and ends exactly once. */
const holds = new Map<string, HoldRecord>();
let snapshot: readonly TargetsIllegalCue[] = EMPTY_CUES;
let watchedDocument: Document | null = null;
let noticeSeed = 0;
let holdSeed = 0;
let clearCount = 0;
let announcementCuts = 0;

function publish(): void {
  snapshot = cues.size === 0 ? EMPTY_CUES : Array.from(cues.values());
  for (const listener of [...listeners]) listener();
}

function documentHidden(): boolean {
  return typeof document !== "undefined"
    && (document.visibilityState === "hidden" || document.hidden === true);
}

function safeCall(callback: (how: HoldEnd) => void, how: HoldEnd): void {
  try {
    callback(how);
  } catch (error) {
    // A throwing callback must not stop the others or leave the cue in place.
    // Report it the way neighbouring animation code reports an unexpected
    // error (DiceRollOverlay.componentDidCatch).
    reportBoundaryError(error);
  }
}

/** Ends every live hold, without touching the snapshot (test reset only). */
function disposeHold(record: HoldRecord): void {
  if (record.ended) return;
  record.ended = true;
  record.endedHow = "cancelled";
  if (record.timer !== undefined) {
    clearTimeout(record.timer);
    record.timer = undefined;
  }
  record.signal?.removeEventListener("abort", record.onAbort);
  holds.delete(record.key);
  const callbacks = [...record.callbacks];
  record.callbacks.clear();
  for (const callback of callbacks) safeCall(callback, "cancelled");
}

function endHold(record: HoldRecord, how: HoldEnd): void {
  if (record.ended) return;
  record.ended = true;
  record.endedHow = how;
  if (record.timer !== undefined) {
    clearTimeout(record.timer);
    record.timer = undefined;
  }
  record.signal?.removeEventListener("abort", record.onAbort);
  holds.delete(record.key);
  // Callbacks run before the cue goes, in this same turn: a flight started in
  // one and the held card's removal land in the same paint.
  const callbacks = [...record.callbacks];
  record.callbacks.clear();
  for (const callback of callbacks) safeCall(callback, how);
  if (cues.get(record.key) === record.cue) {
    cues.delete(record.key);
    publish();
  }
}

/** Rises on every clear, so a report still waiting to be shown can tell that
 *  an undo, a new game or a lost connection has overtaken it. */
export function targetsIllegalClearCount(): number {
  return clearCount;
}

export function clearTargetsIllegalCues(): void {
  clearCount += 1;
  if (cues.size || releases.size || holds.size) {
    for (const hold of [...holds.values()]) endHold(hold, "cancelled");
    for (const release of releases.values()) release();
    releases.clear();
    const hadCues = cues.size > 0;
    cues.clear();
    if (hadCues) publish();
  }
  for (const listener of clearListeners) listener();
}

/** Rises when a lost connection or an undo overtakes the game: a failure that
 *  arrived before it is no longer announced. A skip or a hidden tab doesn't
 *  count, since the failure still happened and hasn't been said yet. */
export function targetsIllegalAnnouncementCuts(): number {
  return announcementCuts;
}

/** Clears every cue and keeps failures still waiting for their commit unspoken. */
export function cutTargetsIllegalAnnouncements(): void {
  announcementCuts += 1;
  clearTargetsIllegalCues();
}

function onVisibilityChange(): void {
  if (documentHidden()) clearTargetsIllegalCues();
}

function watchDocument(): void {
  if (watchedDocument || typeof document === "undefined") return;
  watchedDocument = document;
  watchedDocument.addEventListener("visibilitychange", onVisibilityChange);
}

function displayCue(
  cue: TargetsIllegalCue,
  signal: AbortSignal | undefined,
  lifetimeMs: number | undefined,
): () => void {
  if (signal?.aborted || documentHidden()) return () => {};
  watchDocument();

  // A key is the cue's identity: a later cue under the same key replaces the
  // earlier one and releases its resources.
  const previous = releases.get(cue.key);
  if (previous) {
    releases.delete(cue.key);
    previous();
  }

  let settled = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const onAbort = () => remove();
  const release = () => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    signal?.removeEventListener("abort", onAbort);
  };
  function remove(): void {
    if (settled) return;
    settled = true;
    if (releases.get(cue.key) === release) releases.delete(cue.key);
    release();
    if (cues.get(cue.key) === cue) {
      cues.delete(cue.key);
      publish();
    }
  }

  cues.set(cue.key, cue);
  releases.set(cue.key, release);
  signal?.addEventListener("abort", onAbort, { once: true });
  if (lifetimeMs !== undefined) {
    timer = setTimeout(remove, lifetimeMs);
  }
  publish();
  return remove;
}

/** Shows a slot or notice cue. The returned remover is idempotent. */
export function showTargetsIllegalCue(
  cue: TargetsIllegalCue,
  signal?: AbortSignal,
): () => void {
  return displayCue(cue, signal, undefined);
}

/** Shows a notice centred on `rect` for `TARGETS_ILLEGAL_NOTICE_MS` at any
 *  pace above 0 (it is reading time, not motion). */
export function showTargetsIllegalNotice(
  objectId: ObjectId,
  rect: TargetsIllegalRect,
  pace: number,
  signal?: AbortSignal,
): () => void {
  if (!(pace > 0)) return () => {};
  const cue: TargetsIllegalCue = {
    key: `targets-illegal-notice-${++noticeSeed}`,
    objectId,
    mode: "notice",
    rect,
  };
  return displayCue(cue, signal, TARGETS_ILLEGAL_NOTICE_MS);
}

/**
 * Keeps an object's slot cue live for `TARGETS_ILLEGAL_HOLD_MS * pace` from
 * now, holding its stack card as a picture after the board moves on. Returns
 * null (showing nothing) at pace 0, when already aborted, or while hidden.
 */
export function holdTargetsIllegal(
  objectId: ObjectId,
  pace: number,
  signal?: AbortSignal,
): TargetsIllegalHold | null {
  if (!(pace > 0) || signal?.aborted || documentHidden()) return null;
  watchDocument();
  const key = `targets-illegal-hold-${++holdSeed}`;
  const cue: TargetsIllegalCue = { key, objectId, mode: "slot" };
  const record: HoldRecord = {
    key,
    objectId,
    cue,
    callbacks: new Set(),
    signal,
    onAbort: () => {},
    handle: null,
    endAt: performance.now() + TARGETS_ILLEGAL_HOLD_MS * pace,
    timer: undefined,
    gates: 0,
    ended: false,
    endedHow: undefined,
  };
  record.onAbort = () => endHold(record, "cancelled");
  const scheduleTimer = () => {
    if (record.ended || record.gates > 0) return;
    const remaining = record.endAt - performance.now();
    if (remaining <= 0) {
      endHold(record, "left");
      return;
    }
    if (record.timer !== undefined) clearTimeout(record.timer);
    record.timer = setTimeout(() => {
      record.timer = undefined;
      if (record.gates === 0) endHold(record, "left");
    }, remaining);
  };
  const handle: TargetsIllegalHold = {
    key,
    objectId,
    keepOpen() {
      if (record.ended) return () => {};
      record.gates += 1;
      let released = false;
      return () => {
        if (released || record.ended) return;
        released = true;
        record.gates -= 1;
        if (record.gates === 0) scheduleTimer();
      };
    },
    whenEnded(callback) {
      if (record.ended) {
        safeCall(callback, record.endedHow ?? "left");
        return () => {};
      }
      record.callbacks.add(callback);
      return () => {
        record.callbacks.delete(callback);
      };
    },
    cancel() {
      endHold(record, "cancelled");
    },
  };
  record.handle = handle;
  holds.set(key, record);
  cues.set(key, cue);
  signal?.addEventListener("abort", record.onAbort, { once: true });
  scheduleTimer();
  publish();
  return handle;
}

/** The newest still-live hold for `objectId`, if any. */
export function targetsIllegalHoldFor(objectId: ObjectId): TargetsIllegalHold | undefined {
  let newest: HoldRecord | undefined;
  for (const record of holds.values()) {
    if (record.objectId === objectId && !record.ended) newest = record;
  }
  return newest?.handle ?? undefined;
}

/** Ends every live hold now, as "left". */
export function endTargetsIllegalHolds(): void {
  for (const record of [...holds.values()]) endHold(record, "left");
}

/** Ends every live hold now, as "cancelled": a flight already waiting for it is
 *  dropped, not flown. Unlike a clear, a spoken failure stays. */
export function cancelTargetsIllegalHolds(): void {
  for (const record of [...holds.values()]) endHold(record, "cancelled");
}

export function subscribeTargetsIllegalCues(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Cancellation outlives the visual cue, so subscribe independently of its snapshot. */
export function subscribeTargetsIllegalClears(listener: () => void): () => void {
  clearListeners.add(listener);
  watchDocument();
  return () => {
    clearListeners.delete(listener);
  };
}

export function getTargetsIllegalCuesSnapshot(): readonly TargetsIllegalCue[] {
  return snapshot;
}

/** Test-only: ends every live hold (running its release callbacks), then clears
 *  every cue, pending notice and visibility listener. */
export function resetTargetsIllegalCues(): void {
  for (const record of [...holds.values()]) disposeHold(record);
  holds.clear();
  clearTargetsIllegalCues();
  if (watchedDocument) {
    watchedDocument.removeEventListener("visibilitychange", onVisibilityChange);
    watchedDocument = null;
  }
  noticeSeed = 0;
  holdSeed = 0;
}
