import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useGameLayout } from "../../../hooks/useGameLayout.ts";
import { resolveGameLayout, type GameLayoutInputs, type LayoutRect } from "../gameLayout.ts";

function inputs(width: number, height: number): GameLayoutInputs {
  const mobile = width < 1024;
  return {
    width, height, mobile, compact: height < 500, portrait: width <= height,
    bands: { top: { pct: 12, pxCap: 100 }, bottom: { pct: 18, pxCap: 150 } },
    split: false, scale: 1, railScale: 1, pileScale: 1, railHeight: 154, stackWidth: 0, stackSide: "right",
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
    "keeps the automatic rail dock clear of the board at %i × %i", (width, height) => {
      for (const split of [true, false]) for (const stackSide of ["left", "right"] as const) {
        for (const stackWidth of [0, 240, 800]) for (const railHeight of [126, 376]) {
          const plan = resolveGameLayout({ ...inputs(width, height), split, stackWidth, stackSide, railHeight });
          const { battlefield, hand, rail, stack, railRunway } = plan;
          const path = { ...rail, y: rail.y - railRunway, height: rail.height + railRunway };
          expect(battlefield.height).toBeGreaterThan(96);
          expect(battlefield.width).toBeGreaterThanOrEqual(320);
          // The rail is a bottom-right corner widget, not a side dock: main
          // never narrows the board above it, only the player's own hand row
          // beside it (2026-12-14, column-width trace). The battlefield (which
          // holds the middle row, well above the rail's footprint) may
          // legitimately extend behind the rail's path now; only the hand -
          // the row actually sharing the rail's band - must clear it.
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

  it("fits double-size piles beside a visible fan on a 568×320 phone", () => {
    const input = { ...inputs(568, 320), pileScale: 2 };
    const plan = resolveGameLayout(input);
    expect(plan.rail.width).toBe(282);
    expect(plan.hand.width).toBe(286);
    expect(plan.fanWidth).toBe(128);
    expect(plan.pileWidth).toBe(142);
    expect(plan.pileScale * input.piles.width).toBeCloseTo(plan.pileWidth);
    expect(plan.hand.height).toBe(Math.ceil(61 * plan.pileScale));
    expect(resolveGameLayout({ ...input, width: 812 }).pileScale).toBe(2);
  });

  it.each([[375, 812], [480, 320], [568, 320], [812, 375], [1024, 1366], [1366, 1024], [3840, 2160]])(
    "reserves the painted fan before granting pile and rail scales at %i × %i", (width, height) => {
      for (const pileScale of [0.5, 1, 2]) for (const railScale of [0.5, 1, 2]) {
        const input = { ...inputs(width, height), pileScale, railScale };
        const p = resolveGameLayout(input);
        expect(p.fanWidth).toBeGreaterThanOrEqual(128);
        expect(p.pileScale).toBeGreaterThanOrEqual(0.5);
        expect(p.pileScale).toBeLessThanOrEqual(pileScale);
        expect(p.pileScale * input.piles.width + p.fanWidth + 16).toBeLessThanOrEqual(p.hand.width + 0.01);
        expect(intersects(p.hand, p.rail)).toBe(false);
      }
    },
  );

  it("shares the side dock at 568×320 with the log taking half the height", () => {
    const plan = resolveGameLayout({ ...inputs(568, 160), stackWidth: 200, railHeight: 200 });
    expect(plan.stack.height).toBeGreaterThanOrEqual(98);
    expect(plan.stack.width).toBeGreaterThanOrEqual(200);
    expect(plan.rail.height).toBeGreaterThanOrEqual(56);
    expect(plan.battlefield.height).toBeGreaterThanOrEqual(186);
    expect(plan.frameScroll).toBe(true);
    expect(plan.frameHeight).toBeGreaterThan(160);
    expect(intersects(plan.rail, plan.stack)).toBe(false);
    expect(intersects(plan.stack, plan.battlefield)).toBe(false);
  });

  it.each([[320, 240], [480, 320]])("keeps an expanded stack wide enough at %ix%i beside a half-scale rail", (width, height) => {
    const p = resolveGameLayout({ ...inputs(width, height), railScale: 0.5, stackWidth: 200 });
    expect(p.stack.width).toBeGreaterThanOrEqual(200);
    expect(p.battlefield.width).toBeGreaterThanOrEqual(320);
    expect(p.pileScale).toBeGreaterThanOrEqual(0.5);
    expect(p.fanWidth).toBeGreaterThanOrEqual(128);
    expect(p.pileWidth + p.fanWidth + 16).toBeLessThanOrEqual(p.hand.width);
    expect(intersects(p.hand, p.rail)).toBe(false);
    expect(intersects(p.stack, p.rail)).toBe(false);
    expect(intersects(p.stack, p.battlefield)).toBe(false);
  });

  it("keeps the field reachable when simultaneous reservations exceed the viewport", () => {
    // A portrait viewport shortened by an open log and edit toolbar.
    const plan = resolveGameLayout({ ...inputs(375, 812), height: 240, stackWidth: 200, heldReach: 160 });
    expect(plan.frameScroll).toBe(true);
    expect(plan.battlefield.height).toBeGreaterThanOrEqual(96);
    expect(plan.hand.height).toBeGreaterThanOrEqual(160);
    expect(plan.stack.height).toBeGreaterThanOrEqual(98);
    expect(plan.stack.y + plan.stack.height).toBeLessThanOrEqual(plan.hand.y);
    expect(plan.hand.y + plan.hand.height).toBeLessThanOrEqual(plan.rail.y);
  });

  it("fits the scaled bar, piles and fan in a log-narrowed desktop column", () => {
    const p = resolveGameLayout({ ...inputs(1024, 768), width: 704, railScale: 2 });
    expect(p.railScale).toBeLessThan(2);
    expect(p.hand.width - 190 - 8).toBeGreaterThanOrEqual(265);
    expect(p.fanWidth + 190 + p.rail.width).toBeLessThanOrEqual(704);
  });

  it("keeps a complete bar between enlarged piles and a docked rail, including a spectator status line", () => {
    for (const railHeight of [44, 154]) {
      const input = { ...inputs(1024, 768), width: 704, pileScale: 2, railHeight };
      const p = resolveGameLayout(input);
      expect(p.hand.width).toBe(p.rail.x);
      expect(p.rail.width).toBeGreaterThanOrEqual(p.railInline);
      expect(p.pileWidth).toBeCloseTo(input.piles.width * p.pileScale);
      expect(p.hand.width - p.pileWidth - 8).toBeGreaterThanOrEqual(265);
      expect(resolveGameLayout({ ...input, width: 1024 }).pileScale).toBe(2);
    }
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
    expect(held.hand.height + held.localClearance).toBe(334);
    expect(rest.fanAnchor).toBe(held.fanAnchor);
    expect(rest.battlefield.height - rest.localClearance).toBeGreaterThan(held.battlefield.height - held.localClearance);
    expect(rest.hand.height).toBe(150);
    expect(rest.hand.height + rest.localClearance).toBe(rest.fanReach);
  });

  it("returns the detached rail's bottom band while a stack column remains open", () => {
    const state = { ...inputs(1920, 1080), stackWidth: 274, railHeight: 226 };
    const docked = resolveGameLayout(state);
    const moved = resolveGameLayout({ ...state, railDocked: false, railOffset: { dx: -350, dy: -500 } });
    expect(docked.hand.height).toBe(250);
    expect(moved.hand.height).toBe(moved.fanReach);
    expect(moved.battlefield.height).toBeGreaterThan(docked.battlefield.height);
  });

  it("keeps the six-card hand composition and combat line with an open log and empty side piles", () => {
    const base = { ...inputs(1366, 1024), width: 1046, viewportWidth: 1366, piles: { width: 85, height: 110 } };
    const docked = resolveGameLayout(base);
    expect(docked.fanLeft).toBeCloseTo(224.41);
    expect(docked.profileWidth).toBeCloseTo(589.59);
    expect(docked.battlefield.height).toBe(774);
    const floating = resolveGameLayout({ ...base, railDocked: false, railOffset: { dx: -46, dy: -65 } });
    expect(floating.fanLeft).toBeCloseTo(docked.fanLeft - 46);
    expect(floating.profileWidth).toBe(docked.profileWidth);
    expect(floating.battlefield).toEqual(docked.battlefield);
  });

  it.each([[2560, 1440], [3840, 2160]])("keeps the original fan and bar centers at %ix%i", (width, height) => {
    const scale = width / 1920;
    for (const log of [0, 320]) {
      const p = resolveGameLayout({
        ...inputs(width, height), viewportWidth: width, width: width - log, scale, barHeight: 54 * scale,
      });
      const piles = 3 * Math.min(height * 0.0648, width * 0.0365) + 40;
      const center = (width - log + piles - 360) / 2;
      expect((p.hand.width + p.fanLeft - p.fanRight) / 2).toBeCloseTo(center);
      expect((p.hand.width + p.barLeft - p.barRight) / 2).toBeCloseTo(center - 4);
      const smaller = resolveGameLayout({
        ...inputs(width, height), viewportWidth: width, width: width - log, scale, barHeight: 54 * scale,
        railScale: 0.939,
      });
      expect(smaller.rail.width).toBeLessThan(p.rail.width);
      expect((smaller.hand.width + smaller.fanLeft - smaller.fanRight) / 2).toBeCloseTo(center);
      expect((smaller.hand.width + smaller.barLeft - smaller.barRight) / 2).toBeCloseTo(center - 4);
    }
  });

  it("does not change wrapping inputs when a taller rail switches to a side track", () => {
    const base = inputs(1366, 1024);
    const bottom = resolveGameLayout(base);
    const side = resolveGameLayout({ ...base, railHeight: 410 });
    expect(bottom.sideDock).toBe(false);
    expect(side.sideDock).toBe(true);
    expect(side.railInline).toBe(bottom.railInline);
    expect(side.fanWidth).toBe(bottom.fanWidth);
    // Side-docked or not, the rail never narrows the battlefield above it
    // (2026-12-14, column-width trace: main never narrows the board for the
    // rail, only the player's own hand row that actually shares its corner).
    expect(side.battlefield.width).toBe(bottom.battlefield.width);
  });

  // Howard, 2026-12-14: the resolver must not re-inflate the row it grants the
  // fan just because the fan's own rendered cards grew - that loop is what let
  // the hand (and its card size) balloon past main's in the first place.
  it("holds the fan anchor fixed when the hand's own card size changes", () => {
    const base = inputs(1024, 768);
    const small = resolveGameLayout({ ...base, hand: { ...base.hand, cardHeight: 70, reach: 40 } });
    const large = resolveGameLayout({ ...base, hand: { ...base.hand, cardHeight: 220, reach: 300 } });
    expect(large.fanAnchor).toBe(small.fanAnchor);
  });

  it.each([[1024, 768], [1366, 1024], [1920, 1080], [3840, 2160]])(
    "matches main's `--game-player-row-height` fan anchor at %i × %i (index.css:405)",
    (width, height) => {
      const plan = resolveGameLayout(inputs(width, height));
      expect(plan.fanAnchor).toBe(Math.min(height * 0.18, 150));
    },
  );

  it("matches main's portrait `--game-player-row-height` fan anchor (index.css:1008)", () => {
    const plan = resolveGameLayout(inputs(375, 812));
    expect(plan.fanAnchor).toBe(Math.ceil(Math.min(812 * 0.24, 190)));
  });

  it("reserves the slim bar once, without changing the fan's card-size budget", () => {
    const base = inputs(1440, 900);
    const plain = resolveGameLayout({ ...base, barHeight: 0 });
    const bar = resolveGameLayout(base);
    expect(bar.fanAnchor).toBe(plain.fanAnchor);
    expect(bar.fanLift).toBe(60 + base.hand.cardHeight / 4);
    expect(bar.fanReach).toBe(plain.fanReach + bar.fanLift - 32);
  });

  it("stands a peeking hand on the bar's measured top and keeps the field above it", () => {
    const base = inputs(1366, 1024);
    const hand = { ...base.hand, peekHeight: 100 };
    const peeking = resolveGameLayout({ ...base, hand });
    expect(peeking.fanLift).toBe(60);
    expect(peeking.hand.height).toBeGreaterThanOrEqual(60 + 100 + 11);
    // The overlap budget is the row between both reservations, less its gutter.
    expect(peeking.fanWidth).toBe(peeking.hand.width - peeking.fanLeft - peeking.fanRight - 16);
    const thin = resolveGameLayout({ ...base, hand, barRise: 36 });
    expect(thin.fanLift).toBe(36);
    expect(thin.fanReach).toBeLessThanOrEqual(peeking.fanReach);
    const tall = resolveGameLayout({ ...base, hand: { ...hand, peekHeight: 260 } });
    expect(tall.hand.height).toBeGreaterThanOrEqual(60 + 260 + 11);
  });

  it("keeps a peeking hand off the field with nothing under it", () => {
    const base = inputs(1366, 1024);
    const bare = resolveGameLayout({ ...base, barHeight: 0, hand: { ...base.hand, peekHeight: 100 } });
    expect(bare.fanLift).toBe(0);
    expect(bare.hand.height).toBeGreaterThanOrEqual(100 + 11);
  });

  it("uses space beside a floating rail only while it intersects the resting hand", () => {
    const base = { ...inputs(1024, 768), width: 704, railDocked: false };
    const near = resolveGameLayout({ ...base, railOffset: { dx: -46, dy: -65 } });
    const away = resolveGameLayout({ ...base, railOffset: { dx: -46, dy: -400 } });
    expect(near.hand.width).toBe(704);
    expect(near.fanInset).toBe(near.rail.width + 46);
    expect(away.fanInset).toBe(0);
    expect(away.fanWidth).toBeGreaterThan(near.fanWidth);
  });

  // 2026-12-14, column-width trace: this PR's rail-docking rework must not
  // narrow the board above the rail - only main's own corner (the hand row)
  // ever loses width to it. `width` here is already the log-narrowed frame
  // width (the log is a grid sibling, not an inset - see useGameLayout.ts),
  // so "the log is open" is simply the width this resolver receives.
  it("keeps the middle row at the full frame width with the log open, rail docked", () => {
    const frameWidth = 1366 - 320; // 1366px viewport, 20rem log panel open
    // A rail tall enough to force the side track, so this covers the case
    // the column-width trace actually found (sideDock true).
    const plan = resolveGameLayout({ ...inputs(frameWidth, 1024), railHeight: 410 });
    expect(plan.sideDock).toBe(true);
    expect(plan.railDocked).toBe(true);
    expect(plan.battlefield.width).toBe(frameWidth);
  });

  it("still keeps a card in the rail's own band clear of the rail", () => {
    const frameWidth = 1366 - 320;
    const plan = resolveGameLayout(inputs(frameWidth, 1024));
    const { hand, rail, railRunway } = plan;
    const path = { ...rail, y: rail.y - railRunway, height: rail.height + railRunway };
    expect(intersects(hand, path)).toBe(false);
  });
});
