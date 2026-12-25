import type { ObjectId } from "../adapter/types.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { trackFlight } from "./presentationTail.ts";

/** The ring and chip's life at animation speed 1, in ms. */
export const REGENERATION_RING_MS = 850;
/** The tapped card's 220 ms turn at animation speed 1 and effects pacing 1, in ms. */
export const REGENERATION_TURN_MS = 220;
/** Visible gap between the card's edge and the ring stroke, in px. */
export const REGENERATION_RING_GAP_PX = 7;
/** Ring stroke width, in px. */
export const REGENERATION_RING_STROKE_PX = 6;

/** One object's regeneration during a batch. */
export interface RegenerationRingStart {
  readonly objectId: ObjectId;
  /** The permanent was already tapped before the batch: its card does not turn. */
  readonly tappedBefore: boolean;
}

/** A ring whose delay has elapsed and is now painted by the overlay. */
export interface RegenerationRingCue {
  readonly key: string;
  readonly objectId: ObjectId;
  readonly startedAt: number;
  readonly durationMs: number;
}

interface RingRecord {
  readonly key: string;
  readonly objectId: ObjectId;
  readonly durationMs: number;
  cue: RegenerationRingCue | undefined;
  timer: ReturnType<typeof setTimeout> | undefined;
  ended: boolean;
  readonly finish: () => void;
}

const records = new Map<ObjectId, RingRecord>();
const listeners = new Set<() => void>();
const EMPTY: readonly RegenerationRingCue[] = [];
let snapshot: readonly RegenerationRingCue[] = EMPTY;
let cueSeed = 0;

function publish(): void {
  const active: RegenerationRingCue[] = [];
  for (const record of records.values()) if (record.cue) active.push(record.cue);
  snapshot = active.length === 0 ? EMPTY : active;
  for (const listener of [...listeners]) listener();
}

function remove(record: RingRecord): void {
  if (record.ended) return;
  record.ended = true;
  if (record.timer !== undefined) {
    clearTimeout(record.timer);
    record.timer = undefined;
  }
  if (records.get(record.objectId) === record) records.delete(record.objectId);
  record.finish();
  if (record.cue) publish();
}

function begin(record: RingRecord): void {
  if (record.ended) return;
  // A cue is offered only after its turn delay. A tab that became hidden while
  // waiting must not show a cue on return; cancellation already owns that.
  if (typeof document !== "undefined" && document.hidden === true) {
    remove(record);
    return;
  }
  const startedAt = performance.now();
  record.cue = { key: record.key, objectId: record.objectId, startedAt, durationMs: record.durationMs };
  record.timer = setTimeout(() => remove(record), record.durationMs);
  publish();
}

/**
 * Starts one ring per regenerated object after its batch's board commits.
 * The cue is tracked in `presentationTail`: an undo, a new game, a skipped
 * presentation or a hidden tab cancels it with the rest of that board's tail.
 * A card that was untapped before the batch starts after its tap turn, timed
 * like PermanentCard's (animation speed times effects pacing); one already
 * tapped, one that does not turn (reduced motion, effects pacing 0) starts at
 * once. Speed 0 and hidden tabs show nothing.
 * Returns synchronously; nothing in dispatch waits for the effect.
 */
export function startRegenerationRings(starts: readonly RegenerationRingStart[], snapshotSeq: number): void {
  if (starts.length === 0 || (typeof document !== "undefined" && document.hidden === true)) return;
  const preferences = usePreferencesStore.getState();
  const speed = preferences.animationSpeedMultiplier;
  if (!(speed > 0)) return;
  const turnPace = speed * preferences.pacingMultipliers.effects;
  // PermanentCard turns a tap only when it is not reduced motion and the
  // effects pace is positive; otherwise the card is already at rest.
  const turns = turnPace > 0
    && !(typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true);
  const durationMs = REGENERATION_RING_MS * speed;
  for (const start of starts) {
    const delayMs = start.tappedBefore || !turns ? 0 : REGENERATION_TURN_MS * turnPace;
    const prior = records.get(start.objectId);
    if (prior) remove(prior);
    let record!: RingRecord;
    const finish = trackFlight(snapshotSeq, () => remove(record));
    record = {
      key: `regeneration-${++cueSeed}`,
      objectId: start.objectId,
      durationMs,
      cue: undefined,
      timer: undefined,
      ended: false,
      finish,
    };
    records.set(start.objectId, record);
    if (delayMs > 0) record.timer = setTimeout(() => begin(record), delayMs);
    else begin(record);
  }
}

export function subscribeRegenerationRings(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getRegenerationRingsSnapshot(): readonly RegenerationRingCue[] {
  return snapshot;
}

/** Test-only: cancels every live/pending cue and clears the registry. */
export function resetRegenerationRings(): void {
  for (const record of [...records.values()]) remove(record);
  records.clear();
  snapshot = EMPTY;
  cueSeed = 0;
  for (const listener of [...listeners]) listener();
}
