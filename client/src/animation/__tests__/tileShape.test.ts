import { afterEach, describe, expect, it, vi } from "vitest";

import { paintReach, partShape } from "../tileShape.ts";

afterEach(() => {
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

describe("paintReach", () => {
  const style = (extra: Partial<Parameters<typeof paintReach>[0]>) => ({
    outlineStyle: "none", outlineColor: "", outlineWidth: "", outlineOffset: "", boxShadow: "none", ...extra,
  });

  it("counts a solid outline and a solid ring", () => {
    expect(paintReach(style({
      outlineStyle: "solid", outlineColor: "rgb(255, 255, 255)", outlineWidth: "2px", outlineOffset: "1px",
    }))).toBe(3);
    expect(paintReach(style({ boxShadow: "rgb(132, 204, 22) 0px 0px 0px 4px" }))).toBe(4);
  });

  it("counts a black ring, which is not a clear one", () => {
    expect(paintReach(style({ boxShadow: "rgb(0, 0, 0) 0px 0px 0px 1px" }))).toBe(1);
  });

  it("leaves out a soft glow, an inset ring and a clear one", () => {
    expect(paintReach(style({
      boxShadow: "rgb(1, 2, 3) 0px 0px 12px 3px, rgb(1, 2, 3) 0px 0px 0px 2px inset, rgba(0, 0, 0, 0) 0px 0px 0px 5px",
    }))).toBe(0);
  });
});

describe("partShape", () => {
  it("reads a tilted part's own size, not its bounding box", () => {
    const tile = document.createElement("div");
    tile.setAttribute("data-permanent-card", "1");
    tile.dataset.tapAngle = "90";
    const badge = document.createElement("div");
    tile.append(badge);
    document.body.append(tile);
    Object.defineProperty(badge, "offsetWidth", { value: 40 });
    Object.defineProperty(badge, "offsetHeight", { value: 20 });
    // Turned a quarter, and shown at twice its size.
    vi.spyOn(badge, "getBoundingClientRect").mockReturnValue(new DOMRect(100, 200, 40, 80));

    const shape = partShape({ element: badge, reach: 0, radius: 4 })!;

    expect(shape.w).toBeCloseTo(80);
    expect(shape.h).toBeCloseTo(40);
    expect(shape).toMatchObject({ x: 120, y: 240, angleDeg: 90 });
  });
});
