import { act, renderHook } from "@testing-library/react";
import { useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useNudgeYieldsToOpponentRows, type Box } from "../useNudgeYieldsToOpponentRows.ts";

/**
 * The hook's subscriptions, on a stand-in board. happy-dom lays nothing out and
 * its ResizeObserver never fires, so each element reports the rectangle a test
 * sets, and a test reports resizes itself. Its MutationObserver is real.
 *
 *   .contain-paint (board)
 *     grid (a Customize Layout band resize writes its style)
 *       pane > rows            an opponent's rows (data-opponent-rows)
 *     wrapper > rail > hint    the action rail and its first-run hint
 *
 * As on GamePage, the rail's draggable wrapper is the grid's sibling, so the
 * rail's path reaches the grid first as a child of the board.
 */
class ControlledResizeObserver implements ResizeObserver {
  static readonly instances = new Set<ControlledResizeObserver>();
  readonly observed = new Set<Element>();
  readonly callback: ResizeObserverCallback;

  constructor(callback: ResizeObserverCallback) {
    this.callback = callback;
    ControlledResizeObserver.instances.add(this);
  }

  observe(target: Element) {
    this.observed.add(target);
  }

  unobserve(target: Element) {
    this.observed.delete(target);
  }

  disconnect() {
    this.observed.clear();
  }
}

/** Notifies the observers watching `target`, as a browser does when it resizes. */
function reportResize(target: Element) {
  act(() => {
    for (const observer of ControlledResizeObserver.instances) {
      if (observer.observed.has(target)) observer.callback([], observer);
    }
  });
}

/** Lets the MutationObserver deliver its records. */
async function flushMutations() {
  await act(async () => {
    await Promise.resolve();
  });
}

const rects = new Map<Element, Box>();
/** The rail's untransformed size divisor: its rect over its offset size. */
let railScale = 1;
let viewportWidth = 1600;
let viewportHeight = 1200;

function element(attributes: Record<string, string> = {}, parent?: Element) {
  const node = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  parent?.appendChild(node);
  return node;
}

let board: HTMLElement;
let grid: HTMLElement;
let pane: HTMLElement;
let rows: HTMLElement;
let rail: HTMLElement;
let hint: HTMLElement | null;

// The hint is 50 px tall; with it the rail starts at y 200, without it at 250.
const HINT_HEIGHT = 50;
const RAIL = { left: 1200, right: 1580, bottom: 1100 };

function showHint(height = HINT_HEIGHT) {
  hint = element({ "data-rail-nudge": "flow" });
  rail.prepend(hint);
  rects.set(hint, { left: 1300, right: RAIL.right, top: 200, bottom: 200 + height * railScale });
  rects.set(rail, { ...RAIL, top: 200 });
}

function hideHint() {
  hint?.remove();
  hint = null;
  rects.set(rail, { ...RAIL, top: 200 + HINT_HEIGHT * railScale });
}

/**
 * GamePage's part on a split board: the hint is in the rail exactly while the
 * hook does not yield. Hidden, the rail starts at y 250.2, not 250: layout
 * rounding between the drawn rail and the one its footprint predicts.
 * `onDrawn` runs in the same commit, as a re-render that moves a card would.
 * A loop would never return to the test, so past 50 renders it throws.
 */
function useDrawnHint(onRender: () => void, onDrawn: (drawn: boolean) => void = () => {}) {
  const yields = useNudgeYieldsToOpponentRows("flow", "split");
  onRender();
  useLayoutEffect(() => {
    if (yields) {
      hint?.remove();
      hint = null;
      rects.set(rail, { ...RAIL, top: 250.2 });
    } else if (!hint) {
      showHint();
    }
    onDrawn(!yields);
  }, [yields, onDrawn]);
  return yields;
}

function moveRows(bottom: number) {
  rects.set(rows, { left: 0, right: 1600, top: 40, bottom });
}

