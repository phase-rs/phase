import { describe, expect, it } from "vitest";

import { turnPlateStyle } from "../turnPlate.ts";

describe("turnPlateStyle", () => {
  it("tints the plate with the seat colour but keeps the text light", () => {
    const style = turnPlateStyle("#34d399");
    expect(style.backgroundColor).toBe("color-mix(in srgb, #34d399 22%, #06101c)");
    // The border belongs to the turn tone.
    expect(style).not.toHaveProperty("borderColor");
    expect(style.color).toBe("#f8fafc");
    expect(style.boxShadow).toContain("#34d39999");
    expect(style.boxShadow).toContain("#34d39933");
  });
});
