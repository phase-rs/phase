import { describe, expect, it } from "vitest";

import { chance, createRng, hashSeed, nextFloat, nextInt, pickOne, shuffle } from "../core/rng";

describe("campaign rng", () => {
  it("replays the same sequence from the same seed", () => {
    const run = (seed: number) => {
      let state = createRng(seed);
      const out: number[] = [];
      for (let i = 0; i < 5; i += 1) {
        const r = nextFloat(state);
        out.push(r.value);
        state = r.state;
      }
      return out;
    };
    expect(run(42)).toEqual(run(42));
    expect(run(42)).not.toEqual(run(43));
  });

  it("keeps floats in [0, 1) and ints inside the inclusive range", () => {
    let state = createRng(7);
    for (let i = 0; i < 2000; i += 1) {
      const f = nextFloat(state);
      expect(f.value).toBeGreaterThanOrEqual(0);
      expect(f.value).toBeLessThan(1);
      const n = nextInt(f.state, 3, 6);
      expect([3, 4, 5, 6]).toContain(n.value);
      state = n.state;
    }
  });

  it("reaches both ends of an int range", () => {
    let state = createRng(1);
    const seen = new Set<number>();
    for (let i = 0; i < 200; i += 1) {
      const r = nextInt(state, 0, 2);
      seen.add(r.value);
      state = r.state;
    }
    expect(seen).toEqual(new Set([0, 1, 2]));
  });

  it("rejects invalid ranges and empty lists", () => {
    expect(() => nextInt(1, 5, 4)).toThrow(RangeError);
    expect(() => nextInt(1, 0.5, 2)).toThrow(RangeError);
    expect(() => pickOne(1, [])).toThrow(RangeError);
  });

  it("chance honours the 0 and 1 extremes", () => {
    let state = createRng(9);
    for (let i = 0; i < 100; i += 1) {
      const never = chance(state, 0);
      const always = chance(never.state, 1);
      expect(never.value).toBe(false);
      expect(always.value).toBe(true);
      state = always.state;
    }
  });

  it("shuffle returns a permutation without touching the input", () => {
    const input = [1, 2, 3, 4, 5, 6, 7, 8];
    const copy = [...input];
    const { value } = shuffle(createRng(5), input);
    expect(input).toEqual(copy);
    expect([...value].sort((a, b) => a - b)).toEqual(copy);
    expect(shuffle(createRng(5), input).value).toEqual(value);
  });

  it("hashSeed is stable and spreads different texts", () => {
    expect(hashSeed("campanha")).toBe(hashSeed("campanha"));
    expect(hashSeed("campanha")).not.toBe(hashSeed("campanha2"));
    expect(hashSeed("")).toBeGreaterThanOrEqual(0);
  });
});