beforeEach(() => {
  ControlledResizeObserver.instances.clear();
  vi.stubGlobal("ResizeObserver", ControlledResizeObserver);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const box = rects.get(this) ?? { left: 0, right: 0, top: 0, bottom: 0 };
    return {
      ...box, x: box.left, y: box.top, width: box.right - box.left, height: box.bottom - box.top,
      toJSON: () => box,
    } as DOMRect;
  });
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    const box = rects.get(this);
    return box ? (box.right - box.left) / (this === rail ? railScale : 1) : 0;
  });
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    const box = rects.get(this);
    return box ? (box.bottom - box.top) / (this === rail ? railScale : 1) : 0;
  });
  Object.defineProperty(document.documentElement, "clientWidth", { configurable: true, get: () => viewportWidth });
  Object.defineProperty(document.documentElement, "clientHeight", { configurable: true, get: () => viewportHeight });

  railScale = 1;
  viewportWidth = 1600;
  viewportHeight = 1200;
  board = element({ class: "contain-paint" }, document.body);
  grid = element({}, board);
  pane = element({}, grid);
  rows = element({ "data-opponent-rows": "" }, pane);
  const wrapper = element({}, board);
  rail = element({ "data-mobile-action-right": "" }, wrapper);
  showHint();
  // Rows end at y 150: 50 px of room above the hint.
  moveRows(150);
});

