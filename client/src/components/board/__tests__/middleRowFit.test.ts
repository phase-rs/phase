import { describe, expect, it } from "vitest";

import { measureMiddleRowFit } from "../PlayerArea.tsx";

describe("measureMiddleRowFit", () => {
  it("keeps natural sizes when the row fits, including rounding noise", () => {
    for (const overflow of [0, 0.3, 0.8, 1]) {
      expect(measureMiddleRowFit(1000, () => 1000 + overflow)).toBe(1);
    }
  });

  it("fits variable card widths while gaps stay fixed", () => {
    const fit = measureMiddleRowFit(814, (scale) => Math.max(814, 100 + 900 * scale));
    expect(100 + 900 * fit).toBeLessThanOrEqual(815);
    expect(100 + 900 * fit).toBeGreaterThan(812);
  });

  it("recovers when the log closes even though scrollWidth never drops below clientWidth", () => {
    for (const width of [814, 1000, 814, 1000]) {
      const fit = measureMiddleRowFit(width, (trial) => Math.max(width, 1000 * trial));
      expect(fit).toBeCloseTo(width / 1000, 2);
    }
  });

  it("bounds the search for a row that cannot fit", () => {
    let calls = 0;
    expect(measureMiddleRowFit(100, () => { calls++; return 1000; })).toBe(0.35);
    expect(calls).toBeLessThanOrEqual(9);
  });
});
