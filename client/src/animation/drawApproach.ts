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
}

export const APPROACH_SLOW_FROM = 0.8;
export const APPROACH_CAP = 0.9995;
export const CATCH_MS = 100;
export const RATE_LAG_MS = 60;
/** How long a draw's target glides from the provisional slot to its own node. */
export const DRAW_RETARGET_MS = 100;

export const INITIAL_DRAW_APPROACH: Readonly<DrawApproachState> = { progress: 0, rate: 1 };

export function stepDrawApproach(
  state: DrawApproachState,
  dtMs: number,
  durationMs: number,
  committed: boolean,
): DrawApproachState {
  const { progress, rate } = state;
  if (!(durationMs > 0)) return { progress: 1, rate: 0 };
  if (progress >= 1) return { progress: 1, rate };
  const dt = Math.max(0, dtMs);
  let target: number;
  let slowing = false;
  if (progress < APPROACH_SLOW_FROM) {
    target = 1;
  } else if (!committed) {
    target = Math.max(0, (APPROACH_CAP - progress) / (APPROACH_CAP - APPROACH_SLOW_FROM));
    slowing = true;
  } else {
    target = Math.max(rate, (1 - progress) / (CATCH_MS / durationMs));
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
  } else if (nextProgress > 1 - 0.0005) {
    nextProgress = 1;
  }
  nextProgress = Math.min(Math.max(nextProgress, 0), 1);
  return { progress: nextProgress, rate: nextRate };
}