afterEach(() => {
  board.remove();
  rects.clear();
  Reflect.deleteProperty(document.documentElement, "clientWidth");
  Reflect.deleteProperty(document.documentElement, "clientHeight");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("useNudgeYieldsToOpponentRows subscriptions", () => {
  it("yields when a band resize moves the rows under the hint, with nothing resizing", async () => {
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(false);
    // The rail's path observes the grid's size first, as the board's child; the
    // rows' path must still subscribe to the grid's style.
    expect([...ControlledResizeObserver.instances].some((observer) => observer.observed.has(grid))).toBe(true);
    // Customize Layout writes the grid's rows; the rows move down 60 px at the same size.
    moveRows(210);
    grid.setAttribute("style", "grid-template-rows: 330px 1fr");
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("counts a split pane's cards, which have no rows viewport, and not the rest of their row", () => {
    // A split pane's row: marked for its cards only; no rows viewport anywhere.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    expect(document.querySelector("[data-opponent-rows], [data-opponent-rows-scroller]")).toBeNull();
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 100, right: 160, top: 60, bottom: 144 });
    // The row reaches into the hint's band; its card, at the left, does not.
    moveRows(210);
    const first = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // A card under the hint does.
    rects.set(card, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("counts a collapsed lands summary in a split pane's row, and not the rest of the row", () => {
    // A split pane's middle row holding only a collapsed lands summary: a button
    // standing in for its lands, with no permanent card in the row.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const summary = element({ "data-grouped-ids": "11 12 13" }, rows);
    rects.set(summary, { left: 100, right: 220, top: 150, bottom: 204 });
    // The row reaches into the hint's band; the summary, at the left, does not.
    moveRows(210);
    const first = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // The summary under the hint does.
    rects.set(summary, { left: 1380, right: 1500, top: 156, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(result.current).toBe(true);
  });

  for (const { dock, surface } of [
    // The inline dock's commander card: a button carrying only the object id.
    { dock: "inline", surface: { tag: "button", attributes: { "data-object-id": "163" } } },
    // The compact dock: a plain button, with no object or group marker.
    { dock: "compact", surface: { tag: "button", attributes: {} as Record<string, string> } },
  ]) it(`counts a split pane's ${dock} command dock, and not the rest of the row`, () => {
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const commandDock = element({ "data-command-dock": "opponent" }, rows);
    const button = document.createElement(surface.tag);
    for (const [name, value] of Object.entries(surface.attributes)) button.setAttribute(name, value);
    commandDock.appendChild(button);
    // The dock hugs its button, at the right of a row that reaches into the
    // hint's band.
    const place = (top: number) => {
      rects.set(commandDock, { left: 1500, right: 1548, top, bottom: top + 48 });
      rects.set(button, { left: 1500, right: 1548, top, bottom: top + 48 });
    };
    place(60);
    moveRows(210);
    const first = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // The dock under the hint does.
    place(162);
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("remeasures when a scroller on the rows' path scrolls", () => {
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(false);
    moveRows(210);
    act(() => {
      pane.dispatchEvent(new Event("scroll"));
    });
    expect(result.current).toBe(true);
  });

  it("stays yielded while hidden at one width and across a rail-scale change, and measures afresh when the width changes", async () => {
    moveRows(210);
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(true);
    // GamePage stops drawing the hint: the rail loses it and shrinks from the top.
    hideHint();
    await flushMutations();
    reportResize(rail);
    expect(result.current).toBe(true);
    // Repeated measures at the same width keep it yielded: no show/yield loop.
    for (let pass = 0; pass < 3; pass++) {
      act(() => window.dispatchEvent(new Event("resize")));
      expect(result.current).toBe(true);
    }
    // A Flex Layout scale is not a reflow: the remembered footprint still counts.
    railScale = 2;
    rects.set(rail, { ...RAIL, top: 300 });
    reportResize(rail);
    expect(result.current).toBe(true);
    railScale = 1;
    rects.set(rail, { ...RAIL, top: 250 });
    reportResize(rail);
    expect(result.current).toBe(true);

    // A wider viewport rewraps the hint: the footprint from the old width is dropped,
    // so the hint is drawn once and measured afresh.
    viewportWidth = 1800;
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(false);
    // Drawn at the new width it is 30 px tall, so the rail with it starts at y 220,
    // below the rows' bottom (210): it fits and stays.
    hint = element({ "data-rail-nudge": "flow" });
    rail.prepend(hint);
    rects.set(hint, { left: 1300, right: RAIL.right, top: 220, bottom: 250 });
    rects.set(rail, { ...RAIL, top: 220 });
    await flushMutations();
    expect(result.current).toBe(false);
    // Back to the narrow viewport: the shown hint rewraps to 50 px and yields again.
    viewportWidth = 1600;
    rects.set(hint, { left: 1300, right: RAIL.right, top: 200, bottom: 250 });
    rects.set(rail, { ...RAIL, top: 200 });
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(true);
  });

  it("measures afresh when the viewport height alone changes (an orientation turn at one width)", async () => {
    moveRows(210);
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(true);
    hideHint();
    await flushMutations();
    reportResize(rail);
    expect(result.current).toBe(true);
    // 1600 x 1200 to 1600 x 1700: portrait at the same width. The portrait rail
    // rules rewrap the hint, so the landscape footprint is dropped.
    viewportHeight = 1700;
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(false);
    // Drawn in portrait it is 30 px tall and fits below the rows.
    hint = element({ "data-rail-nudge": "flow" });
    rail.prepend(hint);
    rects.set(hint, { left: 1300, right: RAIL.right, top: 220, bottom: 250 });
    rects.set(rail, { ...RAIL, top: 220 });
    await flushMutations();
    expect(result.current).toBe(false);
    // Back to landscape: it rewraps to 50 px and yields again.
    viewportHeight = 1200;
    rects.set(hint, { left: 1300, right: RAIL.right, top: 200, bottom: 250 });
    rects.set(rail, { ...RAIL, top: 200 });
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(true);
  });

  it("keeps clear of a creature row's cards, not its empty space, and follows a card as it turns", async () => {
    // The opponent's creature row spans the board and reaches into the hint's
    // band (y 200-250); its one card sits far to the left.
    const creatures = element({ "data-opponent-cards": "" }, pane);
    rects.set(creatures, { left: 0, right: 1600, top: 150, bottom: 240 });
    const card = element({ "data-permanent-card": "card-1" }, creatures);
    rects.set(card, { left: 100, right: 160, top: 150, bottom: 234 });
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(false);
    // A card in the hint's column, clear of it: bottom 196.
    rects.set(card, { left: 1400, right: 1460, top: 112, bottom: 196 });
    reportResize(creatures);
    expect(result.current).toBe(false);
    // It taps: only its own transform is written; nothing resizes. Turned, its
    // corners reach y 205, over the hint.
    rects.set(card, { left: 1392, right: 1468, top: 103, bottom: 205 });
    card.setAttribute("style", "transform: rotate(17deg)");
    await flushMutations();
    expect(result.current).toBe(true);
    // It untaps: clear again, and the hint returns.
    rects.set(card, { left: 1400, right: 1460, top: 112, bottom: 196 });
    card.setAttribute("style", "transform: none");
    await flushMutations();
    expect(result.current).toBe(false);
  });

  it("keeps clear of a decoration that mounts inside a card and reaches past it, with nothing resizing", async () => {
    // A creature row's card, clear of the hint's band (y 200-250).
    const creatures = element({ "data-opponent-cards": "" }, pane);
    rects.set(creatures, { left: 0, right: 1600, top: 100, bottom: 190 });
    const card = element({ "data-permanent-card": "card-1" }, creatures);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    const { result } = renderHook(() => useNudgeYieldsToOpponentRows("flow", "focused"));
    expect(result.current).toBe(false);
    // An exile ghost mounts inside the card, 20 px below and right of it: no
    // element resizes or restyles, and the ghost reaches into the band.
    const ghost = document.createElement("div");
    rects.set(ghost, { left: 1420, right: 1480, top: 120, bottom: 204 });
    act(() => {
      card.appendChild(ghost);
    });
    await flushMutations();
    expect(result.current).toBe(true);
    // An element that paints nothing (a hidden tooltip anchor) never counts.
    act(() => {
      ghost.remove();
    });
    await flushMutations();
    expect(result.current).toBe(false);
    const hidden = document.createElement("span");
    rects.set(hidden, { left: 1420, right: 1420, top: 230, bottom: 230 });
    act(() => {
      card.appendChild(hidden);
    });
    await flushMutations();
    expect(result.current).toBe(false);
  });

  it("stays yielded when a card's edge lies between the drawn band and the one predicted hidden", async () => {
    // A split pane's card whose bottom (y 200.1) lies between the drawn hint's
    // band (from y 200) and the one predicted while hidden: layout rounding puts
    // the hidden rail at y 250.2, so that band starts at 200.2.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 116.1, bottom: 200.1 });
    let renders = 0;
    const { result } = renderHook(() => useDrawnHint(() => {
      renders += 1;
      if (renders > 50) throw new Error("the hint went back and forth");
    }));
    await flushMutations();
    await flushMutations();
    expect(result.current).toBe(true);
    expect(hint).toBeNull();
    const settled = renders;
    // Remeasures keep it yielded without drawing the hint again.
    act(() => window.dispatchEvent(new Event("resize")));
    reportResize(rail);
    card.setAttribute("style", "transform: none");
    await flushMutations();
    expect(result.current).toBe(true);
    expect(renders).toBe(settled);
    // The card moves clear: the hint returns and stays.
    rects.set(card, { left: 1400, right: 1460, top: 106, bottom: 190 });
    card.setAttribute("style", "transform: translateY(-10px)");
    await flushMutations();
    expect(result.current).toBe(false);
    expect(hint).not.toBeNull();
  });

  it("yields at once when drawing the hint re-renders a card under it, and does not go back and forth", async () => {
    // A card that a re-render moves: under the hint's band while it is drawn
    // (bottom 205), clear of it while it is hidden (bottom 190).
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    const place = (drawn: boolean) => {
      const bottom = drawn ? 205 : 190;
      rects.set(card, { left: 1400, right: 1460, top: bottom - 84, bottom });
      card.setAttribute("style", `transform: translateY(${bottom}px)`);
    };
    place(true);
    let renders = 0;
    const onRender = () => {
      renders += 1;
      if (renders > 50) throw new Error("the hint went back and forth");
    };
    const { result } = renderHook(() => useDrawnHint(onRender, place));
    await flushMutations();
    await flushMutations();
    // Hidden it reads clear and is drawn; drawn it covers the card and yields
    // in the same measure. It ends yielded, never left over the card.
    expect(result.current).toBe(true);
    expect(hint).toBeNull();
    expect(renders).toBeLessThan(8);
  });

  it("measures afresh when the board layout switches, before any observer fires", () => {
    const { result, rerender } = renderHook(({ layout }) => useNudgeYieldsToOpponentRows("flow", layout), {
      initialProps: { layout: "focused" },
    });
    expect(result.current).toBe(false);
    // The switched board's rows sit lower; no element reports a change.
    moveRows(210);
    rerender({ layout: "split" });
    expect(result.current).toBe(true);
  });

  it("stops observing when the hint is no longer wanted or the page unmounts", async () => {
    const removeListener = vi.spyOn(document, "removeEventListener");
    const { result, rerender, unmount } = renderHook(({ wanted }) => useNudgeYieldsToOpponentRows(wanted, "focused"), {
      initialProps: { wanted: "flow" as string | null },
    });
    expect([...ControlledResizeObserver.instances].some((observer) => observer.observed.has(grid))).toBe(true);
    rerender({ wanted: null });
    expect(result.current).toBe(false);
    expect([...ControlledResizeObserver.instances].every((observer) => observer.observed.size === 0)).toBe(true);
    expect(removeListener).toHaveBeenCalledWith("scroll", expect.any(Function), { capture: true });
    rerender({ wanted: "flow" });
    unmount();
    expect([...ControlledResizeObserver.instances].every((observer) => observer.observed.size === 0)).toBe(true);
  });
});
