import { describe, expect, it } from "vitest";

import { batchDelayMs, batchGapMs } from "../batchTiming.ts";

describe("batch timing", () => {
  it("keeps the base stagger while the batch still fits the step's first half", () => {
    expect(batchGapMs(80, { size: 2, stepMs: 400 }, 1)).toBe(80);
    expect(batchGapMs(80, { size: 3, stepMs: 400 }, 1)).toBe(80);
    expect([0, 1, 2].map((index) => batchDelayMs(80, { index, size: 3, stepMs: 400 }, 1)))
      .toEqual([0, 80, 160]);
  });

  it("compresses a large batch so its last movement leaves inside the step's first half", () => {
    const timing = { size: 24, stepMs: 400 };
    expect(batchDelayMs(80, { ...timing, index: 23 }, 1)).toBeCloseTo(200, 6);
    // Every movement of the batch, not just the last, leaves before the half.
    for (let index = 1; index < 24; index++) {
      expect(batchDelayMs(80, { ...timing, index }, 1)).toBeLessThanOrEqual(200 + 1e-9);
    }
  });

  it("scales the gap with the pace and the step it compresses into", () => {
    expect(batchDelayMs(80, { index: 23, size: 24, stepMs: 200 }, 0.5)).toBeCloseTo(100, 6);
    expect(batchDelayMs(80, { index: 23, size: 24, stepMs: 600 }, 1)).toBeCloseTo(300, 6);
  });

  it("collapses at speed 0", () => {
    expect(batchDelayMs(80, { index: 23, size: 24, stepMs: 0 }, 0)).toBe(0);
    expect(batchDelayMs(80, { index: 23, size: 24, stepMs: 400 }, 0)).toBe(0);
  });

  it("leaves a batch of one at once, whatever its step", () => {
    expect(batchGapMs(80, { size: 1, stepMs: 400 }, 1)).toBe(0);
    expect(batchDelayMs(80, { index: 0, size: 1, stepMs: 400 }, 1)).toBe(0);
  });
});
