import { cleanup, render, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { centreBandWithHand, useBandCentring } from "../useBandCentring.ts";

const SCREEN = 1366;
const CARD = 160;

/** Lay an element out at `left`, `width` px wide, plus whatever its own transform adds. */
const at = (left: number, width: number, shift = 0) => (node: HTMLElement | null) => {
  if (!node) return;
  if (shift) node.style.transform = `matrix(1, 0, 0, 1, ${shift}, 0)`;
  node.getBoundingClientRect = () => new DOMRect(left + shift, 700, width, 100);
};

/** Five cards beside the action rail. The hand reaches the rail, so its width decides where it is centred. */
function Band({ dragged }: { dragged: number }) {
  useBandCentring(true);
  return (
    <div data-game-board-column ref={at(0, SCREEN)}>
      <div data-player-bar-slot ref={at(0, SCREEN)} />
      <div data-flex-zone="actionRail" ref={at(1200, 166)} />
      <div data-slim-player-hand ref={at(180, 1000)}>
        {[0, 1, 2, 3, 4].map((slot) => (
          <div key={slot} data-hand-card ref={at(200 + slot * 200, CARD, slot === 1 ? dragged : 0)} />
        ))}
      </div>
    </div>
  );
}

const centred = (dragged: number) => {
  render(<Band dragged={dragged} />);
  const shift = document.documentElement.style.getPropertyValue("--band-centre-shift");
  cleanup();
  return shift;
};

beforeEach(() => {
  // Happy DOM has no DOMMatrixReadOnly.
  vi.stubGlobal("DOMMatrixReadOnly", class {
    m41: number;
    constructor(transform: string) { this.m41 = Number(/matrix\([^,]+,[^,]+,[^,]+,[^,]+,\s*([-\d.]+)/.exec(transform)![1]); }
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("centres the hand and the bar on the cards' slots, wherever a held or returning card is painted", () => {
  const resting = centred(0);
  expect(resting).not.toBe("");
  // Counted where it is painted, the card would make the hand wider than the room beside the rail.
  expect(centred(-700)).toBe(resting);
  expect(centred(1000)).toBe(resting);
});

const box = (left: number, width: number, top = 700, height = 100) => new DOMRect(left, top, width, height);
/** A 1000px board with the piles on its left and the rail on its right: the hand sits in the middle between them. */
let pilesWidth = 0;

function element(parent: HTMLElement, attributes: Record<string, string>, rect: () => DOMRect) {
  const node = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  node.getBoundingClientRect = rect;
  parent.append(node);
  return node;
}

/** Records what a node's style transition is set to. */
function recordTransitionWrites(node: HTMLElement) {
  const writes: string[] = [];
  const style = node.style;
  const own = Object.getOwnPropertyDescriptor(style, "transition");
  let value = style.transition;
  Object.defineProperty(style, "transition", {
    configurable: true,
    get: () => value,
    set: (next: string) => { writes.push(next); value = next; },
  });
  return {
    writes,
    restore: () => {
      if (own) Object.defineProperty(style, "transition", own);
      else Reflect.deleteProperty(style, "transition");
    },
  };
}

const shift = () => Number.parseFloat(document.documentElement.style.getPropertyValue("--band-centre-shift"));

describe("centreBandWithHand", () => {
  let row: HTMLElement;
  let hand: HTMLElement;

  beforeEach(() => {
    pilesWidth = 100;
    const board = element(document.body, { "data-game-board-column": "" }, () => box(0, 1000, 0, 800));
    element(board, { "data-flex-zone": "actionRail" }, () => box(800, 200));
    element(board, { "data-flex-zone": "playerPiles" }, () => box(0, pilesWidth));
    element(board, { "data-player-bar-slot": "" }, () => box(0, 1000, 760, 40));
    const band = element(board, { "data-slim-hand-band": "" }, () => box(0, 1000));
    row = element(band, { "data-flex-zone": "playerHandRow" }, () => box(0, 1000));
    hand = element(row, { "data-slim-player-hand": "" }, () => box(300, 400));
  });
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    vi.restoreAllMocks();
  });

  it("moves the hand's row to its new centre at once, before the row can start to glide", () => {
    renderHook(() => useBandCentring(true));
    const before = shift();
    // What the browser would be told when it next reads the page.
    const read: { transition: string; shift: number }[] = [];
    Object.defineProperty(row, "offsetLeft", { get: () => { read.push({ transition: row.style.transition, shift: shift() }); return 0; } });

    pilesWidth = 200;
    centreBandWithHand();

    expect([before, shift()]).toEqual([-50, 0]);
    expect(read).toEqual([{ transition: "none", shift: shift() }]);
    // Any later move, of the rail say, glides again.
    expect(row.style.transition).toBe("");
  });

  it("lets the organizer button glide the step the row takes at once", () => {
    const button = element(row, { "data-hand-organizer": "" }, () => box(950, 24));
    Object.defineProperty(button, "offsetWidth", { get: () => 24 });
    const animate = vi.fn();
    button.animate = animate;
    Object.defineProperty(row, "offsetLeft", { get: () => 0 });
    renderHook(() => useBandCentring(true));

    centreBandWithHand();
    expect(animate).not.toHaveBeenCalled();

    // The row's new place shows in the button's box, as in a browser.
    pilesWidth = 200;
    button.getBoundingClientRect = () => box(shift() + 950, 24);
    const before = shift();
    centreBandWithHand();

    expect(animate).toHaveBeenCalledExactlyOnceWith(
      [{ translate: `${before - shift()}px 0` }, { translate: "0px 0" }],
      { duration: 220, easing: "cubic-bezier(0.2, 0, 0, 1)", composite: "add" },
    );
  });

  it("leaves the row's transition and offset alone when a hand change keeps the target", () => {
    renderHook(() => useBandCentring(true));
    const before = shift();
    const watch = recordTransitionWrites(row);
    let reads = 0;
    Object.defineProperty(row, "offsetLeft", { get: () => { reads += 1; return 0; } });
    try {
      hand.append(element(hand, { "data-hand-card": "" }, () => box(320, 60)));
      centreBandWithHand();
      expect(shift()).toBe(before);
      expect(watch.writes).toEqual([]);
      expect(reads).toBe(0);
    } finally {
      watch.restore();
    }
  });

  it("leaves the row's transition and offset alone when a card leaves, with the target unchanged", () => {
    renderHook(() => useBandCentring(true));
    const before = shift();
    const watch = recordTransitionWrites(row);
    let reads = 0;
    Object.defineProperty(row, "offsetLeft", { get: () => { reads += 1; return 0; } });
    try {
      const leaving = element(hand, {}, () => box(0, 0));
      leaving.setAttribute("inert", "");
      element(leaving, { "data-hand-card": "" }, () => box(1000, CARD));
      centreBandWithHand();
      expect(shift()).toBe(before);
      expect(watch.writes).toEqual([]);
      expect(reads).toBe(0);
    } finally {
      watch.restore();
    }
  });

  it("glides the organizer button once when its layout moves and the target stays", () => {
    const button = element(row, { "data-hand-organizer": "" }, () => box(950, 24));
    Object.defineProperty(button, "offsetWidth", { get: () => 24 });
    const animate = vi.fn();
    button.animate = animate;
    renderHook(() => useBandCentring(true));
    const watch = recordTransitionWrites(row);
    try {
      const before = shift();
      button.getBoundingClientRect = () => box(900, 24);
      centreBandWithHand();
      expect(shift()).toBe(before);
      expect(animate).toHaveBeenCalledOnce();
      expect(watch.writes).toEqual([]);
    } finally {
      watch.restore();
    }
  });

  it("does not take the row out of its glide for a resize", () => {
    renderHook(() => useBandCentring(true));
    const before = shift();
    const watch = recordTransitionWrites(row);
    try {
      pilesWidth = 200;
      window.dispatchEvent(new Event("resize"));
      expect(shift()).not.toBe(before);
      expect(watch.writes).toEqual([]);
    } finally {
      watch.restore();
    }
  });

  it("does not take the row out of its glide when the piles widget is restyled", async () => {
    renderHook(() => useBandCentring(true));
    const before = shift();
    const watch = recordTransitionWrites(row);
    try {
      pilesWidth = 200;
      document.querySelector<HTMLElement>('[data-flex-zone="playerPiles"]')!.setAttribute("style", "left: 10px");
      await vi.waitFor(() => expect(shift()).not.toBe(before));
      expect(watch.writes).toEqual([]);
    } finally {
      watch.restore();
    }
  });

  it("does not count a card that is leaving as the hand's width", () => {
    const card = (left: number, layer: HTMLElement) => element(layer, { "data-hand-card": "" }, () => box(left, 100));
    const layer = () => element(hand, {}, () => box(0, 0));
    card(320, layer());
    card(580, layer());
    renderHook(() => useBandCentring(true));
    const before = shift();
    const leaving = layer();
    leaving.setAttribute("inert", "");
    card(1000, leaving);
    centreBandWithHand();
    expect(shift()).toBe(before);
    leaving.removeAttribute("inert");
    centreBandWithHand();
    expect(shift()).not.toBe(before);
  });

  it("does nothing without a slim bar to centre", () => {
    const { unmount } = renderHook(() => useBandCentring(true));
    unmount();
    centreBandWithHand();
    expect(document.documentElement.style.getPropertyValue("--band-centre-shift")).toBe("");
  });
});
