import { act, createElement } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { landSupportShareFromPointerX, ratioFromPointerX, resizeBand } from "../gridBandMath.ts";
import { ZoneSplitter } from "../ZoneSplitter.tsx";
import { useResolvedGridRows, useResolvedSplitGridRows } from "../../../hooks/useResolvedGridRows.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";

const VH = 1000; // round viewport height for easy arithmetic
const seam = { top: 500, left: 0, width: 1200, size: 100, bandHeight: VH, limits: { min: 0, max: VH, compact: false } };

describe("resizeBand", () => {
  it("grows the band by the drag delta and keeps pct/pxCap in agreement", () => {
    // Default top band: min(12% of 1000 = 120, cap 100) => 100px effective.
    const next = resizeBand({ pct: 12, pxCap: 100 }, 50, VH);
    expect(next.pxCap).toBe(150); // 100 + 50
    expect(next.pct).toBeCloseTo(15, 5); // 150 / 1000 * 100
  });

  it("shrinks the band on a negative delta", () => {
    const next = resizeBand({ pct: 18, pxCap: 150 }, -50, VH);
    expect(next.pxCap).toBe(100); // 150 - 50
    expect(next.pct).toBeCloseTo(10, 5);
  });

  it("never shrinks a band below the minimum pixel floor", () => {
    const next = resizeBand({ pct: 12, pxCap: 100 }, -500, VH);
    expect(next.pxCap).toBe(40); // MIN_PX floor
  });

  it("never grows a band past 40% of the viewport (battlefield protection)", () => {
    const next = resizeBand({ pct: 18, pxCap: 150 }, 5000, VH);
    expect(next.pxCap).toBe(400); // MAX_FRACTION * VH
    expect(next.pct).toBeCloseTo(35, 5); // clamped to MAX_PCT
  });

  it("clamps the percentage to its ceiling even when px would allow more", () => {
    // On a very tall viewport, 40% px would imply >35% — pct must still cap.
    const next = resizeBand({ pct: 18, pxCap: 150 }, 100, VH);
    expect(next.pct).toBeLessThanOrEqual(35);
  });

  it("magnetically snaps back to the default band when released near it", () => {
    const home = { pct: 18, pxCap: 150 }; // default bottom band (150px @ VH=1000)
    // Drag a custom 200px band down by ~8px → lands within 12px of home (150).
    const next = resizeBand({ pct: 20, pxCap: 200 }, -42, VH, home);
    expect(next).toEqual(home); // restored verbatim
  });

  it("does not snap when released outside the snap window", () => {
    const home = { pct: 18, pxCap: 150 };
    const next = resizeBand({ pct: 20, pxCap: 200 }, -20, VH, home); // 180px, 30px off
    expect(next.pxCap).toBe(180);
  });

  it("is a no-op on a degenerate (zero/negative/NaN) viewport, never persisting a NaN track", () => {
    // window.innerHeight can be 0 / NaN transiently (collapsed or pre-layout
    // container); the result is written to the persisted preferences store, so a
    // NaN would serialize to null and corrupt the stored track permanently.
    const track = { pct: 12, pxCap: 100 };
    expect(resizeBand(track, 50, 0)).toEqual(track);
    expect(Number.isNaN(resizeBand(track, 50, 0).pct)).toBe(false);
    expect(resizeBand(track, 50, Number.NaN)).toEqual(track);
    // A negative viewport would otherwise yield a negative pxCap.
    expect(resizeBand(track, 50, -100).pxCap).toBeGreaterThan(0);
  });

  it("inverts the painted scale on repeated drags and snaps in viewport pixels", () => {
    const home = { pct: 12, pxCap: 100 };
    const first = resizeBand(home, 50, 2160, home, 2);
    expect(first).toEqual({ pct: 11.6, pxCap: 125 });
    expect(resizeBand(first, 50, 2160, home, 2)).toEqual({ pct: 13.9, pxCap: 150 });
    expect(resizeBand(first, -45, 2160, home, 2)).toEqual(home);
  });

  it("does not round a fractional percentage below the painted pixel cap", () => {
    const next = resizeBand({ pct: 12, pxCap: 100 }, 51, 1440, undefined, 4 / 3);
    expect(next).toEqual({ pct: 12.9, pxCap: 138 });
    expect(next.pct / 100 * 1440).toBeGreaterThanOrEqual(next.pxCap * 4 / 3);
  });
});

