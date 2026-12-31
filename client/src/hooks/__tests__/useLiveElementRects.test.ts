import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { MAX_MEASURE_FRAMES, useLiveElementRects } from "../useLiveElementRects.ts";
import { outlined } from "../useLiveElementRects.ts";

describe("useLiveElementRects", () => {
  it("preserves a custom outline but not a clipped band's outline", () => {
    const card = document.createElement("div");
    Object.defineProperty(card, "offsetWidth", { value: 60 });
    Object.defineProperty(card, "offsetHeight", { value: 84 });
    card.style.transform = "matrix(0, 1, -1, 0, 0, 0)";
    card.getBoundingClientRect = () => new DOMRect(100, 100, 84, 60);
    document.body.append(card);
    const anchors = new Map([["card", [card]]]);
    const { result, rerender } = renderHook(({ clipped }) =>
      useLiveElementRects(anchors, element => clipped
        ? { left: 100, top: 110, width: 84, height: 20 }
        : outlined(element, element.getBoundingClientRect())), { initialProps: { clipped: false } });
    act(() => flushFrames(1));
    expect(result.current.get("card")?.outline).toEqual({ width: 60, height: 84, angleDeg: 90 });
    rerender({ clipped: true });
    act(() => { document.dispatchEvent(new Event("transitionrun")); flushFrames(1); });
    expect(result.current.get("card")).toMatchObject({ top: 110, height: 20 });
    expect(result.current.get("card")?.outline).toBeUndefined();
  });

  it("keeps a reference anchor attached through a long, initially stationary native move", () => {
    const card = document.createElement("div");
    let left = 20;
    card.getBoundingClientRect = () => new DOMRect(left, 100, 60, 84);
    document.body.append(card);
    let running = true;
    const previous = document.getAnimations;
    document.getAnimations = () => running
      ? [{ playState: "running", effect: { getComputedTiming: () => ({ endTime: 6000 }) } } as Animation] : [];
    try {
      const { result } = renderHook(() => useLiveElementRects(new Map([["trigger", [card]]])));
      act(() => flushFrames(60));
      left = 240;
      act(() => flushFrames(1));
      expect(result.current.get("trigger")?.left).toBe(240);
      running = false;
      act(() => flushFrames(6));
      expect(frames.size).toBe(0);
    } finally {
      document.getAnimations = previous;
    }
  });
  it("parks at a hard ceiling when a finite animation never reports completion", () => {
    const card = document.createElement("div");
    card.getBoundingClientRect = () => new DOMRect(20, 100, 60, 84);
    document.body.append(card);
    const previous = document.getAnimations;
    document.getAnimations = () => [{ playState: "running", effect: { getComputedTiming: () => ({ endTime: 6000 }) } } as Animation];
    try {
      renderHook(() => useLiveElementRects(new Map([["card", [card]]])));
      act(() => flushFrames(MAX_MEASURE_FRAMES + 10));
      expect(frames.size).toBe(0);
    } finally {
      document.getAnimations = previous;
    }
  });

  it("adds no observers or frame callbacks for 400 idle permanents", () => {
    const resize = vi.fn();
    const mutations = vi.fn();
    vi.stubGlobal("ResizeObserver", resize);
    vi.stubGlobal("MutationObserver", mutations);
    for (let id = 0; id < 400; id++) {
      const card = document.createElement("div");
      card.dataset.objectId = String(id);
      document.body.append(card);
    }
    const { result } = renderHook(() => useLiveElementRects(new Map()));
    expect(result.current.size).toBe(0);
    expect(resize).not.toHaveBeenCalled();
    expect(mutations).not.toHaveBeenCalled();
    expect(frames.size).toBe(0);
  });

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
    // happy-dom has no layout; this hook only wakes from the observers it sets
    // up, and the tests drive those signals by dispatching real events.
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

  it("falls back to the seat plate when the card surface has no layout box", () => {
    const hiddenCard = document.createElement("div");
    hiddenCard.dataset.cardSurface = "";
    hiddenCard.getBoundingClientRect = () => new DOMRect(0, 0, 0, 0);
    const seatPlate = document.createElement("div");
    seatPlate.dataset.seatPlate = "";
    seatPlate.getBoundingClientRect = () => new DOMRect(300, 400, 120, 48);
    document.body.append(hiddenCard, seatPlate);

    const anchors = new Map([["seat", ["[data-card-surface]", "[data-seat-plate]"]]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(1));
    expect(result.current.get("seat")).toEqual({ left: 300, top: 400, width: 120, height: 48 });

    // The board is still, so the loop must park instead of polling forever.
    act(() => flushFrames(6));
    expect(frames.size).toBe(0);
  });

  it("skips a card scrolled out of its grid and uses the next anchor", () => {
    const grid = document.createElement("div");
    grid.style.overflowY = "auto";
    grid.getBoundingClientRect = () => new DOMRect(0, 100, 400, 100);
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    card.getBoundingClientRect = () => new DOMRect(20, 260, 60, 84);
    grid.append(card);
    const seatPlate = document.createElement("div");
    seatPlate.dataset.seatPlate = "";
    seatPlate.getBoundingClientRect = () => new DOMRect(300, 400, 120, 48);
    document.body.append(grid, seatPlate);

    const anchors = new Map([["card", ['[data-object-id="1"]', "[data-seat-plate]"]]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(1));
    expect(result.current.get("card")?.left).toBe(300);
  });

  it("follows a row that starts and then stops scrolling while its card stays mounted", async () => {
    // The creature row turns its own overflow on when it is too short for its
    // cards and off again when it grows, keeping the same card elements.
    const row = document.createElement("div");
    row.getBoundingClientRect = () => new DOMRect(0, 100, 400, 100);
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    card.getBoundingClientRect = () => new DOMRect(20, 260, 60, 84);
    row.append(card);
    const seatPlate = document.createElement("div");
    seatPlate.dataset.seatPlate = "";
    seatPlate.getBoundingClientRect = () => new DOMRect(300, 400, 120, 48);
    document.body.append(row, seatPlate);
    const anchors = new Map([["card", ['[data-object-id="1"]', "[data-seat-plate]"]]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));
    act(() => flushFrames(1));
    expect(result.current.get("card")?.left).toBe(20);

    // The row starts scrolling: the card below its box is hidden, so the arrow
    // moves to the seat, as a fresh measurement would.
    await act(async () => {
      row.style.overflowY = "auto";
      await Promise.resolve();
      flushFrames(2);
    });
    expect(result.current.get("card")?.left).toBe(300);

    // It stops scrolling: the card shows again and takes the arrow back.
    await act(async () => {
      row.style.overflowY = "";
      await Promise.resolve();
      flushFrames(2);
    });
    expect(result.current.get("card")?.left).toBe(20);
  });

  it.each(["pile", "seat"] as const)("falls back from a fully clipped drawer card to its %s", (fallback) => {
    const drawer = document.createElement("div");
    drawer.dataset.cardSwingClip = "";
    drawer.style.overflowY = "auto";
    drawer.getBoundingClientRect = () => new DOMRect(0, 100, 400, 100);
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.append(drawer);
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    let cardTop = 260;
    card.getBoundingClientRect = () => new DOMRect(20, cardTop, 60, 84);
    drawer.append(card);
    const pile = document.createElement("button");
    pile.dataset.groupedIds = "1 2";
    pile.getBoundingClientRect = () => fallback === "pile"
      ? new DOMRect(250, 300, 80, 24) : new DOMRect();
    const seat = document.createElement("div");
    seat.dataset.playerHud = "1";
    seat.getBoundingClientRect = () => new DOMRect(300, 400, 120, 48);
    document.body.append(dialog, pile, seat);
    const anchors = new Map([["card", ['[data-object-id="1"]', '[data-grouped-ids~="1"]', '[data-player-hud="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));
    act(() => flushFrames(1));
    expect(result.current.get("card")).toMatchObject(fallback === "pile"
      ? { left: 250, top: 300, width: 80, height: 24 }
      : { left: 300, top: 400, width: 120, height: 48 });
    cardTop = 190;
    act(() => { window.dispatchEvent(new Event("scroll")); flushFrames(1); });
    expect(result.current.get("card")).toEqual({ left: 20, top: 190, width: 60, height: 10 });
  });

  it("keeps fully clipped board row anchors pinned to the row edge", () => {
    const row = document.createElement("div");
    row.dataset.opponentRowsScroller = "";
    row.style.overflowY = "auto";
    row.getBoundingClientRect = () => new DOMRect(0, 100, 400, 100);
    const card = document.createElement("div");
    card.getBoundingClientRect = () => new DOMRect(20, 260, 60, 84);
    row.append(card);
    document.body.append(row);
    const { result } = renderHook(() => useLiveElementRects(new Map([["card", [card]]])));
    act(() => flushFrames(1));
    expect(result.current.get("card")).toEqual({ left: 20, top: 200, width: 60, height: 0, outline: undefined });
  });

  it("resolves a shared defending seat selector once per frame and refreshes it next frame", () => {
    const seat = document.createElement("div");
    seat.dataset.playerHud = "1";
    seat.getBoundingClientRect = () => new DOMRect(300, 400, 120, 48);
    document.body.append(seat);
    const selector = '[data-player-hud="1"]';
    const query = vi.spyOn(document, "querySelectorAll");
    const anchors = new Map(Array.from({ length: 80 }, (_, id) => [`attack-${id}`, [selector]]));
    const { result } = renderHook(() => useLiveElementRects(anchors));
    act(() => flushFrames(1));
    expect(query.mock.calls.filter(([value]) => value === selector)).toHaveLength(1);
    expect(result.current.size).toBe(80);
    expect(result.current.get("attack-79")).toMatchObject({ left: 300 });
    seat.remove();
    const replacement = document.createElement("div");
    replacement.dataset.playerHud = "1";
    replacement.getBoundingClientRect = () => new DOMRect(500, 400, 120, 48);
    document.body.append(replacement);
    query.mockClear();
    act(() => flushFrames(1));
    expect(query.mock.calls.filter(([value]) => value === selector)).toHaveLength(1);
    expect(result.current.get("attack-79")).toMatchObject({ left: 500 });
  });

  it("cuts a partly scrolled card to what shows, in both directions, until it scrolls back", () => {
    const grid = document.createElement("div");
    grid.style.overflow = "auto";
    grid.style.overflowX = "auto";
    grid.style.overflowY = "auto";
    grid.getBoundingClientRect = () => new DOMRect(40, 100, 400, 100);
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    let cardRect = new DOMRect(10, 190, 60, 84);
    card.getBoundingClientRect = () => cardRect;
    grid.append(card);
    document.body.append(grid);

    const anchors = new Map([["card", ['[data-object-id="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(6));
    expect(result.current.get("card")).toEqual({ left: 40, top: 190, width: 30, height: 10 });

    cardRect = new DOMRect(60, 110, 60, 84);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(result.current.get("card")).toEqual({ left: 60, top: 110, width: 60, height: 84 });
  });

  it("describes a tilted card's own box so an arrow meets its turned edge", () => {
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    Object.defineProperty(card, "offsetWidth", { configurable: true, value: 60 });
    Object.defineProperty(card, "offsetHeight", { configurable: true, value: 84 });
    // Tapped 90°: the screen bounds are 84×60 while the card itself stays 60×84.
    card.getBoundingClientRect = () => new DOMRect(20, 30, 84, 60);
    const pile = document.createElement("div");
    pile.style.transform = "matrix(0, 1, -1, 0, 0, 0)";
    pile.append(card);
    document.body.append(pile);

    const anchors = new Map([["card", ['[data-object-id="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(1));
    expect(result.current.get("card")).toEqual({
      left: 20,
      top: 30,
      width: 84,
      height: 60,
      outline: { width: 60, height: 84, angleDeg: 90 },
    });
  });

  it("takes the first visible match, in selector order rather than document order", () => {
    const summary = document.createElement("div");
    summary.dataset.groupedIds = "1";
    summary.getBoundingClientRect = () => new DOMRect(10, 10, 60, 84);
    const hidden = document.createElement("div");
    hidden.dataset.objectId = "1";
    hidden.getBoundingClientRect = () => new DOMRect(0, 0, 0, 0);
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    card.getBoundingClientRect = () => new DOMRect(200, 120, 60, 84);
    document.body.append(summary, hidden, card);

    const anchors = new Map([["card", ['[data-object-id="1"]', '[data-grouped-ids~="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(1));
    expect(result.current.get("card")?.left).toBe(200);
  });

  it("stops observing a replaced anchor", () => {
    const unobserved: Element[] = [];
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve(element: Element) {
        unobserved.push(element);
      }
      disconnect() {}
    });
    const place = () => {
      const card = document.createElement("div");
      card.dataset.objectId = "1";
      card.getBoundingClientRect = () => new DOMRect(20, 30, 60, 84);
      document.body.append(card);
      return card;
    };
    const first = place();
    const anchors = new Map([["card", ['[data-object-id="1"]']]]);
    renderHook(() => useLiveElementRects(anchors));
    act(() => flushFrames(6));

    first.remove();
    place();
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(unobserved).toEqual([first]);
  });

  it("follows a scroll that moves an anchor after the loop has settled", () => {
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    let left = 20;
    card.getBoundingClientRect = () => new DOMRect(left, 30, 60, 84);
    document.body.append(card);

    const anchors = new Map([["card", ['[data-object-id="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(6));
    expect(result.current.get("card")?.left).toBe(20);
    expect(frames.size).toBe(0);

    left = 140;
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(result.current.get("card")?.left).toBe(140);
  });

  it("keeps measuring through a transition, then parks", () => {
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    let left = 10;
    card.getBoundingClientRect = () => new DOMRect(left, 30, 60, 84);
    document.body.append(card);

    const anchors = new Map([["card", ['[data-object-id="1"]']]]);
    const { result } = renderHook(() => useLiveElementRects(anchors));

    act(() => flushFrames(6));
    expect(frames.size).toBe(0);

    left = 60;
    act(() => {
      document.dispatchEvent(new Event("transitionrun"));
      flushFrames(1);
    });
    expect(result.current.get("card")?.left).toBe(60);

    left = 90;
    act(() => flushFrames(1));
    expect(result.current.get("card")?.left).toBe(90);

    // The animated-settle ceiling, not the three-frame still-board bound, is
    // what ends a transition sweep.
    act(() => flushFrames(60));
    expect(frames.size).toBe(0);
  });
});

describe("outlined", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  function turnedCard(): HTMLElement {
    const card = document.createElement("div");
    Object.defineProperty(card, "offsetWidth", { configurable: true, value: 60 });
    Object.defineProperty(card, "offsetHeight", { configurable: true, value: 84 });
    document.body.append(card);
    card.style.transform = "matrix(0, 1, -1, 0, 0, 0)";
    return card;
  }

  it("reuses a card's turned outline while a scroll only moves it", () => {
    const card = turnedCard();
    const first = outlined(card, { left: 10, top: 20, width: 84, height: 60 });
    expect(first.outline?.angleDeg).toBeCloseTo(90);
    const styles = vi.spyOn(window, "getComputedStyle");

    // Scrolled 200px down: same size, same transform, so no style is read again.
    const moved = outlined(card, { left: 10, top: 220, width: 84, height: 60 });

    expect(styles).not.toHaveBeenCalled();
    expect(moved).toEqual({ left: 10, top: 220, width: 84, height: 60, outline: first.outline });
  });

  it("measures the outline again when the card turns back", () => {
    const card = turnedCard();
    outlined(card, { left: 10, top: 20, width: 84, height: 60 });

    card.style.transform = "none";
    const upright = outlined(card, { left: 22, top: 8, width: 60, height: 84 });

    expect(upright.outline).toBeUndefined();
  });
});
