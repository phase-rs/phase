/**
 * Seeded, serializable pseudo-random numbers (mulberry32).
 *
 * The generator state is a single uint32 so it can live inside the save file:
 * the same seed always replays the same booster openings and the same shop.
 * Every function is pure — it takes a state and returns the next one — so
 * tests are deterministic and nothing here touches `Math.random` or the clock.
 */

/** Opaque generator state (a uint32). Store it in the save to resume the sequence. */
export type RngState = number;

export interface RngResult<T> {
  value: T;
  state: RngState;
}

const UINT32 = 0x1_0000_0000;

/** Folds any text into a uint32 seed (FNV-1a), so human-readable seeds work. */
export function hashSeed(text: string): RngState {
  let hash = 0x811c9dc5;
  for (let i = 0; i < text.length; i += 1) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

/** Normalizes any integer to a valid state. */
export function createRng(seed: number): RngState {
  return seed >>> 0;
}

/** Next float in [0, 1). */
export function nextFloat(state: RngState): RngResult<number> {
  const next = (state + 0x6d2b79f5) >>> 0;
  let t = next;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return { value: ((t ^ (t >>> 14)) >>> 0) / UINT32, state: next };
}

/** Integer in [min, max], both inclusive. */
export function nextInt(state: RngState, min: number, max: number): RngResult<number> {
  if (!Number.isInteger(min) || !Number.isInteger(max) || max < min) {
    throw new RangeError(`nextInt: invalid range [${min}, ${max}]`);
  }
  const { value, state: next } = nextFloat(state);
  return { value: min + Math.floor(value * (max - min + 1)), state: next };
}

/** True with the given probability (0 never, 1 always). */
export function chance(state: RngState, probability: number): RngResult<boolean> {
  const { value, state: next } = nextFloat(state);
  return { value: value < probability, state: next };
}

/** One element of a non-empty list. */
export function pickOne<T>(state: RngState, items: readonly T[]): RngResult<T> {
  if (items.length === 0) throw new RangeError("pickOne: empty list");
  const { value: index, state: next } = nextInt(state, 0, items.length - 1);
  return { value: items[index], state: next };
}

/** Fisher–Yates shuffle returning a new array; the input is left untouched. */
export function shuffle<T>(state: RngState, items: readonly T[]): RngResult<T[]> {
  const out = [...items];
  let current = state;
  for (let i = out.length - 1; i > 0; i -= 1) {
    const { value: j, state: next } = nextInt(current, 0, i);
    current = next;
    [out[i], out[j]] = [out[j], out[i]];
  }
  return { value: out, state: current };
}
