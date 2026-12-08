import { describe, expect, it } from "vitest";

import { fittedRailScale } from "../useDockedRailClearance";

describe("fittedRailScale", () => {
  it("keeps the saved scale where it fits", () => {
    expect(fittedRailScale(2, 2.4)).toBe(2);
    expect(fittedRailScale(0.5, 0.8)).toBe(0.5);
  });

  it("takes back only as much of an enlargement as it must", () => {
    expect(fittedRailScale(2, 1.489)).toBe(1.48);
    expect(fittedRailScale(2, 0.78)).toBe(1);
  });

  it("never draws the rail under its own size or a smaller saved scale", () => {
    expect(fittedRailScale(1, 0.78)).toBe(1);
    expect(fittedRailScale(0.5, 0.2)).toBe(0.5);
    // The upright rail spans the board: an enlargement goes, a reduction stays.
    expect(fittedRailScale(2, 1)).toBe(1);
    expect(fittedRailScale(0.5, 1)).toBe(0.5);
  });
});
