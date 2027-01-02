import { afterEach, describe, expect, it, vi } from "vitest";

import { drawnPart, pointOn } from "../arrowGeometry.ts";
import { ArrowDrawing, arrowSize } from "../arrowLook.ts";

// The real geometry, with the two that make curves and points counted.
vi.mock("../arrowGeometry.ts", async (original) => {
  const real = await original<typeof import("../arrowGeometry.ts")>();
  return { ...real, drawnPart: vi.fn(real.drawnPart), pointOn: vi.fn(real.pointOn) };
});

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

it("ends a straight arrow's shaft under its head, straight along the way it came", () => {
  const plane = document.createElementNS("http://www.w3.org/2000/svg", "g");
  const drawing = new ArrowDrawing(plane, "attack");
  const curve = { from: { x: 0, y: 0 }, bend: { x: 150, y: 200 }, tip: { x: 300, y: 400 } };
  const look = { size: 1, blocked: false, concerning: true };
  const shaft = () => plane.querySelector("[data-arrow-line]")!.getAttribute("d")!.match(/-?[\d.]+/g)!.map(Number);
  drawing.draw(curve, curve, null, look);
  const [, , bendX, bendY, endX, endY] = shaft();
  // 8.4 px short of the tip: the head's length less its notch and half a width, at 3.5 px wide.
  expect(endX).toBeCloseTo(300 - 8.4 * 0.6);
  expect(endY).toBeCloseTo(400 - 8.4 * 0.8);
  expect(bendX * 400 - bendY * 300).toBeCloseTo(0);
  // Nothing has come out yet: a line of no length, not one with no numbers.
  drawing.draw(curve, drawnPart(curve, 0), null, look);
  expect(shaft()).toEqual([0, 0, 0, 0, 0, 0]);
});

it("draws a settled arrow's shaft without making a curve or a point for it", () => {
  const plane = document.createElementNS("http://www.w3.org/2000/svg", "g");
  const drawing = new ArrowDrawing(plane, "attack");
  const curve = { from: { x: 0, y: 0 }, bend: { x: 200, y: 100 }, tip: { x: 400, y: 0 } };
  vi.mocked(drawnPart).mockClear();
  vi.mocked(pointOn).mockClear();
  drawing.draw(curve, curve, null, { size: 1, blocked: false, concerning: true });
  expect(plane.querySelector("[data-arrow-line]")!.getAttribute("d")).toMatch(/^M 0 0 Q /);
  expect(drawnPart).not.toHaveBeenCalled();
  expect(pointOn).not.toHaveBeenCalled();
});

it("is weaker along the way than where it leaves its card and at its tip", () => {
  const plane = document.createElementNS("http://www.w3.org/2000/svg", "g");
  const drawing = new ArrowDrawing(plane, "attack");
  const curve = { from: { x: 0, y: 0 }, bend: { x: 200, y: 0 }, tip: { x: 400, y: 0 } };
  drawing.draw(curve, curve, null, { size: 1, blocked: false, concerning: true });
  const line = plane.querySelector("[data-arrow-line]")!;
  const paint = plane.querySelector(line.getAttribute("stroke")!.slice(4, -1))!;
  const [, leaves, early, late, arrives] = Array.from(paint.children, (stop) => Number(stop.getAttribute("stop-opacity")));
  expect(Math.max(early, late)).toBeLessThan(Math.min(leaves, arrives));
});
