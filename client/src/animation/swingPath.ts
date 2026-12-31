/**
 * The attack swing's motion: one continuous path from the card's home to its
 * target and back, with a raise along the way. The shapes are the approved
 * mock-up's cubic Hermite keys, so position and velocity stay continuous
 * through every key; only the pitch turns at contact, where the lunge becomes
 * the return. Times are base milliseconds — presentation pace is the caller's
 * by scaling `t`.
 */

/** A cubic Hermite key: time fraction, value, and slope at the key. */
type HermiteKey = readonly [time: number, value: number, slope: number];

/** The parts of a strike band this motion reads; `combatStrike` owns them. */
export interface SwingShape {
  /** Milliseconds from the start of the swing to contact. */
  flightMs: number;
  /** Milliseconds from contact back to rest. */
  returnMs: number;
  /** Depth of the raise: 0.4 for the lightest strike, 1 for the heaviest. */
  arc: number;
  /** Whether to creep through the heavy wind-up before lunging. */
  heavy: boolean;
}

export interface SwingPose {
  /** Fraction of the line to the target: negative in the wind-up, 1 at contact. */
  s: number;
  /** Raise, already weakened by the band's arc: 0..arc. */
  lift: number;
  /** Degrees about the axis across travel; the leading edge dips. */
  pitch: number;
  /** Sideways lean in degrees while raised; it rocks the other way coming home. */
  roll: number;
  /** Contact squash: the card presses down and spreads briefly. */
  squash: number;
}

/** How far the raised card bows to one side of the line, in pixels at full arc. */
export const SWING_BOW_PX = 26;

/** Degrees of lean at a full raise on the way out. */
const LEAN_DEG = 7;

/** How long the contact squash lasts after impact, in base milliseconds. */
export const SWING_SQUASH_MS = 150;

/** The quick strike: a shallow wind-up, then a lunge that bites at contact. */
const STRIKE_QUICK: readonly HermiteKey[] = [
  [0, 0, 0],
  [0.34, -0.08, 0],
  [0.66, 0.2, 2],
  [1, 1, 3.2],
];

/** The heavy strike: a deeper wind-up that creeps forward before the bite. */
const STRIKE_HEAVY: readonly HermiteKey[] = [
  [0, 0, 0],
  [0.26, -0.12, 0],
  [0.62, -0.07, 0.5],
  [0.78, 0.12, 2.6],
  [1, 1, 5],
];

/** The return: a long, soft settle from contact back to rest. */
const RETURN: readonly HermiteKey[] = [
  [0, 1, -1.6],
  [0.12, 0.89, -0.5],
  [0.46, 0.34, -1.55],
  [0.8, 0.035, -0.28],
  [1, 0, 0],
];

/** The raise on the way out: up quickly, then settling to a low carry. */
const LIFT_OUT: readonly HermiteKey[] = [
  [0, 0, 0],
  [0.36, 0.62, 2],
  [0.68, 1, 0],
  [1, 0.08, -4],
];

/** The raise on the way back: it keeps its carry, then sets down. */
const LIFT_BACK: readonly HermiteKey[] = [
  [0, 0.08, 1.5],
  [0.32, 0.46, 0],
  [1, 0, 0],
];

/** The Hermite value at `t`, in the keys' time units. */
function curve(keys: readonly HermiteKey[], t: number): number {
  if (t <= keys[0][0]) return keys[0][1];
  for (let index = 1; index < keys.length; index += 1) {
    const [t1, v1, m1] = keys[index];
    if (t > t1) continue;
    const [t0, v0, m0] = keys[index - 1];
    const h = t1 - t0;
    const s = (t - t0) / h;
    const s2 = s * s;
    const s3 = s2 * s;
    return (
      v0 * (2 * s3 - 3 * s2 + 1) +
      m0 * h * (s3 - 2 * s2 + s) +
      v1 * (-2 * s3 + 3 * s2) +
      m1 * h * (s3 - s2)
    );
  }
  return keys[keys.length - 1][1];
}

