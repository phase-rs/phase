import { act, cleanup, render, renderHook, screen } from "@testing-library/react";
import { createElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { GroupedPermanentDisplay } from "../../components/board/GroupedPermanent.tsx";
import { useGameStore } from "../../stores/gameStore.ts";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { groupByName } from "../../viewmodel/battlefieldProps.ts";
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

  it("measures a staggered fan's count against only its first card", () => {
    const bears = [200, 201, 202].map((id) => gameObjectFactory.withId(id).onBattlefield()
      .creature().named("Grizzly Bears").withCost(["Green"], 1).colored("Green")
      .build({ card_id: 4, card_types: { subtypes: ["Bear"] } }));
    const [group] = groupByName(bears, undefined, undefined, undefined, false);
    const previous = useGameStore.getState();
    useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1).withObjects(...bears).build() });
    try {
      render(createElement(GroupedPermanentDisplay, {
        group, rowType: "creatures", renderMode: "staggered", onExpand: vi.fn(),
      }));
      const badge = screen.getByRole("button", { name: "Expand Grizzly Bears group" });
      vi.spyOn(badge, "getBoundingClientRect").mockReturnValue(new DOMRect(177, 86, 32, 19));

      const { result } = renderHook(() => usePermanentCardObstacles(true));
      act(() => flushFrames(6));

      expect(result.current.filter(({ kind }) => kind === "count-badge")).toEqual([
        expect.objectContaining({ id: "200", ids: ["200"], left: 177, top: 86, width: 32, height: 19 }),
      ]);
    } finally {
      cleanup();
      useGameStore.setState(previous);
    }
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
