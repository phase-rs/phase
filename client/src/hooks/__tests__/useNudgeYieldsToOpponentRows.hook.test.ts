import { act, render, renderHook } from "@testing-library/react";
import { createElement, useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ResizeHandle } from "../../components/flexlayout/ResizeHandle.tsx";
import { LoyaltyBadge } from "../../components/ui/LoyaltyBadge.tsx";
import { useFittingRailNudge, type Box } from "../useNudgeYieldsToOpponentRows.ts";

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
/** The `content` of an element's `::before`/`::after`, as a browser would compute it. */
const generatedContent = new Map<Element, Record<string, string>>();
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
  const yields = useNudgeYieldsToCards("flow", "split");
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
  // The test DOM (happy-dom) computes no pseudo-elements: a test's generated
  // content stands in.
  const elementStyle = window.getComputedStyle.bind(window);
  vi.spyOn(window, "getComputedStyle").mockImplementation((target: Element, pseudo?: string | null) => {
    if (!pseudo) return elementStyle(target);
    const content = generatedContent.get(target)?.[pseudo] ?? "none";
    return { getPropertyValue: (property: string) => (property === "content" ? content : "") } as CSSStyleDeclaration;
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
  generatedContent.clear();
  Reflect.deleteProperty(document.documentElement, "clientWidth");
  Reflect.deleteProperty(document.documentElement, "clientHeight");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** One wanted hint: whether it yields. */
function useNudgeYieldsToCards(wanted: string | null, boardLayout: string): boolean {
  const shown = useFittingRailNudge(wanted === null ? [] : [wanted], boardLayout);
  return wanted !== null && shown === null;
}

describe("useNudgeYieldsToCards subscriptions", () => {
  it("yields when a band resize moves the rows under the hint, with nothing resizing", async () => {
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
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
    const first = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // A card under the hint does.
    rects.set(card, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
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
    const first = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // The summary under the hint does.
    rects.set(summary, { left: 1380, right: 1500, top: 156, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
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
    const first = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // The dock under the hint does.
    place(162);
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("reads the still copy of a seat being measured again, not the hidden seat", () => {
    rows.removeAttribute("data-opponent-rows");
    const held = element({ "data-seat-held": "" }, rows);
    const live = element({ "data-opponent-cards": "" }, held);
    const card = element({ "data-permanent-card": "7" }, live);
    const copy = element({ "data-opponent-cards": "" }, rows);
    const still = element({ "data-board-surface": "" }, copy);
    const underHint = { left: 1400, right: 1460, top: 126, bottom: 210 };
    const clear = { left: 100, right: 160, top: 60, bottom: 144 };
    // Only the hidden seat's card is under the hint: nothing painted is.
    rects.set(card, underHint);
    rects.set(still, clear);
    const first = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(first.result.current).toBe(false);
    first.unmount();
    // The copy's card under the hint: that is on screen.
    rects.set(card, clear);
    rects.set(still, underHint);
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("remeasures when a scroller on the rows' path scrolls", () => {
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
    expect(result.current).toBe(false);
    moveRows(210);
    act(() => {
      pane.dispatchEvent(new Event("scroll"));
    });
    expect(result.current).toBe(true);
  });

  it("stays yielded while hidden at one width and across a rail-scale change, and measures afresh when the width changes", async () => {
    moveRows(210);
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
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
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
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
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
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
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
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
    // An element with an empty box (a hidden tooltip anchor) never counts.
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

  it("does not count a card veiled with visibility, and yields once the same card is revealed", async () => {
    // A split pane's card under the hint's band (y 200-250), veiled while its
    // flight stands in for it: it keeps its box but paints nothing. Its exile
    // ghost, inside it, inherits the veil.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const ghost = element({}, card);
    rects.set(ghost, { left: 1420, right: 1480, top: 146, bottom: 230 });
    card.style.visibility = "hidden";
    expect(getComputedStyle(ghost).visibility).toBe("hidden");
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    // The flight lands and the card is revealed where it was: the hint yields.
    card.style.visibility = "";
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("does not count a veiled exile ghost reaching past a card that is clear of the hint", async () => {
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    // The ghost reaches 20 px past the card, into the band, veiled on its own.
    const ghost = element({}, card);
    rects.set(ghost, { left: 1420, right: 1480, top: 120, bottom: 204 });
    ghost.style.visibility = "hidden";
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    ghost.style.visibility = "";
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("counts a child that sets visibility: visible inside a veiled card, and not one collapsed", async () => {
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    // A veiled card under the band, holding a child that shows itself there.
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 126, bottom: 210 });
    card.style.visibility = "hidden";
    const child = element({}, card);
    rects.set(child, { left: 1400, right: 1460, top: 126, bottom: 210 });
    expect(getComputedStyle(child).visibility).toBe("hidden");
    child.style.visibility = "visible";
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
    child.style.visibility = "collapse";
    await flushMutations();
    expect(result.current).toBe(false);
  });

  it("does not count a group's layout wrappers while its card is veiled, and yields once it is revealed", async () => {
    // A collapsed group as GroupedPermanent draws it (GroupedPermanent.tsx:285):
    // a surface wrapper and a ring wrapper laid out from the card, both
    // card-sized, under the band. Its ×N button and badges are positioned over
    // the wrapper (absolute), the button at the left, clear of the band.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const group = element({ "data-board-surface": "" }, rows);
    const ring = element({}, group);
    const card = element({ "data-permanent-card": "7", "data-grouped-ids": "7 8 9" }, ring);
    const expand = document.createElement("button");
    expand.textContent = "×3";
    expand.style.position = "absolute";
    group.appendChild(expand);
    const badges = element({}, group);
    badges.style.position = "absolute";
    for (const box of [group, ring, card]) rects.set(box, { left: 1400, right: 1460, top: 126, bottom: 210 });
    rects.set(expand, { left: 1388, right: 1420, top: 114, bottom: 146 });
    card.style.visibility = "hidden";
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    card.style.visibility = "";
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("does not count a staggered group's layout spacer while its cards are veiled, and yields once one is revealed", async () => {
    // A staggered group as GroupedPermanent draws it (GroupedPermanent.tsx:355):
    // a surface padded for the stagger, its two faces positioned (absolute) 12 px
    // apart, an `invisible` spacer sized to one card as its only child in the
    // flow, and its ×N button positioned at the top left, clear of the band.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const group = element({ "data-board-surface": "" }, rows);
    const faces = [0, 1].map((i) => {
      const face = element({}, group);
      face.style.position = "absolute";
      const card = element({ "data-permanent-card": String(7 + i) }, face);
      for (const box of [face, card]) rects.set(box, { left: 1400 + 12 * i, right: 1460 + 12 * i, top: 126, bottom: 210 });
      card.style.visibility = "hidden";
      return card;
    });
    const spacer = element({ "aria-hidden": "true" }, group);
    spacer.style.visibility = "hidden";
    const expand = document.createElement("button");
    expand.textContent = "2";
    expand.style.position = "absolute";
    group.appendChild(expand);
    rects.set(group, { left: 1400, right: 1472, top: 126, bottom: 210 });
    rects.set(spacer, { left: 1400, right: 1460, top: 126, bottom: 210 });
    rects.set(expand, { left: 1404, right: 1424, top: 130, bottom: 150 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    // The top face is revealed where it was: the hint yields.
    faces[1].style.visibility = "";
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it.each<[string, (wrapper: HTMLElement) => void]>([
    // Opaque colours as a browser computes them: no alpha part, the last channel 0.
    ["a red background", (wrapper) => {
      wrapper.style.backgroundColor = "rgb(255, 0, 0)";
      expect(getComputedStyle(wrapper).getPropertyValue("background-color")).toBe("rgb(255, 0, 0)");
    }],
    ["a black background", (wrapper) => {
      wrapper.style.backgroundColor = "rgb(0, 0, 0)";
      expect(getComputedStyle(wrapper).getPropertyValue("background-color")).toBe("rgb(0, 0, 0)");
    }],
    ["a background image", (wrapper) => { wrapper.style.backgroundImage = "linear-gradient(red, blue)"; }],
    ["a border", (wrapper) => { wrapper.style.border = "2px solid red"; }],
    ["a shadow", (wrapper) => { wrapper.style.setProperty("box-shadow", "0 0 0 2px red"); }],
    ["an outline", (wrapper) => {
      wrapper.style.setProperty("outline-style", "solid");
      wrapper.style.setProperty("outline-width", "2px");
    }],
    // A class switch is what generates the pseudo-element in a browser.
    ["a ::before", (wrapper) => {
      generatedContent.set(wrapper, { "::before": '""' });
      wrapper.className = "with-before";
    }],
    ["an ::after", (wrapper) => {
      generatedContent.set(wrapper, { "::after": '"★"' });
      wrapper.className = "with-after";
    }],
  ])("counts a wrapper around only veiled things that draws %s itself", async (_paint, draw) => {
    // A 60x84 surface under the band whose one child is veiled: drawing
    // nothing, it does not count; drawing anything, it does.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const wrapper = element({ "data-board-surface": "" }, rows);
    const veiled = document.createElement("span");
    veiled.style.visibility = "hidden";
    wrapper.appendChild(veiled);
    for (const box of [wrapper, veiled]) rects.set(box, { left: 1400, right: 1460, top: 126, bottom: 210 });
    // A fully transparent background draws nothing.
    wrapper.style.backgroundColor = "rgba(0, 0, 0, 0)";
    expect(getComputedStyle(wrapper).getPropertyValue("background-color")).toBe("rgba(0, 0, 0, 0)");
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    draw(wrapper);
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("counts anything a player can press whose only child is veiled", async () => {
    // A button under the band whose one child, its label, is veiled: the
    // button's own box still takes a press, so it counts.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const button = document.createElement("button");
    rows.appendChild(button);
    const label = element({}, button);
    for (const box of [button, label]) rects.set(box, { left: 1400, right: 1460, top: 170, bottom: 210 });
    label.style.visibility = "hidden";
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
    // A wrapper nobody presses, around only that veiled label, does not.
    const wrapper = element({ "data-board-surface": "" }, rows);
    wrapper.appendChild(label);
    rects.set(wrapper, { left: 1400, right: 1460, top: 170, bottom: 210 });
    button.remove();
    await flushMutations();
    expect(result.current).toBe(false);
  });

  it("counts a resize grip's whole touch target, transparent around the grip, and not only the grip", () => {
    // Customize Layout's real resize handle (ResizeHandle.tsx:66-75): a 36 px
    // slider that paints nothing itself, around a 20 px grip. Only the slider's
    // transparent rim reaches into the band; the grip is clear of it.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const tile = element({ "data-board-surface": "" }, rows);
    act(() => {
      render(createElement(ResizeHandle, { scaleKey: "summaryTile" }), { container: tile });
    });
    const slider = tile.querySelector<HTMLElement>('[role="slider"]')!;
    const grip = slider.querySelector<HTMLElement>("span")!;
    expect(grip.textContent).toBe("⤡");
    rects.set(tile, { left: 1300, right: 1420, top: 120, bottom: 190 });
    rects.set(slider, { left: 1400, right: 1436, top: 172, bottom: 208 });
    rects.set(grip, { left: 1408, right: 1428, top: 180, bottom: 200 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("counts a planeswalker's loyalty shield where it reaches past the card and its numeral", async () => {
    // The real loyalty badge (LoyaltyBadge.tsx:74-108): three mana-font glyphs,
    // empty elements whose shape a font's ::before draws, under the numeral.
    // The card and the numeral are clear of the band; only the shield's lower
    // rim reaches into it.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    const mount = element({}, card);
    mount.style.position = "absolute";
    await act(async () => {
      render(createElement(LoyaltyBadge, { amount: 4, kind: "total", size: "battlefield" }), { container: mount });
      await Promise.resolve();
    });
    const badge = mount.querySelector<HTMLElement>("[data-loyalty-badge]")!;
    const glyphs = Array.from(badge.querySelectorAll<HTMLElement>("i.ms"));
    // The glyphs, not their pre-font fallback, as a browser with the font draws them.
    expect(glyphs).toHaveLength(3);
    for (const glyph of glyphs) expect(glyph.childNodes).toHaveLength(0);
    const numeral = Array.from(badge.children).at(-1) as HTMLElement;
    expect(numeral.textContent).toBe("4");
    for (const layer of [badge, ...Array.from(badge.children) as HTMLElement[], ...glyphs]) {
      rects.set(layer, { left: 1420, right: 1470, top: 156, bottom: 206 });
    }
    rects.set(numeral, { left: 1438, right: 1452, top: 174, bottom: 188 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
    // A glyph counts alone: an element with no children counts by its box. With
    // the badge and its layers moved clear, the glyphs' rims still yield.
    for (const layer of [badge, ...Array.from(badge.children) as HTMLElement[]]) {
      rects.set(layer, { left: 1420, right: 1470, top: 136, bottom: 186 });
    }
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(true);
    for (const glyph of glyphs) rects.set(glyph, { left: 1420, right: 1470, top: 136, bottom: 186 });
    act(() => window.dispatchEvent(new Event("resize")));
    expect(result.current).toBe(false);
  });

  it("counts an attack arrow as it mounts at opacity 0: its fade-in may start on any frame", () => {
    // A card clear of the band, and an attack arrow below it, its chevrons
    // reaching into the band. Motion fades it in natively from opacity 0,
    // writing no style until the fade ends, so it counts from the start.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    const arrow = element({ "data-attack-arrow": "down" }, card);
    const chevrons = element({}, arrow);
    rects.set(arrow, { left: 1402, right: 1458, top: 184, bottom: 214 });
    rects.set(chevrons, { left: 1402, right: 1458, top: 184, bottom: 214 });
    arrow.style.opacity = "0";
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(true);
  });

  it("observes a card row again after it leaves the document and returns, so a card's turn still measures", async () => {
    const creatures = element({ "data-opponent-cards": "" }, pane);
    rects.set(creatures, { left: 0, right: 1600, top: 100, bottom: 190 });
    const card = element({ "data-permanent-card": "card-1" }, creatures);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "focused"));
    expect(result.current).toBe(false);
    // The row leaves the document; a measure lets go of it.
    act(() => {
      creatures.remove();
    });
    await flushMutations();
    act(() => window.dispatchEvent(new Event("resize")));
    expect([...ControlledResizeObserver.instances].some((observer) => observer.observed.has(creatures))).toBe(false);
    // It returns, and is observed again.
    act(() => {
      pane.appendChild(creatures);
    });
    await flushMutations();
    expect([...ControlledResizeObserver.instances].some((observer) => observer.observed.has(creatures))).toBe(true);
    expect(result.current).toBe(false);
    // Its card turns into the band: only its own transform is written.
    rects.set(card, { left: 1392, right: 1468, top: 103, bottom: 205 });
    card.setAttribute("style", "transform: rotate(17deg)");
    await flushMutations();
    expect(result.current).toBe(true);
  });

  it("lets go of each hint that yields: hide/restore cycles in one window keep a stable observation count", async () => {
    // A split pane's card that moves under the hint's band and back, many times
    // in one priority window. Each return mounts a new hint element.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    const place = (bottom: number) => {
      rects.set(card, { left: 1400, right: 1460, top: bottom - 84, bottom });
      card.setAttribute("style", `transform: translateY(${bottom}px)`);
    };
    place(190);
    const { result } = renderHook(() => useDrawnHint(() => {}));
    await flushMutations();
    expect(result.current).toBe(false);
    const observed = () => {
      const targets = new Set<Element>();
      for (const observer of ControlledResizeObserver.instances) {
        for (const target of observer.observed) targets.add(target);
      }
      return [...targets];
    };
    const counts: number[] = [];
    for (let cycle = 0; cycle < 5; cycle++) {
      place(205);
      await flushMutations();
      expect(result.current).toBe(true);
      expect(hint).toBeNull();
      expect(observed().filter((target) => !target.isConnected)).toEqual([]);
      place(190);
      await flushMutations();
      expect(result.current).toBe(false);
      expect(hint).not.toBeNull();
      expect(observed().filter((target) => !target.isConnected)).toEqual([]);
      counts.push(observed().length);
    }
    expect(new Set(counts).size).toBe(1);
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

  it("does not draw a hint in vain again when an animation writes a card's style just after the commit", async () => {
    // As above, and the card's animation writes once more in a microtask, after the hook has dropped its commit's records.
    rows.removeAttribute("data-opponent-rows");
    rows.setAttribute("data-opponent-cards", "");
    const card = element({ "data-permanent-card": "7" }, rows);
    let renders = 0;
    const place = (drawn: boolean, clearBottom = 190) => {
      const bottom = drawn ? 205 : clearBottom;
      rects.set(card, { left: 1400, right: 1460, top: bottom - 84, bottom });
      // Unfixed, the writes and draws go on forever without yielding: stop writing so that the test can fail.
      if (renders <= 50) queueMicrotask(() => card.setAttribute("style", `transform: translateY(${bottom}px)`));
    };
    place(true);
    const { result } = renderHook(() => useDrawnHint(() => { renders += 1; }, place));
    for (let turn = 0; turn < 60; turn++) await flushMutations();
    expect(result.current).toBe(true);
    expect(hint).toBeNull();
    expect(renders).toBeLessThan(8);
    // Once the board has changed the hint is tried again.
    const settled = renders;
    place(false, 180);
    for (let turn = 0; turn < 5; turn++) await flushMutations();
    expect(renders).toBeGreaterThan(settled);
    expect(result.current).toBe(true);
  });

  it("measures afresh when the board layout switches, before any observer fires", () => {
    const { result, rerender } = renderHook(({ layout }) => useNudgeYieldsToCards("flow", layout), {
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
    const { result, rerender, unmount } = renderHook(({ wanted }) => useNudgeYieldsToCards(wanted, "focused"), {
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

  it("stays over the viewer's own card when nothing is free, marked as covering, and still yields to an opponent's", () => {
    const ownRow = element({ "data-player-cards": "" }, pane);
    const ownCard = element({ "data-permanent-card": "own-1" }, ownRow);
    // The own row spans the band (y 200-250) but only the card inside it counts.
    rects.set(ownRow, { left: 1200, right: 1580, top: 100, bottom: 260 });
    rects.set(ownCard, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const opponentRow = element({ "data-opponent-cards": "" }, pane);
    const opponentCard = element({ "data-permanent-card": "opp-1" }, opponentRow);
    rects.set(opponentCard, { left: 1400, right: 1460, top: 60, bottom: 144 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(true);
    // The own card leaves the band; the row's empty space still crosses it.
    rects.set(ownCard, { left: 1400, right: 1460, top: 60, bottom: 144 });
    reportResize(ownRow);
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(false);
    // An opponent card in the band still yields.
    rects.set(opponentCard, { left: 1400, right: 1460, top: 126, bottom: 210 });
    reportResize(opponentRow);
    expect(result.current).toBe(true);
    // Both clear: the hint stays shown.
    rects.set(opponentCard, { left: 1400, right: 1460, top: 60, bottom: 144 });
    reportResize(opponentRow);
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(false);
  });

  it("counts an own card's exile ghost reaching into the band as covered", () => {
    const ownRow = element({ "data-player-cards": "" }, pane);
    const card = element({ "data-permanent-card": "own-2" }, ownRow);
    const ghost = element({ "data-exile-ghost": "own-9" }, card);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 184 });
    rects.set(ghost, { left: 1420, right: 1480, top: 150, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(true);
    rects.set(ghost, { left: 1420, right: 1480, top: 130, bottom: 190 });
    reportResize(ownRow);
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(false);
  });

  it("counts a card in the viewer's hand as covered, and still shows", () => {
    const hand = element({ "data-player-hand": "" }, pane);
    const handCard = element({ "data-hand-card": "", "data-object-id": "hand-1" }, hand);
    rects.set(handCard, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(true);
    rects.set(handCard, { left: 1400, right: 1460, top: 60, bottom: 144 });
    reportResize(hand);
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(false);
  });

  it("counts an own lands summary button as covered, and not a layout-edit control", () => {
    const ownRow = element({ "data-player-cards": "" }, pane);
    const control = element({ "data-layout-control": "" }, ownRow);
    const alignButton = element({ role: "button" }, control);
    rects.set(alignButton, { left: 1400, right: 1460, top: 126, bottom: 210 });
    const { result } = renderHook(() => useNudgeYieldsToCards("flow", "split"));
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(false);
    const summary = element({ role: "button" }, ownRow);
    rects.set(summary, { left: 1400, right: 1460, top: 126, bottom: 210 });
    reportResize(ownRow);
    expect(result.current).toBe(false);
    expect(hint!.hasAttribute("data-rail-covering")).toBe(true);
  });

  it("passes over a hint with no room, never swaps the one showing, and brings the passed one back", async () => {
    const row = element({ "data-opponent-cards": "" }, pane);
    const card = element({ "data-permanent-card": "opp-9" }, row);
    rects.set(card, { left: 1400, right: 1460, top: 180, bottom: 210 });
    // Draws one hint of `height` standing on the bare rail, whose top is 250.
    const draw = (id: string, height: number) => {
      hint?.remove();
      hint = element({ "data-rail-nudge": id });
      rail.prepend(hint);
      rects.set(hint, { left: 1300, right: RAIL.right, top: 250 - height, bottom: 250 });
      rects.set(rail, { ...RAIL, top: 250 - height });
    };
    draw("flow", 60);
    const { result, rerender } = renderHook(
      ({ wanted }) => useFittingRailNudge(wanted, "split"),
      { initialProps: { wanted: ["flow", "sandbox"] } },
    );
    expect(result.current).toBe("sandbox");
    draw("sandbox", 30);
    await flushMutations();
    expect(result.current).toBe("sandbox");
    // Room for the earlier hint again: the one showing keeps its place.
    rects.set(card, { left: 1400, right: 1460, top: 60, bottom: 90 });
    reportResize(row);
    expect(result.current).toBe("sandbox");
    // Neither has room, then both do: the one that lost its spot waits its turn again.
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 260 });
    reportResize(row);
    expect(result.current).toBe(null);
    hint?.remove();
    hint = null;
    rects.set(rail, { ...RAIL, top: 250 });
    rects.set(card, { left: 1400, right: 1460, top: 60, bottom: 90 });
    reportResize(row);
    expect(result.current).toBe("flow");
    draw("flow", 60);
    await flushMutations();
    // The player closes it: the other gets its turn.
    rerender({ wanted: ["sandbox"] });
    expect(result.current).toBe("sandbox");
    draw("sandbox", 30);
    await flushMutations();
    // No hint is wanted for a while: afterwards the order decides afresh.
    document.querySelector("[data-rail-nudge]")?.remove();
    hint = null;
    rerender({ wanted: [] });
    rerender({ wanted: ["flow", "sandbox"] });
    expect(result.current).toBe("flow");
  });

  it("with no free spot, takes a hint that leaves own creatures clear over one that does not", async () => {
    const lands = element({ "data-player-cards": "" }, pane);
    const land = element({ "data-permanent-card": "land-1" }, lands);
    rects.set(land, { left: 1400, right: 1460, top: 225, bottom: 250 });
    const creatures = element({ "data-player-cards": "", "data-debug-label": "Creatures" }, pane);
    const creature = element({ "data-permanent-card": "bear-1" }, creatures);
    rects.set(creature, { left: 1400, right: 1460, top: 195, bottom: 215 });
    const draw = (id: string, height: number) => {
      document.querySelector("[data-rail-nudge]")?.remove();
      hint = element({ "data-rail-nudge": id });
      rail.prepend(hint);
      rects.set(hint, { left: 1300, right: RAIL.right, top: 250 - height, bottom: 250 });
      rects.set(rail, { ...RAIL, top: 250 - height });
    };
    draw("flow", 60);
    const { result } = renderHook(() => useFittingRailNudge(["flow", "sandbox"], "split"));
    expect(result.current).toBe("sandbox");
    draw("sandbox", 30);
    await flushMutations();
    expect(result.current).toBe("sandbox");
    expect(hint!.hasAttribute("data-rail-covering")).toBe(true);
  });

  it("gives up a showing hint once a creature moves under it and another is clear of creatures", async () => {
    const lands = element({ "data-player-cards": "" }, pane);
    const land = element({ "data-permanent-card": "land-2" }, lands);
    rects.set(land, { left: 1400, right: 1460, top: 225, bottom: 250 });
    const creatures = element({ "data-player-cards": "", "data-debug-label": "Creatures" }, pane);
    const creature = element({ "data-permanent-card": "bear-2" }, creatures);
    rects.set(creature, { left: 1400, right: 1460, top: 60, bottom: 90 });
    const draw = (id: string, height: number) => {
      document.querySelector("[data-rail-nudge]")?.remove();
      hint = element({ "data-rail-nudge": id });
      rail.prepend(hint);
      rects.set(hint, { left: 1300, right: RAIL.right, top: 250 - height, bottom: 250 });
      rects.set(rail, { ...RAIL, top: 250 - height });
    };
    draw("flow", 60);
    const { result } = renderHook(() => useFittingRailNudge(["flow", "sandbox"], "split"));
    // Neither is free: the other is measured, then the first keeps its place.
    expect(result.current).toBe("sandbox");
    draw("sandbox", 30);
    await flushMutations();
    expect(result.current).toBe("flow");
    draw("flow", 60);
    await flushMutations();
    rects.set(creature, { left: 1400, right: 1460, top: 195, bottom: 215 });
    reportResize(creatures);
    expect(result.current).toBe("sandbox");
  });

  it.each([[189.5, 250], [189.9, 249.8]])("goes back to a hint clear on screen (card to y %s, bare rail from y %s) when the others have no room", async (edge, bare) => {
    // An opponent's card ends just above the first hint: clear drawn, and refused
    // as predicted once another hint stands in its place.
    const theirs = element({ "data-opponent-cards": "" }, pane);
    const card = element({ "data-permanent-card": "opp-edge" }, theirs);
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: edge });
    const ownRow = element({ "data-player-cards": "" }, pane);
    const own = element({ "data-permanent-card": "own-edge" }, ownRow);
    rects.set(own, { left: 1400, right: 1460, top: 195, bottom: 215 });
    // Draws the chosen hint on the bare rail, whose top is 250; the others are taller.
    const heights: Record<string, number> = { flow: 60, sandbox: 80, report: 90 };
    const draw = (id: string | null) => {
      document.querySelector("[data-rail-nudge]")?.remove();
      hint = id === null ? null : element({ "data-rail-nudge": id });
      if (hint === null) {
        rects.set(rail, { ...RAIL, top: bare });
        return;
      }
      rail.prepend(hint);
      rects.set(hint, { left: 1300, right: RAIL.right, top: 250 - heights[id!], bottom: 250 });
      rects.set(rail, { ...RAIL, top: 250 - heights[id!] });
    };
    draw("flow");
    const { result } = renderHook(() => {
      const shown = useFittingRailNudge(["flow", "sandbox", "report"], "split");
      useLayoutEffect(() => {
        if (hint?.getAttribute("data-rail-nudge") !== shown) draw(shown);
      }, [shown]);
      return shown;
    });
    await flushMutations();
    await flushMutations();
    expect(result.current).toBe("flow");
    // Later measures leave it where it is.
    const standing = hint;
    reportResize(rail);
    reportResize(theirs);
    await flushMutations();
    expect(hint).toBe(standing);
    // A real overlap still hides it.
    rects.set(card, { left: 1400, right: 1460, top: 100, bottom: 190.5 });
    reportResize(theirs);
    await flushMutations();
    expect(result.current).toBe(null);
  });
});
