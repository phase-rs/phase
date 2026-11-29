/** One movement's place in the step's batch of movements, and the step that
 *  bounds how far apart they may leave. */
export interface BatchTiming {
  /** This movement's place in its step's batch, from 0. */
  index: number;
  /** How many movements the step's batch holds in all. */
  size: number;
  /** The owning step's scaled duration, which the stagger compresses to fit. */
  stepMs: number;
  /** How far into its step this movement was presented, when later than the
   *  step's start: a fallback that first waited for something else. Its
   *  schedule still counts from the step's start. */
  elapsedMs?: number;
}

/** The gap between consecutive movements of one batch: the base stagger at
 *  this presentation scale, compressed so the last still leaves inside the
 *  step's first half. A batch of one leaves at once. */
export function batchGapMs(
  baseStaggerMs: number,
  { size, stepMs }: Pick<BatchTiming, "size" | "stepMs">,
  timeScale: number,
): number {
  if (size <= 1) return 0;
  return Math.max(0, Math.min(baseStaggerMs * timeScale, stepMs / 2 / (size - 1)));
}

/** When a movement leaves after its step starts, at `timeScale`. One batch's
 *  movements are the only thing that staggers them, so this is the single
 *  authority for their delays, whichever presenter shows them. */
export function batchDelayMs(
  baseStaggerMs: number,
  timing: BatchTiming,
  timeScale: number,
): number {
  return Math.max(0, timing.index) * batchGapMs(baseStaggerMs, timing, timeScale);
}
