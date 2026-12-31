import { describe, expect, it } from "vitest";

import { trailingContentShrank } from "../PlayerBar.tsx";

describe("PlayerBar measured fit", () => {
  it("only treats a narrower trailing row as a content shrink", () => {
    expect(trailingContentShrank(120, 90)).toBe(true);
    expect(trailingContentShrank(120, 121)).toBe(false);
    // Sub-pixel rounding is not a shrink, and a hidden/absent row says nothing.
    expect(trailingContentShrank(120, 119)).toBe(false);
    expect(trailingContentShrank(null, 90)).toBe(false);
    expect(trailingContentShrank(90, null)).toBe(false);
  });
});