describe("landSupportShareFromPointerX", () => {
  // lands 500 wide (8px padding-left + half of the 984px grow room), then an 8px gap, then support 492 wide.
  const lands = { left: 0, right: 500 };
  const support = { left: 508, right: 1000 };
  it("returns the share whose lands right edge is under the pointer", () => {
    expect(landSupportShareFromPointerX(500, lands, support, 8)).toBeCloseTo(0.5, 5);
    expect(landSupportShareFromPointerX(746, lands, support, 8)).toBeCloseTo(0.75, 5);
    expect(landSupportShareFromPointerX(8, lands, support, 8)).toBeCloseTo(0, 5);
  });
  it("flips when support is the left cell", () => {
    const supportLeft = { left: 0, right: 492 };
    const landsRight = { left: 500, right: 1000 };
    expect(landSupportShareFromPointerX(492, landsRight, supportLeft, 8)).toBeCloseTo(0.5, 5);
    expect(landSupportShareFromPointerX(738, landsRight, supportLeft, 8)).toBeCloseTo(0.25, 5);
  });
  it("falls back to an even split for a degenerate region", () => {
    expect(landSupportShareFromPointerX(500, { left: 0, right: 0 }, { left: 0, right: 0 }, 8)).toBe(0.5);
  });
});

describe("ratioFromPointerX", () => {
  it("returns lands' share from the pointer position in the region", () => {
    // Region [200, 1000]: a pointer at 600 is exactly halfway.
    expect(ratioFromPointerX(600, 200, 1000)).toBeCloseTo(0.5, 5);
    // Three-quarters across ⇒ lands take 0.75 (support 0.25).
    expect(ratioFromPointerX(800, 200, 1000)).toBeCloseTo(0.75, 5);
  });

  it("is drift-free (depends only on absolute position, not a delta)", () => {
    // Same pointer X always yields the same ratio regardless of call history.
    expect(ratioFromPointerX(450, 200, 1000)).toEqual(ratioFromPointerX(450, 200, 1000));
  });

  it("falls back to an even split for a degenerate region", () => {
    expect(ratioFromPointerX(500, 600, 600)).toBe(0.5);
    expect(ratioFromPointerX(500, 700, 600)).toBe(0.5);
  });
});

