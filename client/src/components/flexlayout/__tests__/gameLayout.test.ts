import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useGameLayout } from "../../../hooks/useGameLayout.ts";
import { resolveGameLayout, type GameLayoutInputs, type LayoutRect } from "../gameLayout.ts";

function inputs(width: number, height: number): GameLayoutInputs {
  const mobile = width < 1024;
  return {
    width, height, mobile, compact: height < 500, portrait: width <= height,
    bands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
    split: false, scale: 1, railScale: 1, railHeight: 154, stackWidth: 0, stackSide: "right",
    piles: mobile ? { width: 138, height: 61 } : { width: 190, height: 104 },
    barHeight: mobile ? 0 : 54,
    hand: { count: 7, cardHeight: mobile ? 82 : 180, reach: -48, organizer: !mobile }, heldReach: 0,
  };
}

function intersects(a: LayoutRect, b: LayoutRect) {
  return Math.min(a.x + a.width, b.x + b.width) > Math.max(a.x, b.x) + 0.01
    && Math.min(a.y + a.height, b.y + b.height) > Math.max(a.y, b.y) + 0.01;
}

describe("game column reservations", () => {
  it.each([[375, 812], [812, 375], [1024, 1366], [1366, 1024], [1024, 768], [3840, 2160]])(
    "keeps the board and the entire legal rail path disjoint at %i × %i", (width, height) => {
      for (const split of [true, false]) for (const stackSide of ["left", "right"] as const) {
        for (const stackWidth of [0, 240, 800]) for (const railHeight of [126, 376]) {
          const plan = resolveGameLayout({ ...inputs(width, height), split, stackWidth, stackSide, railHeight });
          const { battlefield, hand, rail, stack, railRunway } = plan;
          const path = { ...rail, y: rail.y - railRunway, height: rail.height + railRunway };
          expect(battlefield.height).toBeGreaterThan(96);
          expect(battlefield.width).toBeGreaterThanOrEqual(320);
          expect(intersects(battlefield, path)).toBe(false);
          expect(intersects(hand, path)).toBe(false);
          expect(intersects(hand, battlefield)).toBe(false);
          if (stackWidth) {
            expect(stack.width).toBeGreaterThanOrEqual(200);
            expect(stack.height).toBeGreaterThan(70);
            for (const slot of [battlefield, hand, path]) expect(intersects(stack, slot)).toBe(false);
          }
        }
      }
    },
  );

  it("fits the scaled bar, piles and fan in a log-narrowed desktop column", () => {
    const p = resolveGameLayout({ ...inputs(1024, 768), width: 704, railScale: 2 });
    expect(p.railScale).toBeLessThan(2);
    expect(p.hand.width - 190 - 8).toBeGreaterThanOrEqual(265);
    expect(p.fanWidth + 190 + p.rail.width).toBeLessThanOrEqual(704);
  });

  it("holds the earlier higher envelope until the last staggered exit", () => {
    vi.useFakeTimers();
    const { result, unmount } = renderHook(() => useGameLayout(false, false, false));
    try {
      act(() => result.current.setHand({ count: 10, cardHeight: 140, reach: 80, organizer: true }));
      const before = result.current.plan.battlefield.height;
      act(() => result.current.setHand({ count: 0, cardHeight: 0, reach: 0, organizer: false }));
      act(() => vi.advanceTimersByTime(500));
      expect(result.current.plan.battlefield.height).toBe(before);
      act(() => vi.advanceTimersByTime(30));
      expect(result.current.plan.battlefield.height).toBeGreaterThan(before);
    } finally {
      unmount();
      vi.useRealTimers();
    }
  });

  it("holds a departing fan, then returns space without moving the resting anchor", () => {
    const base = inputs(1440, 900);
    const held = resolveGameLayout({ ...base, heldReach: 334 });
    const rest = resolveGameLayout(base);
    expect(held.hand.height).toBe(334);
    expect(rest.fanAnchor).toBe(held.fanAnchor);
    expect(rest.battlefield.height).toBeGreaterThan(held.battlefield.height);
    expect(rest.hand.height).toBeGreaterThan(150);
  });

  it("does not change wrapping inputs when a taller rail switches to a side track", () => {
    const base = inputs(1366, 1024);
    const bottom = resolveGameLayout(base);
    const side = resolveGameLayout({ ...base, railHeight: 410 });
    expect(bottom.sideDock).toBe(false);
    expect(side.sideDock).toBe(true);
    expect(side.railInline).toBe(bottom.railInline);
    expect(side.fanWidth).toBe(bottom.fanWidth);
    expect(side.battlefield.width).toBeLessThan(bottom.battlefield.width);
  });
});
