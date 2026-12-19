import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePermanentCardObstacles } from "../usePermanentCardObstacles.ts";

describe("usePermanentCardObstacles", () => {
  let frames: Map<number, FrameRequestCallback>;
  let nextFrameId: number;

  function flushFrames(count: number) {
    for (let index = 0; index < count; index++) {
      const pending = [...frames.entries()];
      frames.clear();
      for (const [, callback] of pending) callback(performance.now());
    }
  }

  beforeEach(() => {
    frames = new Map();
    nextFrameId = 1;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = nextFrameId;
      nextFrameId += 1;
      frames.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
  });

  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("carries the representative and every grouped member id a card stands for", () => {
    const pile = document.createElement("div");
    pile.dataset.permanentCard = "200";
    pile.dataset.groupedIds = "200 101 102";
    pile.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    document.body.append(pile);

    const { result } = renderHook(() => usePermanentCardObstacles(true));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(1);
    expect(result.current[0]).toMatchObject({
      id: "200",
      ids: ["200", "101", "102"],
      left: 100,
      top: 200,
      width: 60,
      height: 84,
    });
    expect(result.current[0].countBand).toBeUndefined();
  });

  it("measures the viewer bottom row's sibling overhang badge as its own protected obstacle", () => {
    const shell = document.createElement("div");
    const pile = document.createElement("div");
    pile.dataset.permanentCard = "200";
    pile.dataset.groupedIds = "200 101";
    pile.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    const overhang = document.createElement("button");
    overhang.dataset.pileCountButton = "";
    overhang.dataset.pileCountOverhang = "";
    overhang.getBoundingClientRect = () => new DOMRect(88, 188, 32, 32);
    shell.append(pile, overhang);
    document.body.append(shell);

    const { result } = renderHook(() => usePermanentCardObstacles(true));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(2);
    expect(result.current).toContainEqual(expect.objectContaining({
      id: "200",
      ids: ["200", "101"],
      left: 88,
      top: 188,
      width: 32,
      height: 32,
      countBand: { left: 0, top: 0, right: 1, bottom: 1 },
      // The badge stays protected when the card body is an excluded endpoint.
      countOnly: true,
    }));
    // The card body itself still follows the endpoint exclusion.
    expect(result.current.find((obstacle) => obstacle.countOnly !== true)?.countOnly).toBeUndefined();
  });

  it("carries a collapsed pile's count badge as a band in the card frame", () => {
    const pile = document.createElement("div");
    pile.dataset.permanentCard = "200";
    pile.dataset.groupedIds = "200 101";
    pile.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    const badge = document.createElement("div");
    badge.dataset.pileCount = "";
    // Its drawn place: the top-left of the card's art.
    badge.getBoundingClientRect = () => new DOMRect(104, 214, 18, 16);
    pile.append(badge);
    document.body.append(pile);

    const { result } = renderHook(() => usePermanentCardObstacles(true));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(1);
    const band = result.current[0].countBand;
    expect(band).toBeDefined();
    expect(band?.left).toBeCloseTo((104 - 100) / 60, 6);
    expect(band?.top).toBeCloseTo((214 - 200) / 84, 6);
    expect(band?.right).toBeCloseTo((104 + 18 - 100) / 60, 6);
    expect(band?.bottom).toBeCloseTo((214 + 16 - 200) / 84, 6);
  });
});
