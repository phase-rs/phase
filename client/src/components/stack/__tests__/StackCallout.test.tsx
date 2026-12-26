import { act, useRef } from "react";
import { AnimatePresence } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackCallout } from "../StackCallout.tsx";
import { STACK_CALLOUT_GAP_PX, STACK_CALLOUT_MIN_WIDTH_PX, stackCalloutWidthPx } from "../stackLayout.ts";

// framer-motion keeps the requestAnimationFrame it finds when it loads: one fake clock for the
// whole file, in place before that, runs its animations too. Without `animate` it uses its own
// driver on that clock: Happy DOM's never finishes on it.
vi.hoisted(() => {
  vi.useFakeTimers();
  Reflect.deleteProperty(Element.prototype, "animate");
  Reflect.deleteProperty(HTMLElement.prototype, "animate");
});

// Phones, every iPad size in both orientations, and desktops.
const VIEWPORTS = [
  ["phone portrait", 390, 844],
  ["phone landscape", 844, 390],
  ["small phone", 320, 568],
  ["iPad mini portrait", 744, 1133],
  ["iPad mini landscape", 1133, 744],
  ["iPad portrait", 820, 1180],
  ["iPad landscape", 1180, 820],
  ["iPad Pro 12.9 portrait", 1024, 1366],
  ["iPad Pro 12.9 landscape", 1366, 1024],
  ["desktop", 1440, 900],
  ["wide desktop", 1920, 1080],
] as const;

const PANEL_INSET = 12;
const CALLOUT_HEIGHT = 180;

let panelRect: DOMRect;
let cardRect: DOMRect;
let boardRect: DOMRect | null = null;

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

function Harness({ side, cardHeight, open = true, id = "callout", picture = false, onMouseLeave, onControl }: { side: "left" | "right"; cardHeight: number; open?: boolean; id?: string; picture?: boolean; onMouseLeave?: () => void; onControl?: () => void }) {
  const cardRef = useRef<HTMLDivElement>(null);
  const calloutRef = useRef<HTMLDivElement>(null);
  // The game board StackDisplay measures (`.contain-paint`), when the case gives one.
  return (
    <div data-testid="board" className={boardRect ? "contain-paint" : undefined}>
      <div data-testid="stack-panel">
        <div data-testid="card" ref={cardRef} />
        <AnimatePresence>
        {open && <StackCallout
          key="callout"
          id={id}
          anchorRef={cardRef}
          anchorOffsetPx={Math.round(cardHeight / 4)}
          side={side}
          preferredWidthPx={stackCalloutWidthPx(cardHeight)}
          ariaLabel="Primeval Titan"
          calloutRef={calloutRef}
          onMouseLeave={onMouseLeave}
          picture={picture}
        >
          {/* Oracle text from api.scryfall.com/cards/named?exact=Primeval%20Titan. */}
          <p>Whenever this creature enters or attacks, you may search your library for up to two land cards, put them onto the battlefield tapped, then shuffle.</p>
          {onControl && <button type="button" onPointerDown={(event) => event.stopPropagation()} onClick={onControl}>All targets</button>}
        </StackCallout>}
        </AnimatePresence>
      </div>
    </div>
  );
}

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(0), 16) as unknown as number);
  vi.stubGlobal("cancelAnimationFrame", (handle: number) => clearTimeout(handle));
  const originalRect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.dataset.testid === "stack-panel") return panelRect;
    if (this.dataset.testid === "card") return cardRect;
    if (this.dataset.testid === "board" && boardRect) return boardRect;
    return originalRect.call(this);
  });
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.dataset.testid === "stack-callout" ? CALLOUT_HEIGHT : 0;
  });
});

afterEach(() => {
  boardRect = null;
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(document, "elementFromPoint");
});

