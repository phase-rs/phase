import { describe, expect, it } from "vitest";

import {
  UNPLAYABLE_HOP_PX,
  UNPLAYABLE_SHAKE_PX,
  unplayableHopFrames,
  unplayableShakeFrames,
} from "../unplayableCard.ts";

/** The x/y offsets of a sample string like "-2.5px 3px". */
function splitTranslate(value: string): { x: number; y: number } {
  const [x, y] = value.split(" ");
  return { x: Number.parseFloat(x), y: Number.parseFloat(y) };
}

describe("unplayable card refusal frames", () => {
  it("shakes two fading cycles capped at 5px, starting and ending at rest", () => {
    const frames = unplayableShakeFrames();

    expect(frames).toHaveLength(17);
    expect(frames[0]).toBe(0);
    expect(Math.abs(frames[frames.length - 1])).toBeLessThan(1e-9);
    expect(Math.max(...frames)).toBeCloseTo(UNPLAYABLE_SHAKE_PX * (1 - 0.125), 6);
    expect(Math.max(...frames)).toBeLessThanOrEqual(UNPLAYABLE_SHAKE_PX);
    expect(Math.min(...frames)).toBeGreaterThanOrEqual(-UNPLAYABLE_SHAKE_PX);
    // Both directions: the mock-up's sine, not a one-sided nudge.
    expect(Math.max(...frames)).toBeGreaterThan(0);
    expect(Math.min(...frames)).toBeLessThan(0);
  });

  it("hops 9px with the same fading side shake", () => {
    const { translate } = unplayableHopFrames();
    const frames = translate.map(splitTranslate);

    expect(frames).toHaveLength(17);
    expect(frames[0]).toEqual({ x: 0, y: 0 });
    expect(Math.abs(frames[frames.length - 1].x)).toBeLessThan(1e-9);
    expect(Math.abs(frames[frames.length - 1].y)).toBeLessThan(1e-9);
    expect(Math.min(...frames.map((frame) => frame.y))).toBeCloseTo(-UNPLAYABLE_HOP_PX, 6);
    expect(Math.max(...frames.map((frame) => Math.abs(frame.x)))).toBeLessThanOrEqual(
      UNPLAYABLE_SHAKE_PX,
    );
  });
});

