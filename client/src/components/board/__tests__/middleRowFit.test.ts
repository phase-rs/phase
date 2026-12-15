import { describe, expect, it } from "vitest";

import { nextMiddleRowFit } from "../PlayerArea.tsx";

describe("nextMiddleRowFit", () => {
  it("stays at 1 when the row already fits", () => {
    expect(nextMiddleRowFit(1000, 1000, 1)).toBe(1);
  });

  it("ignores noise inside the tolerance band, however many times it repeats", () => {
    // The old formula (`prevFit * ratio`, no tolerance) permanently baked
    // every sub-1 reading into the running fit with nothing to undo it -
    // measurement jitter this small (sub-pixel rounding, a non-scaling fixed
    // element) decayed a genuinely-fitting row all the way to MIN_ZONE_SCALE
    // over repeated ResizeObserver callbacks (the same lesson as the
    // board-shrink emergency, #12153). Each reading here is independently
    // within the tolerance band (<1% short of the row's own current,
    // already-scaled width) - none of them may ever trigger a shrink, no
    // matter how many arrive in a row.
    let fit = 1;
    const naturalScrollWidth = 1000;
    const noisyRatios = [0.995, 0.998, 0.992, 0.996, 0.999, 0.993, 0.997];
    for (let round = 0; round < 20; round++) {
      for (const ratio of noisyRatios) {
        const scrollWidth = naturalScrollWidth * fit;
        const clientWidth = scrollWidth * ratio;
        fit = nextMiddleRowFit(clientWidth, scrollWidth, fit);
      }
    }
    expect(fit).toBe(1);
  });

  it("shrinks exactly to the content's real need when overflow exceeds the tolerance band", () => {
    // Content genuinely needs 814px of the 1000px natural width: a real,
    // one-time narrowing (e.g. a dock opening), not noise.
    const fit = nextMiddleRowFit(814, 1000, 1);
    expect(fit).toBeCloseTo(0.814, 3);
  });

  it("recovers back toward 1 in one step once the real overflow goes away", () => {
    const shrunk = nextMiddleRowFit(814, 1000, 1);
    // The column widens back out; scrollWidth is still reported at the old
    // (shrunk) CSS scale, so dividing by prevFit must recover the natural
    // width before comparing - not compare the stale scaled scrollWidth
    // directly against the new, wider clientWidth.
    const recovered = nextMiddleRowFit(1000, 1000 * shrunk, shrunk);
    expect(recovered).toBeCloseTo(1, 6);
  });

  it("never drops below MIN_ZONE_SCALE even for extreme overflow", () => {
    expect(nextMiddleRowFit(10, 1000, 1)).toBeGreaterThanOrEqual(0.35);
  });

  it("leaves the fit unchanged when either dimension is not yet measured", () => {
    expect(nextMiddleRowFit(0, 1000, 0.8)).toBe(0.8);
    expect(nextMiddleRowFit(1000, 0, 0.8)).toBe(0.8);
  });
});
