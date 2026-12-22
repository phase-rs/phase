import { beforeEach, describe, expect, it } from "vitest";

import {
  APPROACH_CAP,
  APPROACH_SLOW_FROM,
  drawFlightDurationMs,
  INITIAL_DRAW_APPROACH,
  recordDrawRelease,
  resetDrawApproachEstimate,
  stepDrawApproach,
} from "../drawApproach.ts";

beforeEach(() => resetDrawApproachEstimate());

const FRAME_MS = 16;

describe("stepDrawApproach", () => {
  it("changes rate by at most 0.35 per 16 ms step across a commit at progress 0.5, 0.9 and 0.96", () => {
    const durationMs = 400;
    for (const commitAt of [0.5, 0.9, 0.96]) {
      let state = { ...INITIAL_DRAW_APPROACH };
      let steps = 0;
      while (state.progress < commitAt && steps < 1000) {
        state = stepDrawApproach(state, FRAME_MS, durationMs, false);
        steps += 1;
      }
      expect(state.progress).toBeGreaterThanOrEqual(commitAt);
      let priorRate = state.rate;
      for (let i = 0; i < 80; i += 1) {
        state = stepDrawApproach(state, FRAME_MS, durationMs, true);
        expect(Math.abs(state.rate - priorRate)).toBeLessThanOrEqual(0.35);
        priorRate = state.rate;
      }
    }
  });

  it("keeps an uncommitted draw below the cap and decelerating for 3000 ms", () => {
    const durationMs = 400;
    let state = { ...INITIAL_DRAW_APPROACH };
    let previousSpeed: number | null = null;
    for (let ms = 0; ms < 3000; ms += FRAME_MS) {
      const before = state.progress;
      const next = stepDrawApproach(state, FRAME_MS, durationMs, false);
      const speed = next.progress - before;
      expect(next.progress).toBeLessThan(APPROACH_CAP);
      if (before >= APPROACH_SLOW_FROM) {
        if (previousSpeed !== null) expect(speed).toBeLessThanOrEqual(previousSpeed + 1e-12);
        previousSpeed = speed;
      }
      state = next;
    }
    expect(state.progress).toBeGreaterThan(APPROACH_SLOW_FROM);
    expect(state.progress).toBeLessThan(APPROACH_CAP);
    expect(previousSpeed).not.toBeNull();
  });

  it("reaches exactly 1 within 400 ms of a late commit", () => {
    const durationMs = 340;
    let state = { ...INITIAL_DRAW_APPROACH };
    for (let ms = 0; ms < 1000; ms += FRAME_MS) state = stepDrawApproach(state, FRAME_MS, durationMs, false);
    expect(state.progress).toBeGreaterThan(APPROACH_SLOW_FROM);
    let elapsed = 0;
    while (state.progress < 1 && elapsed < 400) {
      state = stepDrawApproach(state, FRAME_MS, durationMs, true);
      elapsed += FRAME_MS;
    }
    expect(state.progress).toBe(1);
    expect(elapsed).toBeLessThanOrEqual(400);
  });

  it.each([false, true])("reaches 0.8 at 0.8 of the duration (committed: %s)", (committed) => {
    const durationMs = 400;
    const steps = (0.8 * durationMs) / FRAME_MS;
    let state = { ...INITIAL_DRAW_APPROACH };
    for (let i = 0; i < steps - 1; i += 1) state = stepDrawApproach(state, FRAME_MS, durationMs, committed);
    expect(state.progress).toBeLessThan(0.8);
    state = stepDrawApproach(state, FRAME_MS, durationMs, committed);
    expect(state.progress).toBeCloseTo(0.8, 10);
  });
});

describe("draw release estimate", () => {
  it("returns the nominal duration with no samples", () => {
    expect(drawFlightDurationMs(450)).toBe(450);
  });

  it("stretches the duration from a recorded release with headroom", () => {
    recordDrawRelease(900);
    expect(drawFlightDurationMs(450)).toBeCloseTo(990, 6);
  });

  it("clamps the duration to at most 2.4x nominal and never below nominal", () => {
    recordDrawRelease(5000);
    expect(drawFlightDurationMs(450)).toBeCloseTo(450 * 2.4, 6);
    resetDrawApproachEstimate();
    recordDrawRelease(100);
    expect(drawFlightDurationMs(450)).toBeCloseTo(450, 6);
  });

  it("averages samples with an exponential moving average of alpha 0.5", () => {
    recordDrawRelease(600);
    recordDrawRelease(1000);
    // EMA = 600 + (1000 - 600) * 0.5 = 800; duration = 800 * 1.1.
    expect(drawFlightDurationMs(450)).toBeCloseTo(880, 6);
  });

  it("ignores non-finite, zero and negative samples", () => {
    recordDrawRelease(Number.NaN);
    recordDrawRelease(Number.POSITIVE_INFINITY);
    recordDrawRelease(0);
    recordDrawRelease(-250);
    expect(drawFlightDurationMs(450)).toBe(450);
    recordDrawRelease(900);
    recordDrawRelease(Number.NaN);
    recordDrawRelease(0);
    expect(drawFlightDurationMs(450)).toBeCloseTo(990, 6);
  });
});
