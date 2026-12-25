import type { ObjectId } from "../adapter/types.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { trackFlight } from "./presentationTail.ts";

/** The ring and chip's life at animation speed 1, in ms. */
export const REGENERATION_RING_MS = 850;
/** Visible gap between the card's edge and the ring stroke, in px. */
export const REGENERATION_RING_GAP_PX = 7;
/** Ring stroke width, in px. */
export const REGENERATION_RING_STROKE_PX = 6;

/** A ring the overlay is painting. */
export interface RegenerationRingCue {
  readonly key: string;
  readonly objectId: ObjectId;
  readonly startedAt: number;
  readonly durationMs: number;
}

interface RingRecord {
  readonly cue: RegenerationRingCue;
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
  for (const record of records.values()) active.push(record.cue);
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
  if (records.get(record.cue.objectId) === record) records.delete(record.cue.objectId);
  record.finish();
  publish();
}

/**
 * Starts one ring per regenerated object after its batch's board commits. The
 * ring is measured on the card every frame, so it rides the card's tap turn.
 * The cue is tracked in `presentationTail`: an undo, a new game, a skipped
 * presentation or a hidden tab cancels it with the rest of that board's tail.
 * Speed 0 and hidden tabs show nothing.
 * Returns synchronously; nothing in dispatch waits for the effect.
 */
export function startRegenerationRings(objectIds: readonly ObjectId[], snapshotSeq: number): void {
  if (objectIds.length === 0 || (typeof document !== "undefined" && document.hidden === true)) return;
  const speed = usePreferencesStore.getState().animationSpeedMultiplier;
  if (!(speed > 0)) return;
  const durationMs = REGENERATION_RING_MS * speed;
  for (const objectId of objectIds) {
    const prior = records.get(objectId);
    if (prior) remove(prior);
    const key = `regeneration-${++cueSeed}`;
    let record!: RingRecord;
    const finish = trackFlight(snapshotSeq, () => remove(record));
    record = {
      cue: { key, objectId, startedAt: performance.now(), durationMs },
      timer: undefined,
      ended: false,
      finish,
    };
    records.set(objectId, record);
    record.timer = setTimeout(() => remove(record), durationMs);
  }
  publish();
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
