/** Display-only attack-lunge properties, banded by the attacker's power. */
export interface AttackLungeBand {
  /** Highest power in this band, inclusive. The last band is open-ended. */
  maxPower: number | null;
  /** Full lunge duration at speed multiplier 1, in milliseconds. */
  durationMs: number;
  /** Wind-up distance as a fraction of the slide magnitude. */
  windUp: number;
  /** Thrust distance past the resting slide, as a fraction of its magnitude. */
  thrust: number;
  /** Scale at the bottom of the wind-up. */
  windUpScale: number;
  /** Peak scale at the thrust. */
  peakScale: number;
  /** Fraction of the duration spent holding the wind-up; 0 has no hang. */
  hang: number;
}

/**
 * The single numeric authority for the committed-attacker lunge. Tests and
 * later animation phases read these values instead of restating them.
 * A `null` power (or a missing one) reads as the 2–3 band.
 */
export const ATTACK_LUNGE_BANDS: readonly AttackLungeBand[] = [
  { maxPower: 1, durationMs: 420, windUp: 0.21, thrust: 1.5, windUpScale: 0.985, peakScale: 1.05, hang: 0 },
  // The approved drawing: 10 px back at 0.97, 52 px out at 1.09, over 520 ms.
  { maxPower: 3, durationMs: 520, windUp: 1 / 3, thrust: 52 / 30, windUpScale: 0.97, peakScale: 1.09, hang: 0 },
  { maxPower: 7, durationMs: 700, windUp: 0.45, thrust: 1.9, windUpScale: 0.962, peakScale: 1.11, hang: 0.25 },
  { maxPower: null, durationMs: 840, windUp: 0.53, thrust: 2.05, windUpScale: 0.955, peakScale: 1.135, hang: 0.3 },
];

/** Fractions of the drawn lunge at which the wind-up and the thrust are reached. */
const WIND_UP_AT = 0.25;
const THRUST_AT = 0.6;
/** The drawn lunge's one easing, over the whole run: cubic-bezier(.3, .7, .3, 1). */
const EASE = { x1: 0.3, y1: 0.7, x2: 0.3, y2: 1 };
/** Frames the eased run is sampled into. */
const SAMPLES = 30;

function bezier(a: number, b: number, s: number): number {
  return 3 * a * s * (1 - s) ** 2 + 3 * b * s * s * (1 - s) + s ** 3;
}

/** The curve parameter at which `bezier(a, b, ·)` reaches `target`. */
function parameterAt(a: number, b: number, target: number): number {
  let low = 0;
  let high = 1;
  for (let step = 0; step < 40; step += 1) {
    const mid = (low + high) / 2;
    if (bezier(a, b, mid) < target) low = mid;
    else high = mid;
  }
  return (low + high) / 2;
}

/** The eased progress at time fraction `t`. */
export function lungeEase(t: number): number {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  return bezier(EASE.y1, EASE.y2, parameterAt(EASE.x1, EASE.x2, t));
}

/** The time fraction at which the eased progress reaches `progress`. */
function timeAt(progress: number): number {
  return bezier(EASE.x1, EASE.x2, parameterAt(EASE.y1, EASE.y2, progress));
}

/**
 * A lunge without a hang, sampled so that linear playback between the frames
 * follows the drawn curve: straight segments through rest, wind-up, thrust and
 * rest, all under one easing.
 */
export function sampleLunge(
  y: readonly [number, number, number, number],
  scale: readonly [number, number, number, number],
): { yKeyframes: number[]; scaleKeyframes: number[]; times: number[] } {
  const stops = [0, WIND_UP_AT, THRUST_AT, 1];
  const along = (values: readonly number[], p: number) => {
    const next = Math.max(1, stops.findIndex((stop) => stop >= p));
    const part = (p - stops[next - 1]) / (stops[next] - stops[next - 1]);
    return values[next - 1] + (values[next] - values[next - 1]) * part;
  };
  // Even frames, plus one exactly on each corner so no extreme is stepped over.
  const frames = [
    ...Array.from({ length: SAMPLES + 1 }, (_, index) => {
      const t = index / SAMPLES;
      return { t, p: lungeEase(t) };
    }),
    { t: timeAt(WIND_UP_AT), p: WIND_UP_AT },
    { t: timeAt(THRUST_AT), p: THRUST_AT },
  ].sort((a, b) => a.t - b.t);
  const times = frames.map((frame) => frame.t);
  const progress = frames.map((frame) => frame.p);
  return {
    yKeyframes: progress.map((p) => along(y, p)),
    scaleKeyframes: progress.map((p) => along(scale, p)),
    times,
  };
}

/** The band for `power`; `null`/missing reads as the 2–3 band. */
export function attackLungeBand(power: number | null | undefined): AttackLungeBand {
  const value = power ?? 2;
  // The last band is open-ended, so this always finds a match.
  return (
    ATTACK_LUNGE_BANDS.find(
      (band) => band.maxPower === null || value <= band.maxPower,
    ) ?? ATTACK_LUNGE_BANDS[ATTACK_LUNGE_BANDS.length - 1]
  );
}
