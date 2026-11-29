import { describe, expect, it } from "vitest";

import { rippleFanLayout } from "../RippleRevealAnimation.tsx";

const FIVE = 5;
const INSET = 8;

describe("rippleFanLayout", () => {
  it("keeps five cards inside a 375px board", () => {
    const layout = rippleFanLayout(FIVE, { left: 0, top: 0, width: 375, height: 667 });
    const span = FIVE * layout.cardWidth + (FIVE - 1) * layout.gap;

    expect(span).toBeLessThanOrEqual(375 - INSET * 2 + 0.001);
    expect(layout.startX - layout.cardWidth / 2).toBeGreaterThanOrEqual(INSET - 0.001);
    expect(layout.startX + span - layout.cardWidth / 2).toBeLessThanOrEqual(
      375 - INSET + 0.001,
    );
    // Cards keep their aspect ratio while shrinking.
    expect(layout.cardWidth / layout.cardHeight).toBeCloseTo(88 / 123, 5);
  });

  it("keeps the fan's full size when the board has room", () => {
    const layout = rippleFanLayout(FIVE, { left: 0, top: 0, width: 1200, height: 800 });

    expect(layout.cardWidth).toBe(88);
    expect(layout.cardHeight).toBe(123);
    expect(layout.gap).toBe(12);
  });

  it("keeps the row inside a short board, such as a bottom-docked log on a phone", () => {
    const layout = rippleFanLayout(FIVE, { left: 0, top: 0, width: 844, height: 187 });

    expect(layout.rowY - layout.cardHeight / 2).toBeGreaterThanOrEqual(INSET - 0.001);
    expect(layout.rowY + layout.cardHeight / 2).toBeLessThanOrEqual(187 - INSET + 0.001);
  });

  it("reads the window when no presenting layer supplies a frame", () => {
    const layout = rippleFanLayout(FIVE, null);
    const span = FIVE * layout.cardWidth + (FIVE - 1) * layout.gap;

    // `startX` is the first card's centre; the row as a whole is centred.
    expect(layout.startX - layout.cardWidth / 2 + span / 2).toBeCloseTo(window.innerWidth / 2, 5);
    expect(layout.rowY).toBeCloseTo(window.innerHeight * 0.3, 5);
    expect(span).toBe(488);
  });
});
