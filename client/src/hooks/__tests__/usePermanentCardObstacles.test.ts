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
    expect(result.current[0].kind).toBeUndefined();
  });

  it("measures the sibling badge in screen space and associates it with the card's grouped ids", () => {
    const shell = document.createElement("div");
    const pile = document.createElement("div");
    pile.dataset.permanentCard = "200";
    pile.dataset.groupedIds = "200 101";
    pile.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    const badge = document.createElement("button");
    badge.dataset.permanentCount = "";
    badge.getBoundingClientRect = () => new DOMRect(97, 184, 32, 19);
    shell.append(pile, badge);
    document.body.append(shell);

    const { result } = renderHook(() => usePermanentCardObstacles(true));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(2);
    expect(result.current).toContainEqual(expect.objectContaining({
      id: "200",
      ids: ["200", "101"],
      left: 97,
      top: 184,
      width: 32,
      height: 19,
      kind: "count-badge",
    }));
    expect(result.current.find((obstacle) => obstacle.kind === undefined)).toMatchObject({ left: 100, top: 200 });
  });

  it("does not associate a nested permanent's count with its host", () => {
    const pile = document.createElement("div");
    pile.dataset.permanentCard = "200";
    pile.dataset.groupedIds = "200 101";
    pile.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    const attached = document.createElement("div");
    attached.dataset.permanentCard = "201";
    attached.getBoundingClientRect = () => new DOMRect(122, 200, 60, 84);
    const badge = document.createElement("button");
    badge.dataset.permanentCount = "";
    badge.getBoundingClientRect = () => new DOMRect(119, 184, 32, 19);
    pile.append(attached, badge);
    document.body.append(pile);

    const { result } = renderHook(() => usePermanentCardObstacles(true));
    act(() => flushFrames(6));

    expect(result.current).toHaveLength(3);
    expect(result.current.filter(obstacle => obstacle.kind === "count-badge")).toEqual([
      expect.objectContaining({ id: "201", ids: ["201"] }),
    ]);
  });
});