function placed() {
  act(() => vi.advanceTimersByTime(16 * 40));
  const bubble = screen.getByTestId("stack-callout");
  const left = Number.parseFloat(bubble.style.left);
  const top = Number.parseFloat(bubble.style.top);
  const width = Number.parseFloat(bubble.style.width);
  const tail = bubble.querySelector<HTMLElement>("span[aria-hidden]")!;
  const beside = tail.style.top !== "";
  const tailAt = Number.parseFloat(beside ? tail.style.top : tail.style.left) + 6;
  return { bubble, left, top, width, right: left + width, bottom: top + CALLOUT_HEIGHT, beside, tailAt };
}

describe("StackCallout placement", () => {
  for (const [name, width, height] of VIEWPORTS) {
    for (const dock of ["right", "left"] as const) {
      for (const cardHeight of [156, 232, 391]) {
        it(`${name} ${width}x${height}, ${dock}-docked panel, ${cardHeight}px cards: beside the panel, inside the screen, pointing at the card`, () => {
          setViewport(width, height);
          const panelWidth = Math.round(cardHeight * 0.716) + 34;
          const panelLeft = dock === "right" ? width - PANEL_INSET - panelWidth : PANEL_INSET;
          panelRect = new DOMRect(panelLeft, 60, panelWidth, Math.min(height - 120, 600));
          // The card that resolves next, low in the panel.
          cardRect = new DOMRect(panelLeft + 16, Math.min(height - 40 - cardHeight, 300), panelWidth - 32, cardHeight);
          render(<Harness side={dock === "right" ? "left" : "right"} cardHeight={cardHeight} />);
          const box = placed();

          // Placed and shown. Its opacity belongs to the fade-in, which does not run on these fake timers.
          expect(box.bubble.style.visibility).toBe("visible");
          // Inside the viewport, 8px in.
          expect(box.left).toBeGreaterThanOrEqual(8);
          expect(box.right).toBeLessThanOrEqual(width - 8);
          expect(box.top).toBeGreaterThanOrEqual(8);
          expect(box.bottom).toBeLessThanOrEqual(height - 8);
          const roomLeft = panelRect.left - STACK_CALLOUT_GAP_PX - 8;
          const roomRight = width - panelRect.right - STACK_CALLOUT_GAP_PX - 8;
          if (Math.max(roomLeft, roomRight) >= STACK_CALLOUT_MIN_WIDTH_PX) {
            // Beside the panel, never over it, and at least readable width.
            expect(box.beside).toBe(true);
            const offLeft = box.right <= panelRect.left - STACK_CALLOUT_GAP_PX + 0.5;
            const offRight = box.left >= panelRect.right + STACK_CALLOUT_GAP_PX - 0.5;
            expect(offLeft || offRight).toBe(true);
            // The board side when it has room.
            const boardRoom = dock === "right" ? roomLeft : roomRight;
            if (boardRoom >= STACK_CALLOUT_MIN_WIDTH_PX) expect(dock === "right" ? offLeft : offRight).toBe(true);
            expect(box.width).toBeGreaterThanOrEqual(Math.min(STACK_CALLOUT_MIN_WIDTH_PX, stackCalloutWidthPx(cardHeight)));
            // The tail points at the card's upper quarter, within the bubble's rounded edge.
            const anchorY = cardRect.top + Math.round(cardHeight / 4);
            expect(box.tailAt).toBeGreaterThanOrEqual(14);
            expect(box.tailAt).toBeLessThanOrEqual(CALLOUT_HEIGHT - 14);
            if (anchorY - box.top >= 14 && anchorY - box.top <= CALLOUT_HEIGHT - 14) expect(box.top + box.tailAt).toBe(anchorY);
          } else {
            // No room beside (it opens only when asked for): below the panel or above it, clear
            // of every row; failing both, below the card or above it.
            expect(box.beside).toBe(false);
            const belowPanel = panelRect.bottom + STACK_CALLOUT_GAP_PX;
            const abovePanel = panelRect.top - STACK_CALLOUT_GAP_PX - CALLOUT_HEIGHT;
            if (belowPanel + CALLOUT_HEIGHT <= height - 8) expect(box.top).toBe(belowPanel);
            else if (abovePanel >= 8) expect(box.top).toBe(abovePanel);
            else if (cardRect.bottom + STACK_CALLOUT_GAP_PX + CALLOUT_HEIGHT <= height - 8) expect(box.top).toBe(cardRect.bottom + STACK_CALLOUT_GAP_PX);
            else expect(box.top).toBe(Math.max(8, cardRect.top - STACK_CALLOUT_GAP_PX - CALLOUT_HEIGHT));
            expect(box.width).toBe(Math.min(stackCalloutWidthPx(cardHeight), width - 16));
            expect(box.tailAt).toBeGreaterThanOrEqual(14);
            expect(box.tailAt).toBeLessThanOrEqual(box.width - 14);
          }
          expect(box.width).toBeLessThanOrEqual(stackCalloutWidthPx(cardHeight));
        });
      }
    }
  }

  it("follows the card when the pile scrolls", () => {
    setViewport(820, 1180);
    panelRect = new DOMRect(600, 60, 200, 900);
    cardRect = new DOMRect(616, 400, 168, 232);
    render(<Harness side="left" cardHeight={232} />);
    const before = placed();
    cardRect = new DOMRect(616, 300, 168, 232);
    act(() => window.dispatchEvent(new Event("scroll")));
    const after = placed();
    expect(after.top + after.tailAt).toBe(before.top + before.tailAt - 100);
  });

  // It fades out rather than vanishing; while it does, it is only a picture: not read, not
  // focusable or clickable, and not the open bubble (another may already be fading in).
  // With no room beside, below or above the panel, a card scrolled up out of the pile (an older
  // entry kept focused while the pile scrolls) must not take its bubble off the board.
  it("stays on the board when its card has scrolled above the pile and nothing fits beside it", () => {
    setViewport(390, 844);
    panelRect = new DOMRect(12, 60, 366, 724);
    cardRect = new DOMRect(28, -900, 334, 156);
    render(<Harness side="left" cardHeight={156} />);
    const box = placed();
    // Reach guard: the fallback placement, not beside the panel.
    expect(box.beside).toBe(false);
    expect(box.top).toBeGreaterThanOrEqual(8);
    expect(box.bottom).toBeLessThanOrEqual(844 - 8);
  });

  it("stays visible but inert while it fades out", () => {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    placed();
    expect(screen.getByTestId("stack-callout")).toHaveAttribute("role", "group");
    rerender(<Harness side="left" cardHeight={232} open={false} />);
    expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
    const leaving = screen.getByTestId("stack-callout-leaving");
    // No other bubble opened: it stays on screen while it fades.
    expect(leaving.style.visibility).toBe("visible");
    expect(leaving).toHaveAttribute("aria-hidden", "true");
    expect(leaving).toHaveAttribute("inert");
    expect(leaving).toHaveClass("pointer-events-none");
    expect(screen.queryByRole("group", { name: "Primeval Titan" })).not.toBeInTheDocument();
  });

  it("stays placed with its stack-callout id but inert as a held picture", () => {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const box = placed();
    const bubble = box.bubble;
    expect(bubble).not.toHaveAttribute("inert");
    expect(bubble.style.left).not.toBe("-9999px");

    rerender(<Harness side="left" cardHeight={232} picture />);
    expect(screen.getByTestId("stack-callout")).toBe(bubble);
    expect(bubble).toHaveAttribute("data-testid", "stack-callout");
    expect(bubble).toHaveAttribute("aria-hidden", "true");
    expect(bubble).toHaveAttribute("inert");
    expect(bubble).toHaveClass("pointer-events-none");
    expect(bubble.style.visibility).toBe("visible");
    expect(bubble.style.left).toBe(box.bubble.style.left);
    expect(screen.queryByRole("group", { name: "Primeval Titan" })).not.toBeInTheDocument();
  });

  // One bubble at a time: when the next entry's bubble opens as the stack resolves, the
  // resolved entry's bubble (whose exit waits for its card's) hides at once, never lingering
  // beside the new one while the stack moves.
  it("hides a leaving bubble at once when another bubble takes its place", () => {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
    const { rerender } = render(<>
      <Harness id="resolving" side="left" cardHeight={232} />
      <Harness id="next" side="left" cardHeight={232} open={false} />
    </>);
    placed();
    rerender(<>
      <Harness id="resolving" side="left" cardHeight={232} open={false} />
      <Harness id="next" side="left" cardHeight={232} />
    </>);
    const next = placed().bubble;
    expect(next).toHaveAttribute("id", "next");
    expect(next.style.visibility).toBe("visible");
    expect(screen.getByTestId("stack-callout-leaving").style.visibility).toBe("hidden");
  });

  // Sol, 2026-12-06: the bubble that replaced it shutting during its exit must not bring the
  // replaced one back on screen.
  it("keeps a replaced bubble hidden when its replacement shuts before its exit ends", () => {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
    const { rerender } = render(<>
      <Harness id="resolving" side="left" cardHeight={232} />
      <Harness id="next" side="left" cardHeight={232} open={false} />
    </>);
    placed();
    rerender(<>
      <Harness id="resolving" side="left" cardHeight={232} open={false} />
      <Harness id="next" side="left" cardHeight={232} />
    </>);
    placed();
    rerender(<>
      <Harness id="resolving" side="left" cardHeight={232} open={false} />
      <Harness id="next" side="left" cardHeight={232} open={false} />
    </>);
    act(() => vi.advanceTimersByTime(16 * 40));
    const leaving = screen.getAllByTestId("stack-callout-leaving");
    const resolving = leaving.find((bubble) => bubble.id === "resolving");
    expect(resolving).toBeDefined();
    expect(resolving!.style.visibility).toBe("hidden");
    // The one that shut with nothing to replace it fades out on screen.
    expect(leaving.find((bubble) => bubble.id === "next")!.style.visibility).toBe("visible");
  });

  // The open game log takes the lower half of a landscape screen, or a column beside the
  // board, and paints above the board: the bubble stays on the board, clear of it.
  it("stays above a game log open under the board", () => {
    setViewport(900, 540);
    boardRect = new DOMRect(0, 0, 900, 270);
    panelRect = new DOMRect(12, 12, 146, 250);
    cardRect = new DOMRect(28, 150, 112, 156);
    render(<Harness side="right" cardHeight={156} />);
    const box = placed();
    expect(box.beside).toBe(true);
    expect(box.top).toBeGreaterThanOrEqual(8);
    expect(box.bottom).toBeLessThanOrEqual(270 - 8);
  });

  it("stays left of a game log open beside the board", () => {
    setViewport(1440, 900);
    boardRect = new DOMRect(0, 0, 1040, 900);
    panelRect = new DOMRect(1040 - 12 - 200, 60, 200, 700);
    cardRect = new DOMRect(1040 - 12 - 184, 300, 168, 232);
    // Docked at the board's right edge, the log beside it: the board side is the only room.
    render(<Harness side="right" cardHeight={232} />);
    const box = placed();
    expect(box.beside).toBe(true);
    expect(box.right).toBeLessThanOrEqual(panelRect.left - STACK_CALLOUT_GAP_PX + 0.5);
    // Uncapped, its content neither scrolls nor adds a tab stop.
    const content = box.bubble.querySelector<HTMLElement>("p")!.parentElement!;
    expect(content.style.maxHeight).toBe("");
    expect(content).not.toHaveAttribute("tabindex");
  });

  // The board clips the bubble (it is drawn in the board's layer, under the board's menus), so
  // a board shorter than the bubble caps its content, which scrolls; the tail stays outside.
  it("caps its content to scroll when the board is shorter than the bubble", () => {
    setViewport(900, 540);
    boardRect = new DOMRect(0, 0, 900, CALLOUT_HEIGHT);
    panelRect = new DOMRect(12, 12, 146, CALLOUT_HEIGHT - 24);
    cardRect = new DOMRect(28, 40, 112, 156);
    render(<Harness side="right" cardHeight={156} />);
    const box = placed();
    expect(box.top).toBe(8);
    const content = box.bubble.querySelector<HTMLElement>("p")!.parentElement!;
    expect(content).toHaveClass("overflow-y-auto");
    expect(content.style.maxHeight).not.toBe("");
    // It scrolls, so the keyboard must reach it: a tab stop (a browser need not make a
    // scroller focusable by itself; Safari does not).
    expect(content).toHaveAttribute("tabindex", "0");
    expect(box.bubble.querySelector("span[aria-hidden]")!.parentElement).toBe(box.bubble);
  });

  // Drawn inside the board, under its menus: the board is the bubble's containing block, so its
  // place is measured from the board's corner (a log beside the board, a band above it).
  it("is drawn inside its board, placed from the board's corner", () => {
    setViewport(1440, 900);
    boardRect = new DOMRect(300, 80, 1140, 820);
    panelRect = new DOMRect(1440 - 12 - 200, 140, 200, 700);
    cardRect = new DOMRect(1440 - 12 - 184, 380, 168, 232);
    render(<Harness side="left" cardHeight={232} />);
    const box = placed();
    expect(screen.getByTestId("board")).toContainElement(box.bubble);
    // In the viewport: beside the panel, its tail at the card's upper quarter.
    expect(box.left + 300 + box.width).toBe(panelRect.left - STACK_CALLOUT_GAP_PX);
    expect(box.top + 80 + box.tailAt).toBe(cardRect.top + Math.round(232 / 4));
  });
});