describe("saved grid boundary", () => {
  let preferences = usePreferencesStore.getState();
  let stored: string | null;
  let height: PropertyDescriptor | undefined;

  beforeEach(() => {
    preferences = usePreferencesStore.getState();
    stored = localStorage.getItem("phase-preferences");
    height = Object.getOwnPropertyDescriptor(window, "innerHeight");
    Object.defineProperty(window, "innerHeight", { configurable: true, value: VH });
    act(() => usePreferencesStore.getState().resetFlexLayout());
  });

  afterEach(() => {
    cleanup();
    act(() => usePreferencesStore.setState(preferences, true));
    if (height) Object.defineProperty(window, "innerHeight", height);
    else Reflect.deleteProperty(window, "innerHeight");
    if (stored === null) localStorage.removeItem("phase-preferences");
    else localStorage.setItem("phase-preferences", stored);
  });

  function Rows() {
    const normal = useResolvedGridRows();
    const split = useResolvedSplitGridRows();
    return createElement("div", null,
      createElement("output", { "data-testid": "normal" }, normal),
      createElement("output", { "data-testid": "split" }, split),
    );
  }

  it.each([
    {
      name: "null top with custom bottom",
      side: "top",
      layout: { gridBands: { top: null, bottom: { pct: 30, pxCap: 240 } } },
      moveY: 550,
      track: { pct: 15, pxCap: 150 },
      sibling: { pct: 30, pxCap: 240 },
      normal: "minmax(0,min(15%,calc(150px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
      split: "0px 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
      homeNormal: "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
      homeSplit: "0px 1fr minmax(0,min(30%,calc(240px * var(--screen-scale, 1))))",
    },
    {
      name: "null bottom with custom top",
      side: "bottom",
      layout: { gridBands: { top: { pct: 8, pxCap: 60 }, bottom: null } },
      moveY: 450,
      track: { pct: 20, pxCap: 200 },
      sibling: { pct: 8, pxCap: 60 },
      normal: "minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(20%,calc(200px * var(--screen-scale, 1))))",
      split: "0px 1fr minmax(0,min(20%,calc(200px * var(--screen-scale, 1))))",
      homeNormal: "minmax(0,min(8%,calc(60px * var(--screen-scale, 1)))) 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
      homeSplit: "0px 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
    },
    {
      name: "null layout",
      side: "top",
      layout: null,
      moveY: 550,
      track: { pct: 15, pxCap: 150 },
      sibling: { pct: 18, pxCap: 150 },
      normal: "minmax(0,min(15%,calc(150px * var(--screen-scale, 1)))) 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
      split: "0px 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
      homeNormal: "minmax(0,min(12%,calc(100px * var(--screen-scale, 1)))) 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
      homeSplit: "0px 1fr minmax(0,min(18%,calc(150px * var(--screen-scale, 1))))",
    },
  ] as const)("resizes $name through the mounted splitter", async (test) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      state: { flexLayout: test.layout },
      version: usePreferencesStore.persist.getOptions().version,
    }));
    await act(async () => { await usePreferencesStore.persist.rehydrate(); });
    render(createElement(ZoneSplitter, { ...seam, side: test.side, size: test.side === "top" ? 100 : 150 }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    // Exercise editing before mounting the hooks: a resolver-only fallback must
    // still fail the actual move and exact stored-track assertions.
    fireEvent.pointerDown(separator, { pointerId: 1, clientY: 500 });
    fireEvent.pointerMove(separator, { pointerId: 1, clientY: test.moveY });
    const { flexLayout } = usePreferencesStore.getState();
    expect(flexLayout.gridBands[test.side]).toEqual(test.track);
    expect(flexLayout.gridBands[test.side === "top" ? "bottom" : "top"]).toEqual(test.sibling);
    expect(flexLayout.activePreset).toBe("custom");
    render(createElement(Rows));
    expect(screen.getByTestId("normal").textContent).toBe(test.normal);
    expect(screen.getByTestId("split").textContent).toBe(test.split);
    // Return to the starting boundary while both hooks are mounted, proving
    // that a subsequent real splitter move updates the rendered row strings.
    fireEvent.pointerMove(separator, { pointerId: 1, clientY: 500 });
    fireEvent.pointerUp(separator, { pointerId: 1, clientY: 500 });
    expect(screen.getByTestId("normal").textContent).toBe(test.homeNormal);
    expect(screen.getByTestId("split").textContent).toBe(test.homeSplit);
    expect(usePreferencesStore.getState().flexLayout.gridBands[
      test.side === "top" ? "bottom" : "top"
    ]).toEqual(test.sibling);
  });

  it("keeps following one drag when the portrait stack changes the available height", () => {
    const props = { ...seam, side: "bottom" as const, size: 150 };
    const view = render(createElement(ZoneSplitter, props));
    const grip = screen.getByRole("separator");
    Object.defineProperty(grip, "setPointerCapture", { value: vi.fn() });
    fireEvent.pointerDown(grip, { pointerId: 1, clientY: 500 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 450 });
    expect(usePreferencesStore.getState().flexLayout.gridBands.bottom.pxCap).toBe(200);
    view.rerender(createElement(ZoneSplitter, { ...props, size: 200, bandHeight: 1050 }));
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 425 });
    expect(usePreferencesStore.getState().flexLayout.gridBands.bottom.pxCap).toBe(225);
  });

  it("leaves saved intent alone at an unreachable floor and clamps a shrinking drag to the live minimum", () => {
    const props = { ...seam, side: "bottom" as const, size: 420, limits: { ...seam.limits, min: 420 } };
    const view = render(createElement(ZoneSplitter, props));
    const grip = screen.getByRole("separator");
    Object.defineProperty(grip, "setPointerCapture", { configurable: true, value: vi.fn() });
    const saved = () => usePreferencesStore.getState().flexLayout.gridBands.bottom;
    const original = saved();
    fireEvent.pointerDown(grip, { pointerId: 1, clientY: 500 });
    fireEvent.pointerMove(grip, { pointerId: 1, clientY: 400 });
    expect(saved()).toEqual(original);
    view.rerender(createElement(ZoneSplitter, { ...props, size: 160, limits: { ...seam.limits, min: 160 } }));
    fireEvent.pointerDown(grip, { pointerId: 2, clientY: 500 });
    fireEvent.pointerMove(grip, { pointerId: 2, clientY: 590 });
    expect(saved()).toEqual(original);
    fireEvent.pointerMove(grip, { pointerId: 2, clientY: 460 });
    expect(saved()).toEqual({ pct: 20, pxCap: 200 });
    fireEvent.pointerMove(grip, { pointerId: 2, clientY: 590 });
    expect(saved()).toEqual({ pct: 16, pxCap: 160 });
  });

  it("stores reference caps through a real 4K splitter drag, not doubled pixels", () => {
    const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
    try {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 3840 });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 2160 });
      const props = { ...seam, size: 200, bandHeight: 2160, side: "top" as const };
      const view = render(createElement(ZoneSplitter, props));
      const separator = screen.getByRole("separator");
      Object.defineProperties(separator, {
        setPointerCapture: { configurable: true, value: vi.fn() },
        releasePointerCapture: { configurable: true, value: vi.fn() },
      });
      fireEvent.pointerDown(separator, { pointerId: 1, clientY: 500 });
      fireEvent.pointerMove(separator, { pointerId: 1, clientY: 550 });
      fireEvent.pointerUp(separator, { pointerId: 1, clientY: 550 });
      expect(usePreferencesStore.getState().flexLayout.gridBands.top).toEqual({ pct: 11.6, pxCap: 125 });
      expect(usePreferencesStore.getState().flexLayout.gridBands.bottom).toEqual({ pct: 18, pxCap: 150 });
      view.rerender(createElement(ZoneSplitter, { ...props, size: 250, top: 550 }));
      fireEvent.pointerDown(separator, { pointerId: 2, clientY: 550 });
      fireEvent.pointerMove(separator, { pointerId: 2, clientY: 600 });
      fireEvent.pointerUp(separator, { pointerId: 2, clientY: 600 });
      expect(usePreferencesStore.getState().flexLayout.gridBands.top).toEqual({ pct: 13.9, pxCap: 150 });
    } finally {
      if (width) Object.defineProperty(window, "innerWidth", width);
      else Reflect.deleteProperty(window, "innerWidth");
    }
  });

  it("stops resizing when the pointer is cancelled, so a later move leaves the band alone", () => {
    render(createElement(ZoneSplitter, { ...seam, side: "top" }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    const before = usePreferencesStore.getState().flexLayout.gridBands.top;
    fireEvent.pointerDown(separator, { pointerId: 3, clientY: 500 });
    fireEvent.pointerMove(separator, { pointerId: 3, clientY: 530 });
    const dragged = usePreferencesStore.getState().flexLayout.gridBands.top;
    expect(dragged).not.toEqual(before);

    // The browser takes the touch over: only a cancel arrives, no pointerup.
    fireEvent.pointerCancel(separator, { pointerId: 3, clientY: 530 });
    fireEvent.pointerMove(separator, { pointerId: 3, clientY: 600 });
    expect(usePreferencesStore.getState().flexLayout.gridBands.top).toEqual(dragged);
  });

  it("keeps the active pointer resizing when a different pointer is cancelled, and stops when the active one is", () => {
    render(createElement(ZoneSplitter, { ...seam, side: "top" }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    const bands = () => usePreferencesStore.getState().flexLayout.gridBands.top;
    const before = bands();

    // A mouse presses the separator, then a pen presses it and becomes the drag's origin.
    fireEvent.pointerDown(separator, { pointerId: 4, pointerType: "mouse", clientY: 500 });
    fireEvent.pointerDown(separator, { pointerId: 5, pointerType: "pen", clientY: 520 });
    fireEvent.pointerMove(separator, { pointerId: 5, pointerType: "pen", clientY: 550 });
    const dragged = bands();
    expect(dragged).not.toEqual(before);

    // The mouse stream is cancelled; the pen's drag must carry on from its own origin.
    fireEvent.pointerCancel(separator, { pointerId: 4, pointerType: "mouse", clientY: 550 });
    fireEvent.pointerMove(separator, { pointerId: 5, pointerType: "pen", clientY: 580 });
    const carriedOn = bands();
    expect(carriedOn).not.toEqual(dragged);

    // Cancelling the pen itself ends the drag.
    fireEvent.pointerCancel(separator, { pointerId: 5, pointerType: "pen", clientY: 580 });
    fireEvent.pointerMove(separator, { pointerId: 5, pointerType: "pen", clientY: 650 });
    expect(bands()).toEqual(carriedOn);
  });

  it("ignores another pointer's move and release while the active one drags", () => {
    render(createElement(ZoneSplitter, { ...seam, side: "top" }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    const bands = () => usePreferencesStore.getState().flexLayout.gridBands.top;

    fireEvent.pointerDown(separator, { pointerId: 6, clientY: 500 });
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 530 });
    const dragged = bands();
    fireEvent.pointerMove(separator, { pointerId: 9, clientY: 650 });
    expect(bands(), "another pointer's move leaves the band alone").toEqual(dragged);
    fireEvent.pointerUp(separator, { pointerId: 9, clientY: 650 });
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 580 });
    expect(bands(), "another pointer's release leaves the drag running").not.toEqual(dragged);
  });

  it("ends the drag when the primary button is released while another is held", () => {
    render(createElement(ZoneSplitter, { ...seam, side: "top" }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    const bands = () => usePreferencesStore.getState().flexLayout.gridBands.top;

    fireEvent.pointerDown(separator, { pointerId: 6, clientY: 500 });
    const before = bands();
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 530, buttons: 3 });
    const dragged = bands();
    expect(dragged, "both buttons held still resizes").not.toEqual(before);
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 600, buttons: 2 });
    // Pressing the primary button again over the held one arrives as a move too: the ended drag does not come back.
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 620, buttons: 3 });
    expect(bands(), "moves after the release leave the band alone").toEqual(dragged);
  });

  it("stops on a lost pointer capture and ignores a secondary button's press", () => {
    render(createElement(ZoneSplitter, { ...seam, side: "top" }));
    const separator = screen.getByRole("separator");
    Object.defineProperties(separator, {
      setPointerCapture: { configurable: true, value: vi.fn() },
      releasePointerCapture: { configurable: true, value: vi.fn() },
    });
    const bands = () => usePreferencesStore.getState().flexLayout.gridBands.top;

    fireEvent.pointerDown(separator, { pointerId: 6, clientY: 500 });
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 530 });
    const dragged = bands();
    fireEvent.lostPointerCapture(separator, { pointerId: 6 });
    fireEvent.pointerMove(separator, { pointerId: 6, clientY: 600 });
    expect(bands(), "a move after the capture is lost leaves the band alone").toEqual(dragged);

    fireEvent(separator, new MouseEvent("pointerdown", { bubbles: true, button: 2, clientY: 500 }));
    expect(separator.setPointerCapture).toHaveBeenCalledTimes(1);
  });
});
