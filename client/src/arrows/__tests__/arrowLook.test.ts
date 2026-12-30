import { afterEach, describe, expect, it, vi } from "vitest";

import { ArrowDrawing, arrowSize } from "../arrowLook.ts";

afterEach(() => vi.unstubAllGlobals());

describe("arrowSize", () => {
  it("follows the cards, and grows past its usual size only on a larger screen", () => {
    vi.stubGlobal("innerWidth", 1920);
    expect(arrowSize(150, 1)).toBe(1);
    expect(arrowSize(105, 1)).toBeCloseTo(0.7);
    expect(arrowSize(400, 1)).toBe(1);
    vi.stubGlobal("innerWidth", 3840);
    expect(arrowSize(400, 1)).toBe(2);
  });

  it("gets smaller with every arrow from the fourth on, down to a floor", () => {
    vi.stubGlobal("innerWidth", 1920);
    const sizes = [1, 3, 4, 10, 19, 60].map((count) => arrowSize(150, count));
    expect(sizes[0]).toBe(sizes[1]);
    expect(sizes[2]).toBeLessThan(sizes[1]);
    expect(sizes[3]).toBeLessThan(sizes[2]);
    expect(sizes[5]).toBeCloseTo(0.65);
  });
});

it("is weaker along the way than where it leaves its card and at its tip", () => {
  const plane = document.createElementNS("http://www.w3.org/2000/svg", "g");
  const drawing = new ArrowDrawing(plane);
  const curve = { from: { x: 0, y: 0 }, bend: { x: 200, y: 0 }, tip: { x: 400, y: 0 } };
  drawing.draw(curve, curve, null, { paint: "attack", size: 1, dashed: false, concerning: true });
  const line = plane.querySelector("[data-arrow-line]")!;
  const paint = plane.querySelector(line.getAttribute("stroke")!.slice(4, -1))!;
  const [, leaves, early, late, arrives] = Array.from(paint.children, (stop) => Number(stop.getAttribute("stop-opacity")));
  expect(Math.max(early, late)).toBeLessThan(Math.min(leaves, arrives));
});