describe("StackCallout at rest and moving", () => {
  function setUp() {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
  }

  // The entrance reports its end through a promise, so frames are awaited here.
  async function advanceFrame() {
    await act(() => vi.advanceTimersByTimeAsync(16));
  }

  /** The bubble once it is placed, has entered and is at rest. */
  async function rested() {
    for (let frame = 0; frame < 40; frame += 1) await advanceFrame();
    return screen.getByTestId("stack-callout");
  }

  async function restsWithin(bubble: HTMLElement, frames: number) {
    for (let frame = 0; frame < frames; frame += 1) {
      await advanceFrame();
      if (!bubble.hasAttribute("data-stack-callout-moving")) return true;
    }
    return false;
  }

  it("takes the pointer from its first placement, moving or at rest", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    expect(screen.getByTestId("stack-callout")).not.toHaveClass("pointer-events-none");
    expect(await rested()).not.toHaveClass("pointer-events-none");
  });

  it("tells a mouse that moves on it from one it slides over, until the mouse leaves", () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => bubble });
    const mouse = (type: string, movementX: number, target: Element = bubble) => act(() => {
      target.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: "mouse", movementX }));
    });
    mouse("pointerover", 0);
    mouse("pointermove", 0);
    expect(bubble).not.toHaveAttribute("data-stack-callout-mouse-moved");
    mouse("pointermove", 2);
    expect(bubble).toHaveAttribute("data-stack-callout-mouse-moved");
    mouse("pointerout", 0);
    expect(bubble).not.toHaveAttribute("data-stack-callout-mouse-moved");
    // A card that holds the mouse during a press gets its moves.
    mouse("pointermove", 2, document.body);
    expect(bubble).toHaveAttribute("data-stack-callout-mouse-moved");
    Reflect.deleteProperty(document, "elementFromPoint");
  });

  it("says it moves while its card moves from the first placement, and stops saying so on resting", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble.style.visibility).toBe("visible");
    // Its very first placement, before the card has held still.
    expect(bubble).toHaveAttribute("data-stack-callout-moving");
    // The card moves frame by frame into the stack.
    for (let frame = 1; frame <= 5; frame += 1) {
      cardRect = new DOMRect(1216, 300 - frame * 8, 168, 232);
      await advanceFrame();
      expect(bubble).toHaveAttribute("data-stack-callout-moving");
    }
    // Once its place has held for a few frames, and its entrance has played, it is at rest.
    expect(await restsWithin(bubble, 30)).toBe(true);
  });

  it("says it moves when a resting bubble's card starts moving again, until it rests again", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveAttribute("data-stack-callout-moving");

    for (let frame = 1; frame <= 5; frame += 1) {
      cardRect = new DOMRect(1216, 300 - frame * 8, 168, 232);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        vi.advanceTimersByTime(16);
      });
      expect(bubble).toHaveAttribute("data-stack-callout-moving");
    }
    expect(await restsWithin(bubble, 10)).toBe(true);
  });

  it("stays at rest while the pointer moves elsewhere and its card stands still", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveAttribute("data-stack-callout-moving");

    act(() => window.dispatchEvent(new PointerEvent("pointermove", {
      clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse",
    })));
    expect(bubble).not.toHaveAttribute("data-stack-callout-moving");
    for (let frame = 0; frame < 10; frame += 1) {
      act(() => {
        window.dispatchEvent(new PointerEvent("pointermove", {
          clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse",
        }));
        vi.advanceTimersByTime(16);
      });
      expect(bubble).not.toHaveAttribute("data-stack-callout-moving");
    }
  });

  it("follows a card that starts moving frames after the scroll that woke it", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    // At rest, with the follow loop stopped, only the scroll can wake it.
    await rested();
    const before = placed();
    // Woken from rest by a scroll while the card stands still for 10 frames.
    act(() => window.dispatchEvent(new Event("scroll")));
    for (let frame = 0; frame < 10; frame += 1) await advanceFrame();
    cardRect = new DOMRect(1216, 200, 168, 232);
    await advanceFrame();
    const after = placed();
    expect(after.top + after.tailAt).toBe(before.top + before.tailAt - 100);
  });

  it("does not come to rest by re-renders without an animation frame between them", async () => {
    setUp();
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveAttribute("data-stack-callout-moving");
    // One animation frame sees the move, then the loop waits for the next frame.
    cardRect = new DOMRect(1216, 200, 168, 232);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      vi.advanceTimersByTime(16);
    });
    expect(bubble).toHaveAttribute("data-stack-callout-moving");
    for (let render = 0; render < 10; render += 1) rerender(<Harness side="left" cardHeight={232} />);
    expect(bubble).toHaveAttribute("data-stack-callout-moving");
  });

  it("says it moves while its entrance still plays, though its place has held", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble.style.visibility).toBe("visible");
    // Its place holds from the first frame, so by frame 5 it is at rest; the 0.18 s
    // entrance has not finished.
    for (let frame = 1; frame <= 9; frame += 1) {
      await advanceFrame();
      expect(bubble).toHaveAttribute("data-stack-callout-moving");
    }
    expect(await restsWithin(bubble, 21)).toBe(true);
  });

  it("says it moves again when closed and opened at once, until it rests", async () => {
    setUp();
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveAttribute("data-stack-callout-moving");
    rerender(<Harness side="left" cardHeight={232} open={false} />);
    expect(screen.getByTestId("stack-callout-leaving")).toHaveClass("pointer-events-none");
    await advanceFrame();
    rerender(<Harness side="left" cardHeight={232} open />);
    const reopened = screen.getByTestId("stack-callout");
    expect(reopened).toHaveAttribute("data-stack-callout-moving");
    expect(await restsWithin(reopened, 30)).toBe(true);
  });
});
