import { describe, expect, it } from "vitest";
import { hasVisibleCardAnchor, visibleCardFraction } from "../visibleRect.ts";

const box = (left: number, top: number, width: number, height: number) =>
  new DOMRect(left, top, width, height);

describe("visibleCardFraction", () => {
  const viewport = box(0, 0, 1000, 800);

  it("returns the visible share of the card's area", () => {
    expect(visibleCardFraction(box(100, 100, 80, 120), viewport)).toBe(1);
    expect(visibleCardFraction(box(100, 740, 80, 120), viewport)).toBeCloseTo(0.5);
    expect(visibleCardFraction(box(100, 800, 80, 120), viewport)).toBe(0);
    expect(visibleCardFraction(box(-100, 100, 80, 120), viewport)).toBe(0);
  });

  it("is zero for a card with no area", () => {
    expect(visibleCardFraction(box(100, 100, 0, 120), viewport)).toBe(0);
    expect(visibleCardFraction(box(100, 100, 80, 0), viewport)).toBe(0);
  });
});

describe("hasVisibleCardAnchor", () => {
  const viewport = box(0, 0, 1000, 800);

  it("accepts at least 40px of width and height and 40% of the card's area", () => {
    expect(hasVisibleCardAnchor(box(100, 760, 100, 100), viewport)).toBe(true);
    expect(hasVisibleCardAnchor(box(100, 720, 100, 100), viewport)).toBe(true);
  });

  it("rejects less than 40% of the area", () => {
    expect(hasVisibleCardAnchor(box(100, 760.1, 100, 100), viewport)).toBe(false);
  });

  it("rejects a visible part narrower or shorter than 40px", () => {
    expect(hasVisibleCardAnchor(box(100, 100, 39, 100), viewport)).toBe(false);
    expect(hasVisibleCardAnchor(box(100, 100, 200, 39), viewport)).toBe(false);
  });

  it("rejects a card wholly outside the clip", () => {
    expect(hasVisibleCardAnchor(box(100, 800, 100, 100), viewport)).toBe(false);
  });
});
