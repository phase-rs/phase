/** Draw-approach pacing shared by the WebGL and Classic draw flights.
 *
 *  The flight progresses at its nominal rate until `APPROACH_SLOW_FROM` of the
 *  leg. While the engine commit is pending it then decelerates toward
 *  `APPROACH_CAP`, never reaching it: a late commit stretches the last part of
 *  the travel rather than parking the card at the provisional slot. Once the
 *  commit arrives the rate catches up so the leg reaches 1 and the card lands
 *  on its own node. Pure: no DOM, no clock. */

export interface DrawApproachState {
  /** Progress along the leg, 0..1. */
  progress: number;
  /** Progress per durationMs; 1 is the nominal pace. */
  rate: number;
  /** Time spent finishing a committed approach (progress past `APPROACH_SLOW_FROM`), ms. */
  finishedMs?: number;
}

export const APPROACH_SLOW_FROM = 0.8;
export const APPROACH_CAP = 0.9995;
/** A committed approach finishes in about this long: the hand fan opens around the card in that time. */
export const FINISH_MS = 260;
const FINISH_MIN_REMAINING_MS = 40;
/** One frame never advances the approach by more than this: after a main-thread stall the card resumes
 *  where it was instead of jumping ahead. */
const MAX_STEP_MS = 34;
/** A committed approach this close to the end lands: the curve's own ease makes the last 0.3% sub-pixel. */
const COMMIT_SNAP = 0.003;
export const RATE_LAG_MS = 60;
/** How long a draw's target glides from the provisional slot to its own node. */
export const DRAW_RETARGET_MS = 100;

export const INITIAL_DRAW_APPROACH: Readonly<DrawApproachState> = { progress: 0, rate: 1 };

const ESTIMATE_ALPHA = 0.5;
const ESTIMATE_HEADROOM = 1.1;
const ESTIMATE_MAX_FACTOR = 2.4;
/** Launch-to-release span expected before any draw has been seen: measured on a
 *  production build (commit about 660 ms after launch, fan settled by about 900 ms). */
const DEFAULT_EXPECTED_RELEASE_MS = 850;

let expectedReleaseMs: number | null = DEFAULT_EXPECTED_RELEASE_MS;

/** Records an observed launch-to-release span (unpaced ms) so the next draw
 *  flight can stay in motion until its own release. */
export function recordDrawRelease(flightStartToReleaseMs: number): void {
  if (!Number.isFinite(flightStartToReleaseMs) || flightStartToReleaseMs <= 0) return;
  expectedReleaseMs = expectedReleaseMs === null
    ? flightStartToReleaseMs
    : expectedReleaseMs + (flightStartToReleaseMs - expectedReleaseMs) * ESTIMATE_ALPHA;
}

/** The flight duration for a draw, stretched from the learned release lag,
 *  bounded to [nominalMs, 2.4 * nominalMs]. */
export function drawFlightDurationMs(nominalMs: number): number {
  if (expectedReleaseMs === null) return nominalMs;
  return Math.min(Math.max(expectedReleaseMs * ESTIMATE_HEADROOM, nominalMs), nominalMs * ESTIMATE_MAX_FACTOR);
}

/** Forgets the expectation, prior included, so flights use their nominal duration (tests). */
export function resetDrawApproachEstimate(): void {
  expectedReleaseMs = null;
}

export function stepDrawApproach(
  state: DrawApproachState,
  dtMs: number,
  durationMs: number,
  committed: boolean,
): DrawApproachState {
  const { progress, rate } = state;
  if (!(durationMs > 0)) return { progress: 1, rate: 0 };
  if (progress >= 1) return { progress: 1, rate, finishedMs: state.finishedMs };
  const dt = Math.min(Math.max(0, dtMs), MAX_STEP_MS);
  const finishing = committed && progress >= APPROACH_SLOW_FROM;
  const finishedMs = (state.finishedMs ?? 0) + (finishing ? dt : 0);
  let target: number;
  let slowing = false;
  if (progress < APPROACH_SLOW_FROM) {
    target = 1;
  } else if (!committed) {
    target = Math.max(0, (APPROACH_CAP - progress) / (APPROACH_CAP - APPROACH_SLOW_FROM));
    slowing = true;
  } else {
    // A linear slowdown that ends exactly when the finish budget does: the speed keeps falling to zero
    // as the card lands, and nothing speeds up to catch a late commit.
    const remainingMs = Math.max(FINISH_MIN_REMAINING_MS, FINISH_MS - (state.finishedMs ?? 0));
    target = (2 * (1 - progress)) / (remainingMs / durationMs);
  }
  let nextRate = rate + (target - rate) * Math.min(1, dt / RATE_LAG_MS);
  // The rate lag would carry the decelerating draw past the cap. Advancing the
  // decelerating leg at its lower target rate keeps the approach a geometric
  // convergence below APPROACH_CAP, so its speed only decreases and it never
  // parks, while the stored rate stays continuous.
  const progressRate = slowing && nextRate > target ? target : nextRate;
  let nextProgress = progress + (progressRate * dt) / durationMs;
  if (!committed) {
    nextProgress = Math.min(nextProgress, APPROACH_CAP - Number.EPSILON);
  } else if (nextProgress > 1 - COMMIT_SNAP) {
    nextProgress = 1;
  }
  nextProgress = Math.min(Math.max(nextProgress, 0), 1);
  return { progress: nextProgress, rate: nextRate, finishedMs };
}
