import { describe, expect, it } from "vitest";

import { stackCalloutVariants } from "../stackCalloutMotion.ts";

// The e2e board runs with reduced motion, so the scale of the bolt tab's shrink is pinned here.
describe("stackCalloutVariants", () => {
  it("shrinks a bubble shut by its bolt tab into its card, and only fades with reduced motion", () => {
    const motion = stackCalloutVariants(false);
    expect(motion.gone(true)).toEqual({ opacity: 0, scale: 0.2 });
    expect(motion.gone(false)).toEqual({ opacity: 0, scale: 0.96 });
    expect(motion.gone(undefined)).toEqual({ opacity: 0, scale: 0.96 });
    expect(motion.hidden).toEqual({ opacity: 0, scale: 0.94 });

    const reduced = stackCalloutVariants(true);
    expect(reduced.gone(true)).toEqual({ opacity: 0, scale: 1 });
    expect(reduced.gone(false)).toEqual({ opacity: 0, scale: 1 });
    expect(reduced.hidden).toEqual({ opacity: 0, scale: 1 });
  });
});