/** The Hermite value's derivative at `t`, in value units per time unit. */
function curveSlope(keys: readonly HermiteKey[], t: number): number {
  if (t < keys[0][0] || t >= keys[keys.length - 1][0]) return 0;
  for (let index = 1; index < keys.length; index += 1) {
    if (t > keys[index][0]) continue;
    const [t0, v0, m0] = keys[index - 1];
    const [t1, v1, m1] = keys[index];
    const h = t1 - t0;
    const s = (t - t0) / h;
    const s2 = s * s;
    return (
      (v0 * (6 * s2 - 6 * s) +
        m0 * h * (3 * s2 - 4 * s + 1) +
        v1 * (-6 * s2 + 6 * s) +
        m1 * h * (3 * s2 - 2 * s)) /
      h
    );
  }
  return 0;
}

/** The deepest point of the wind-up: how far back from the target the card draws
 *  (a fraction of the line, as `s`), and when. */
export function windUpPeak(band: SwingShape): { s: number; atMs: number } {
  const [at, value] = (band.heavy ? STRIKE_HEAVY : STRIKE_QUICK)[1];
  return { s: value, atMs: at * band.flightMs };
}

/**
 * Where a box of `halfW` by `halfH` (a point, when omitted) first touches `target`
 * on its way from `from` to the target's middle. A box that already touches it stays put.
 */
export function touchPoint(
  from: { x: number; y: number },
  target: DOMRectReadOnly,
  halfW = 0,
  halfH = 0,
): { x: number; y: number } {
  const dx = target.x + target.width / 2 - from.x;
  const dy = target.y + target.height / 2 - from.y;
  // The share of the line at which the two overlap on one axis; they touch once they do on both.
  const overlapAt = (distance: number, reach: number) => (distance === 0 ? 0 : 1 - reach / Math.abs(distance));
  const s = Math.max(0, overlapAt(dx, target.width / 2 + halfW), overlapAt(dy, target.height / 2 + halfH));
  return { x: from.x + dx * s, y: from.y + dy * s };
}

/** Position sampled on one side of contact for the drawn pitch. */
function positionAt(time: number, band: SwingShape): number {
  if (time <= 0 || time >= band.flightMs + band.returnMs) return 0;
  return time < band.flightMs
    ? curve(band.heavy ? STRIKE_HEAVY : STRIKE_QUICK, time / band.flightMs)
    : curve(RETURN, (time - band.flightMs) / band.returnMs);
}

/**
 * The swing's pose `t` base milliseconds after it starts. The card rests
 * before the start and after the whole swing; at contact `s` is exactly 1 and
 * the two halves meet without a jump in position or raise. Pitch flips at
 * contact, where the lunge becomes the return.
 */
export function swingPoseAt(t: number, band: SwingShape, sampledPitch = false): SwingPose {
  const totalMs = band.flightMs + band.returnMs;
  if (t <= 0 || t >= totalMs) return { s: 0, lift: 0, pitch: 0, roll: 0, squash: 0 };

  const outbound = t < band.flightMs;
  const keys = outbound ? (band.heavy ? STRIKE_HEAVY : STRIKE_QUICK) : RETURN;
  const liftKeys = outbound ? LIFT_OUT : LIFT_BACK;
  const phaseMs = outbound ? band.flightMs : band.returnMs;
  const phase = outbound ? t / band.flightMs : (t - band.flightMs) / band.returnMs;

  // Speed along the line scales the pitch, as in the mock-up: `s` per 100 ms,
  // deepened by the arc, so a heavier strike leans further into its travel.
  const a = outbound ? Math.max(0, t - 8) : t;
  const z = outbound ? t : t + 8;
  const speed = sampledPitch
    ? (positionAt(z, band) - positionAt(a, band)) / (z - a) * 100
    : (curveSlope(keys, phase) / phaseMs) * 100;
  const pitch = Math.min(24, Math.max(-14, speed * 22)) * (0.5 + band.arc / 2);

  const sinceContactMs = t - band.flightMs;
  const squash =
    sinceContactMs >= 0 && sinceContactMs < SWING_SQUASH_MS
      ? Math.sin((sinceContactMs / SWING_SQUASH_MS) * Math.PI) * (0.05 + 0.07 * band.arc)
      : 0;

  const lift = Math.max(0, curve(liftKeys, phase)) * band.arc;
  return {
    s: curve(keys, phase),
    lift,
    pitch,
    roll: -LEAN_DEG * lift * (outbound ? 1 : -0.6),
    squash,
  };
}
