import { act, useEffect, useRef } from "react";
import { AnimatePresence } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { subscribeMouseHovering } from "../hoveringMouse.ts";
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

function Harness({ side, cardHeight, open = true, id = "callout", onMouseLeave, onControl }: { side: "left" | "right"; cardHeight: number; open?: boolean; id?: string; onMouseLeave?: () => void; onControl?: () => void }) {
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

describe("StackCallout pointer", () => {
  let hitElement: Element | null = null;
  let seenPointerEvents: string | null = null;

  beforeEach(() => {
    hitElement = null;
    seenPointerEvents = null;
    const release = subscribeMouseHovering(() => {});
    window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, pointerType: "mouse" }));
    release();
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      writable: true,
      value: vi.fn(() => {
        const bubble = document.querySelector<HTMLElement>('[data-testid="stack-callout"]');
        seenPointerEvents = bubble?.style.pointerEvents ?? null;
        return hitElement;
      }),
    });
  });

  function PressTarget({ onEvent, label = "land" }: { onEvent: (event: string) => void; label?: string }) {
    const buttonRef = useRef<HTMLButtonElement>(null);
    useEffect(() => {
      const button = buttonRef.current;
      if (!button) return;
      const listener = (event: Event) => onEvent(`native:${event.type}`);
      const types = ["pointerdown", "pointerup", "mousedown", "click", "auxclick", "dblclick", "contextmenu"] as const;
      for (const type of types) button.addEventListener(type, listener);
      return () => {
        for (const type of types) button.removeEventListener(type, listener);
      };
    }, [onEvent]);
    return (
      <button
        ref={buttonRef}
        type="button"
        onPointerDown={() => onEvent("react:pointerdown")}
        onClick={() => onEvent("react:click")}
      >
        {label}
      </button>
    );
  }

  function renderScene() {
    const events: string[] = [];
    const onEvent = (event: string) => { events.push(event); };
    const view = render(<><PressTarget onEvent={onEvent} /><Harness side="left" cardHeight={232} /></>);
    return { events, onEvent, ...view };
  }

  function pointInsideBubble(bubble: HTMLElement) {
    hitElement = bubble.querySelector<HTMLElement>('[data-testid="stack-callout-content"]');
  }

  function setUp() {
    setViewport(1440, 900);
    panelRect = new DOMRect(1200, 60, 200, 700);
    cardRect = new DOMRect(1216, 300, 168, 232);
  }

  // The entrance reports its end through a promise, so frames are awaited here.
  async function advanceFrame() {
    await act(() => vi.advanceTimersByTimeAsync(16));
  }

  function advanceNow() {
    act(() => { vi.advanceTimersByTime(16); });
  }

  /** The bubble once it is placed, has entered and is at rest. */
  async function rested() {
    for (let frame = 0; frame < 40; frame += 1) await advanceFrame();
    return screen.getByTestId("stack-callout");
  }

  async function takesPointerWithin(bubble: HTMLElement, frames: number) {
    for (let frame = 0; frame < frames; frame += 1) {
      await advanceFrame();
      if (!bubble.classList.contains("pointer-events-none")) return true;
    }
    return false;
  }

  // Chromium names the pointer on click and contextmenu (the keyboard's is -1); Safari
  // sends plain mouse events with no pointerId.
  const CLICK_FORMS = [
    ["Chromium PointerEvent", "pointer"],
    ["Safari MouseEvent", "mouse"],
  ] as const;
  type ClickForm = (typeof CLICK_FORMS)[number][1];

  // Each pointer presses in a place of its own; the keyboard's menu comes at its control.
  const PLACE: Record<number, { clientX: number; clientY: number }> = {
    1: { clientX: 20, clientY: 20 },
    7: { clientX: 320, clientY: 220 },
    [-1]: { clientX: 60, clientY: 60 },
  };

  function dispatchPointer(type: "pointerdown" | "pointerup", target: Element, pointerId: number, pointerType: "mouse" | "touch", button = 0) {
    target.dispatchEvent(new PointerEvent(type, {
      bubbles: true, cancelable: true, button, ...PLACE[pointerId], pointerId, pointerType, isPrimary: true,
    }));
  }

  function dispatchPress(target: Element, pointerId: number, pointerType: "mouse" | "touch") {
    dispatchPointer("pointerdown", target, pointerId, pointerType);
    target.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0, detail: 1, ...PLACE[pointerId] }));
  }

  function dispatchRelease(target: Element, pointerId: number, pointerType: "mouse" | "touch") {
    dispatchPointer("pointerup", target, pointerId, pointerType);
  }

  function dispatchAs(type: "click" | "contextmenu", target: Element, form: ClickForm, pointerId: number, button: number) {
    const init = { bubbles: true, cancelable: true, detail: type === "click" ? 1 : 0, button, ...PLACE[pointerId] };
    const event = form === "pointer" ? new PointerEvent(type, { ...init, pointerId }) : new MouseEvent(type, init);
    target.dispatchEvent(event);
    return event;
  }

  function dispatchClick(target: Element, form: ClickForm, pointerId: number) {
    return dispatchAs("click", target, form, pointerId, 0);
  }

  function dispatchContextMenu(target: Element, form: ClickForm, pointerId: number, button: number) {
    return dispatchAs("contextmenu", target, form, pointerId, button);
  }

  it("takes no pointer while its card moves from the first placement, and takes it again on resting", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble.style.visibility).toBe("visible");
    // Its very first placement, before the card has held still.
    expect(bubble).toHaveClass("pointer-events-none");
    // The card moves frame by frame into the stack.
    for (let frame = 1; frame <= 5; frame += 1) {
      cardRect = new DOMRect(1216, 300 - frame * 8, 168, 232);
      await advanceFrame();
      expect(bubble).toHaveClass("pointer-events-none");
    }
    // Once its place has held for a few frames, and its entrance has played, it takes the pointer back.
    expect(await takesPointerWithin(bubble, 30)).toBe(true);
  });

  it("takes the pointer from the first with no mouse over the page, and lets it through once one is", () => {
    setUp();
    const seen = (pointerType: string, type = "pointermove") => act(() => {
      document.body.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 3, pointerType, relatedTarget: null }));
    });
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");
    for (const part of ["pointerover", "pointerdown", "pointermove"]) seen("touch", part);
    advanceNow();
    expect(bubble, "not within the finger's first press").toHaveClass("pointer-events-none");
    seen("touch", "pointerup");
    advanceNow();
    expect(bubble).not.toHaveClass("pointer-events-none");
    seen("mouse");
    advanceNow();
    expect(bubble).toHaveClass("pointer-events-none");
    seen("mouse", "pointerout");
    advanceNow();
    expect(bubble).not.toHaveClass("pointer-events-none");
    seen("mouse");
  });

  it("takes no pointer when a resting bubble's card starts moving again, until it rests again", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveClass("pointer-events-none");

    for (let frame = 1; frame <= 5; frame += 1) {
      cardRect = new DOMRect(1216, 300 - frame * 8, 168, 232);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        vi.advanceTimersByTime(16);
      });
      expect(bubble).toHaveClass("pointer-events-none");
    }
    expect(await takesPointerWithin(bubble, 10)).toBe(true);
  });

  it("keeps taking the pointer while it moves if the pointer is already inside it", async () => {
    setUp();
    const onMouseLeave = vi.fn();
    render(<Harness side="left" cardHeight={232} onMouseLeave={onMouseLeave} />);
    const bubble = await rested();
    fireEvent.pointerEnter(bubble, { pointerId: 1, pointerType: "mouse" });
    fireEvent.mouseEnter(bubble);
    expect(bubble).not.toHaveClass("pointer-events-none");

    for (let frame = 1; frame <= 5; frame += 1) {
      cardRect = new DOMRect(1216, 300 - frame * 8, 168, 232);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        vi.advanceTimersByTime(16);
      });
      expect(bubble).not.toHaveClass("pointer-events-none");
    }
    expect(onMouseLeave).not.toHaveBeenCalled();
  });

  it("keeps the mouse's hold when a finger taps the bubble and lifts, until the mouse leaves", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    const mouse = { pointerId: 1, pointerType: "mouse" };
    const finger = { pointerId: 7, pointerType: "touch" };
    const moveCard = () => {
      cardRect = new DOMRect(1216, cardRect.top - 8, 168, 232);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        vi.advanceTimersByTime(16);
      });
    };
    fireEvent.pointerEnter(bubble, mouse);
    fireEvent.pointerEnter(bubble, finger);
    fireEvent.pointerLeave(bubble, finger);
    moveCard();
    expect(bubble).not.toHaveClass("pointer-events-none");
    // The mouse moves off the bubble and stays over the page.
    fireEvent.pointerLeave(bubble, { ...mouse, relatedTarget: document.body });
    fireEvent.pointerMove(document.body, mouse);
    moveCard();
    expect(bubble).toHaveClass("pointer-events-none");
  });

  it("keeps a button's press through a trip outside while the card moves, until it is let go", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} onControl={vi.fn()} />);
    const bubble = await rested();
    const mouse = { pointerId: 1, pointerType: "mouse" };
    const moveCard = () => {
      cardRect = new DOMRect(1216, cardRect.top - 8, 168, 232);
      act(() => {
        window.dispatchEvent(new Event("scroll"));
        vi.advanceTimersByTime(16);
      });
    };
    fireEvent.pointerEnter(bubble, mouse);
    fireEvent.pointerDown(screen.getByRole("button", { name: "All targets" }), mouse);
    fireEvent.pointerLeave(bubble, { ...mouse, relatedTarget: document.body });
    fireEvent.pointerMove(document.body, mouse);
    for (let frame = 0; frame < 3; frame += 1) {
      moveCard();
      expect(bubble).not.toHaveClass("pointer-events-none");
    }
    fireEvent.pointerUp(document.body, mouse);
    moveCard();
    expect(bubble).toHaveClass("pointer-events-none");
  });

  it("does not start following again when a press is let go after it has gone", async () => {
    setUp();
    const { unmount } = render(<Harness side="left" cardHeight={232} onControl={vi.fn()} />);
    await rested();
    const mouse = { pointerId: 1, pointerType: "mouse" };
    fireEvent.pointerDown(screen.getByRole("button", { name: "All targets" }), mouse);
    unmount();
    act(() => { vi.advanceTimersByTime(16 * 60); });
    const frames = vi.fn(window.requestAnimationFrame);
    vi.stubGlobal("requestAnimationFrame", frames);
    fireEvent.pointerUp(document.body, mouse);
    act(() => { vi.advanceTimersByTime(16 * 5); });
    expect(frames).not.toHaveBeenCalled();
  });

  it("keeps taking the pointer while the pointer moves elsewhere and its card stands still", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveClass("pointer-events-none");

    act(() => window.dispatchEvent(new PointerEvent("pointermove", {
      clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse",
    })));
    expect(bubble).not.toHaveClass("pointer-events-none");
    for (let frame = 0; frame < 10; frame += 1) {
      act(() => {
        window.dispatchEvent(new PointerEvent("pointermove", {
          clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse",
        }));
        vi.advanceTimersByTime(16);
      });
      expect(bubble).not.toHaveClass("pointer-events-none");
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

  it("does not take the pointer from re-renders without an animation frame between them", async () => {
    setUp();
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveClass("pointer-events-none");
    // One animation frame sees the move, then the loop waits for the next frame.
    cardRect = new DOMRect(1216, 200, 168, 232);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      vi.advanceTimersByTime(16);
    });
    expect(bubble).toHaveClass("pointer-events-none");
    for (let render = 0; render < 10; render += 1) rerender(<Harness side="left" cardHeight={232} />);
    expect(bubble).toHaveClass("pointer-events-none");
  });

  it("takes no pointer while leaving, even with the pointer inside and the card moving", async () => {
    setUp();
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    fireEvent.pointerEnter(bubble, { pointerId: 1, pointerType: "mouse" });
    fireEvent.mouseEnter(bubble);
    rerender(<Harness side="left" cardHeight={232} open={false} />);
    const leaving = screen.getByTestId("stack-callout-leaving");
    expect(leaving).toHaveClass("pointer-events-none");

    cardRect = new DOMRect(1216, 200, 168, 232);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      vi.advanceTimersByTime(16 * 10);
    });
    expect(leaving).toHaveClass("pointer-events-none");
  });

  it("swallows a press and its click inside the moving bubble, while pointerup and window listeners still see the press", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");
    pointInsideBubble(bubble);
    const windowPresses: string[] = [];
    window.addEventListener("pointerdown", (event) => windowPresses.push(event.type), { capture: true, once: true });

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    expect(windowPresses).toEqual(["pointerdown"]);
    expect(seenPointerEvents).toBe("auto");
    expect(bubble.style.pointerEvents).toBe("");
    fireEvent.mouseDown(button, { detail: 1, clientX: 20, clientY: 20 });
    fireEvent.pointerUp(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });

    expect(events).toEqual(["native:pointerup"]);
  });

  it.each(CLICK_FORMS)("works the bubble's own button when it is clicked while the bubble moves, and not the land (%s)", (_browser, form) => {
    setUp();
    const events: string[] = [];
    const onControl = vi.fn();
    render(<><PressTarget onEvent={(event) => events.push(event)} /><Harness side="left" cardHeight={232} onControl={onControl} /></>);
    const land = screen.getByRole("button", { name: "land" });
    const control = screen.getByRole("button", { name: "All targets" });
    expect(screen.getByTestId("stack-callout")).toHaveClass("pointer-events-none");
    hitElement = control;

    dispatchPress(land, 1, "mouse");
    expect(onControl).not.toHaveBeenCalled();
    dispatchRelease(land, 1, "mouse");
    act(() => { dispatchClick(land, form, 1); });
    expect(onControl).toHaveBeenCalledOnce();
    expect(events).toEqual(["native:pointerup"]);

    // When it has moved off the resting pointer by the release, even if it is back by the click,
    // or was pressed with another button, it stays as it is.
    dispatchPress(land, 1, "mouse");
    hitElement = screen.getByTestId("stack-callout-content");
    dispatchRelease(land, 1, "mouse");
    hitElement = control;
    act(() => { dispatchClick(land, form, 1); });
    hitElement = control;
    dispatchPointer("pointerdown", land, 1, "mouse", 2);
    dispatchPointer("pointerup", land, 1, "mouse", 2);
    expect(events.filter((event) => event.includes("click"))).toEqual([]);
    expect(onControl).toHaveBeenCalledOnce();
  });

  it("scrolls its own text by the wheel while it moves, and not what is beneath", () => {
    setUp();
    renderScene();
    const land = screen.getByRole("button", { name: "land" });
    const beneath = vi.fn();
    land.addEventListener("wheel", beneath);
    // The text's own box inside the bubble, with 100 px more than it shows.
    const text = screen.getByTestId("stack-callout-content").querySelector("p")!;
    text.style.overflowY = "auto";
    vi.spyOn(text, "scrollHeight", "get").mockReturnValue(150);
    vi.spyOn(text, "clientHeight", "get").mockReturnValue(50);
    const turn = (init: WheelEventInit) => {
      const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, clientX: 20, clientY: 20, ...init });
      land.dispatchEvent(event);
      return event.defaultPrevented;
    };
    hitElement = text;
    expect(turn({ deltaY: 30 })).toBe(true);
    expect(text.scrollTop).toBe(30);
    expect(turn({ deltaY: 2, deltaMode: 1 })).toBe(true);
    expect(text.scrollTop).toBe(62);
    // At its end, the box around it stays where it is.
    const around = screen.getByTestId("stack-callout-content");
    around.style.overflowY = "auto";
    vi.spyOn(around, "scrollHeight", "get").mockReturnValue(300);
    vi.spyOn(around, "clientHeight", "get").mockReturnValue(100);
    text.scrollTop = 100;
    expect(turn({ deltaY: 30 })).toBe(true);
    expect(around.scrollTop).toBe(0);
    text.scrollTop = 62;
    expect(beneath).not.toHaveBeenCalled();

    hitElement = land;
    expect(turn({ deltaY: 30 })).toBe(false);
    expect(text.scrollTop).toBe(62);
    expect(beneath).toHaveBeenCalledOnce();
  });

  it("tells the menus that close on mousedown of each press it swallows, and not the board", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    pointInsideBubble(screen.getByTestId("stack-callout"));
    const menu = document.createElement("div");
    const pressedOutside = vi.fn((event: MouseEvent) => !menu.contains(event.target as Node));
    document.addEventListener("mousedown", pressedOutside);
    for (let press = 1; press <= 2; press += 1) {
      dispatchPress(button, 1, "mouse");
      dispatchRelease(button, 1, "mouse");
      expect(pressedOutside).toHaveBeenCalledTimes(press);
      expect(pressedOutside).toHaveLastReturnedWith(true);
    }
    document.removeEventListener("mousedown", pressedOutside);
    expect(events).toEqual(["native:pointerup", "native:pointerup"]);
  });

  it("still swallows the click when the bubble comes to rest between the lift and the click", async () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    pointInsideBubble(bubble);

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.pointerUp(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    expect(events).toEqual(["native:pointerup"]);
    expect(await takesPointerWithin(bubble, 30)).toBe(true);
    expect(bubble).not.toHaveClass("pointer-events-none");

    fireEvent.mouseDown(button, { detail: 1, clientX: 20, clientY: 20 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });
    expect(events).toEqual(["native:pointerup"]);
  });

  it("still swallows the click when the bubble unmounts between the lift and the click", () => {
    setUp();
    const { events, onEvent, rerender } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    pointInsideBubble(bubble);

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.pointerUp(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    rerender(<><PressTarget onEvent={onEvent} /></>);
    expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
    expect(events).toEqual(["native:pointerup"]);

    fireEvent.mouseDown(button, { detail: 1, clientX: 20, clientY: 20 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });
    expect(events).toEqual(["native:pointerup"]);
  });

  it("leaves a press outside the bubble untouched", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");
    hitElement = button;

    fireEvent.pointerDown(button, { clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.mouseDown(button, { detail: 1, clientX: 20, clientY: 20 });
    fireEvent.pointerUp(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });

    expect(events).toEqual([
      "native:pointerdown", "react:pointerdown", "native:mousedown",
      "native:pointerup", "native:click", "react:click",
    ]);
  });

  it("lets the next press work after a swallowed one", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    pointInsideBubble(bubble);

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    expect(events).toEqual([]);

    hitElement = button;
    fireEvent.pointerDown(button, { clientX: 2, clientY: 2, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });
    expect(events).toEqual([
      "native:pointerdown", "react:pointerdown", "native:click", "react:click",
    ]);
  });

  it("swallows nothing at rest", async () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = await rested();
    expect(bubble).not.toHaveClass("pointer-events-none");
    pointInsideBubble(bubble);

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.mouseDown(button, { detail: 1, clientX: 20, clientY: 20 });
    fireEvent.click(button, { detail: 1, clientX: 20, clientY: 20 });

    expect(events).toEqual([
      "native:pointerdown", "react:pointerdown", "native:mousedown",
      "native:click", "react:click",
    ]);
  });

  it("lets a keyboard click through after a swallowed press", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    pointInsideBubble(bubble);

    fireEvent.pointerDown(button, { clientX: 20, clientY: 20, pointerId: 1, pointerType: "mouse", button: 0 });
    fireEvent.click(button, { detail: 0 });

    expect(events).toEqual(["native:click", "react:click"]);
  });

  it("keeps taking no pointer while its entrance still plays, though its place has held", async () => {
    setUp();
    render(<Harness side="left" cardHeight={232} />);
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble.style.visibility).toBe("visible");
    // Its place holds from the first frame, so by frame 5 it is at rest; the 0.18 s
    // entrance has not finished.
    for (let frame = 1; frame <= 9; frame += 1) {
      await advanceFrame();
      expect(bubble).toHaveClass("pointer-events-none");
    }
    expect(await takesPointerWithin(bubble, 21)).toBe(true);
  });

  it("takes the pointer again when closed and opened at once", async () => {
    setUp();
    const { rerender } = render(<Harness side="left" cardHeight={232} />);
    const bubble = await rested();
    expect(bubble).not.toHaveClass("pointer-events-none");
    rerender(<Harness side="left" cardHeight={232} open={false} />);
    expect(screen.getByTestId("stack-callout-leaving")).toHaveClass("pointer-events-none");
    await advanceFrame();
    rerender(<Harness side="left" cardHeight={232} open />);
    const reopened = screen.getByTestId("stack-callout");
    expect(reopened).toHaveClass("pointer-events-none");
    expect(await takesPointerWithin(reopened, 30)).toBe(true);
  });

  it.each(CLICK_FORMS)("keeps two pointers' presses and clicks apart (%s)", (_browser, form) => {
    setUp();
    const first: string[] = [];
    const second: string[] = [];
    render(<>
      <PressTarget label="Lightning Bolt" onEvent={(event) => first.push(event)} />
      <PressTarget label="Counterspell" onEvent={(event) => second.push(event)} />
      <Harness side="left" cardHeight={232} />
    </>);
    const firstButton = screen.getByRole("button", { name: "Lightning Bolt" });
    const secondButton = screen.getByRole("button", { name: "Counterspell" });
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");
    pointInsideBubble(bubble);

    dispatchPress(firstButton, 1, "mouse");
    expect(first).toEqual([]);
    hitElement = secondButton;
    dispatchPress(secondButton, 7, "touch");
    dispatchRelease(secondButton, 7, "touch");
    dispatchClick(secondButton, form, 7);
    expect(second).toContain("native:click");
    expect(second).toContain("react:click");

    dispatchRelease(firstButton, 1, "mouse");
    dispatchClick(firstButton, form, 1);
    expect(first).not.toContain("native:click");
    expect(first).not.toContain("react:click");
  });

  it.each(CLICK_FORMS)("keeps a pointer already down apart from a swallowed press (%s)", (_browser, form) => {
    setUp();
    const first: string[] = [];
    const second: string[] = [];
    render(<>
      <PressTarget label="Lightning Bolt" onEvent={(event) => first.push(event)} />
      <PressTarget label="Counterspell" onEvent={(event) => second.push(event)} />
      <Harness side="left" cardHeight={232} />
    </>);
    const firstButton = screen.getByRole("button", { name: "Lightning Bolt" });
    const secondButton = screen.getByRole("button", { name: "Counterspell" });
    const bubble = screen.getByTestId("stack-callout");
    expect(bubble).toHaveClass("pointer-events-none");

    hitElement = secondButton;
    dispatchPress(secondButton, 7, "touch");
    expect(second).toContain("native:pointerdown");
    pointInsideBubble(bubble);
    dispatchPress(firstButton, 1, "mouse");
    expect(first).toEqual([]);

    dispatchRelease(secondButton, 7, "touch");
    dispatchClick(secondButton, form, 7);
    expect(second).toContain("native:click");
    expect(second).toContain("react:click");

    dispatchRelease(firstButton, 1, "mouse");
    dispatchClick(firstButton, form, 1);
    expect(first).not.toContain("native:click");
    expect(first).not.toContain("react:click");
  });

  it.each(CLICK_FORMS)("knows a click that comes after another pointer's press (%s)", (_browser, form) => {
    setUp();
    const first: string[] = [];
    const second: string[] = [];
    render(<>
      <PressTarget label="Lightning Bolt" onEvent={(event) => first.push(event)} />
      <PressTarget label="Counterspell" onEvent={(event) => second.push(event)} />
      <Harness side="left" cardHeight={232} />
    </>);
    const firstButton = screen.getByRole("button", { name: "Lightning Bolt" });
    const secondButton = screen.getByRole("button", { name: "Counterspell" });
    const bubble = screen.getByTestId("stack-callout");

    // The swallowed finger lifts, the other presses, and only then does the first one's click come.
    pointInsideBubble(bubble);
    dispatchPress(firstButton, 1, "touch");
    dispatchRelease(firstButton, 1, "touch");
    hitElement = secondButton;
    dispatchPress(secondButton, 7, "touch");
    dispatchClick(firstButton, form, 1);
    expect(first).not.toContain("native:click");

    // The other lifts, a new press is swallowed, and only then does the other one's click come.
    dispatchRelease(secondButton, 7, "touch");
    pointInsideBubble(bubble);
    dispatchPress(firstButton, 1, "touch");
    dispatchClick(secondButton, form, 7);
    expect(second).toContain("react:click");
  });

  it.each(CLICK_FORMS)("tells a held finger's context menu from the keyboard's before it (%s)", (_browser, form) => {
    setUp();
    renderScene();
    const button = screen.getByRole("button", { name: "land" });
    pointInsideBubble(screen.getByTestId("stack-callout"));
    const menus: Event[] = [];
    button.addEventListener("contextmenu", (event) => { menus.push(event); });

    dispatchPress(button, 1, "touch");
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    const keyboardMenu = dispatchContextMenu(button, form, -1, 0);
    dispatchContextMenu(button, form, 1, 0);
    expect(menus).toEqual([keyboardMenu]);
  });

  it("lets the keyboard's context menu through at the very place of a held finger", () => {
    setUp();
    renderScene();
    const button = screen.getByRole("button", { name: "land" });
    pointInsideBubble(screen.getByTestId("stack-callout"));
    const menus: Event[] = [];
    button.addEventListener("contextmenu", (event) => { menus.push(event); });

    dispatchPress(button, 1, "touch");
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true }));
    const menuHere = () => new MouseEvent("contextmenu", { bubbles: true, cancelable: true, ...PLACE[1] });
    const keyboardMenu = menuHere();
    button.dispatchEvent(keyboardMenu);
    button.dispatchEvent(menuHere());
    expect(menus, "the finger's own menu, which follows, is still swallowed").toEqual([keyboardMenu]);
  });

  it("lets another pointer's right-click through at the very place of a held finger", () => {
    setUp();
    renderScene();
    const button = screen.getByRole("button", { name: "land" });
    pointInsideBubble(screen.getByTestId("stack-callout"));
    const menus: Event[] = [];
    button.addEventListener("contextmenu", (event) => { menus.push(event); });
    dispatchPress(button, 7, "touch");

    // The bubble has slid clear, and the mouse right-clicks where the finger still is.
    hitElement = button;
    const here = { bubbles: true, cancelable: true, ...PLACE[7], button: 2 };
    button.dispatchEvent(new PointerEvent("pointerdown", { ...here, pointerId: 1, pointerType: "mouse" }));
    const mouseMenu = new MouseEvent("contextmenu", here);
    button.dispatchEvent(mouseMenu);
    button.dispatchEvent(new MouseEvent("contextmenu", { ...here, button: 0 }));
    expect(menus, "the finger's own menu, which follows, is still swallowed").toEqual([mouseMenu]);
  });

  it("lets a finger tap where the mouse right-clicked the bubble before", () => {
    setUp();
    const { events } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    pointInsideBubble(screen.getByTestId("stack-callout"));
    const here = { bubbles: true, cancelable: true, ...PLACE[1] };
    button.dispatchEvent(new PointerEvent("pointerdown", { ...here, pointerId: 1, pointerType: "mouse", button: 2 }));
    button.dispatchEvent(new PointerEvent("pointerup", { ...here, pointerId: 1, pointerType: "mouse", button: 2 }));
    button.dispatchEvent(new MouseEvent("contextmenu", { ...here, button: 2 }));
    expect(events).toEqual(["native:pointerup"]);

    hitElement = button;
    button.dispatchEvent(new PointerEvent("pointerdown", { ...here, pointerId: 7, pointerType: "touch" }));
    button.dispatchEvent(new PointerEvent("pointerup", { ...here, pointerId: 7, pointerType: "touch" }));
    button.dispatchEvent(new MouseEvent("click", { ...here, detail: 1 }));
    expect(events).toContain("react:click");
  });

  it.each(CLICK_FORMS.flatMap(([browser, form]) => (["press", "release"] as const).map((moment) => [browser, form, moment] as const)))(
    "keeps a swallowed right-click's context menu from the button, but not the keyboard's (%s, on %s, menu at the %s)",
    (_browser, form, moment) => {
      setUp();
      const { events } = renderScene();
      const button = screen.getByRole("button", { name: "land" });
      pointInsideBubble(screen.getByTestId("stack-callout"));
      const menus: Event[] = [];
      button.addEventListener("contextmenu", (event) => { menus.push(event); });

      dispatchPointer("pointerdown", button, 1, "mouse", 2);
      if (moment === "release") dispatchPointer("pointerup", button, 1, "mouse", 2);
      expect(dispatchContextMenu(button, form, 1, 2).defaultPrevented).toBe(true);
      if (moment === "press") dispatchPointer("pointerup", button, 1, "mouse", 2);
      expect(menus).toEqual([]);
      expect(events).toEqual(["native:pointerup"]);

      button.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
      const keyboardMenu = dispatchContextMenu(button, form, -1, 0);
      expect(menus).toEqual([keyboardMenu]);
      expect(keyboardMenu.defaultPrevented).toBe(false);
    },
  );

  // Browsers that do not name the pointer on a click or menu, with both pointers at one place.
  describe("two pointers at the same place, in a browser that does not name them", () => {
    const here = { bubbles: true, cancelable: true, ...PLACE[1] };
    const pointer = (target: Element, type: string, pointerId: number, pointerType: string, button = 0) => {
      target.dispatchEvent(new PointerEvent(type, { ...here, pointerId, pointerType, button }));
    };
    const plain = (target: Element, type: string, button = 0) => {
      target.dispatchEvent(new MouseEvent(type, { ...here, button, detail: type === "contextmenu" ? 0 : 1 }));
    };
    const scene = () => {
      setUp();
      const { events } = renderScene();
      const button = screen.getByRole("button", { name: "land" });
      pointInsideBubble(screen.getByTestId("stack-callout"));
      return { events, button, bubbleGone: () => { hitElement = button; }, clicks: () => events.filter((event) => event === "native:click").length };
    };

    it.each([["main", 0], ["right", 2], ["middle", 1]] as const)("lets a finger tap after the mouse's swallowed %s-button press", (_name, pressed) => {
      const { events, button, bubbleGone, clicks } = scene();
      pointer(button, "pointerdown", 1, "mouse", pressed);
      pointer(button, "pointerup", 1, "mouse", pressed);
      const sent = pressed === 0 ? "click" : "auxclick";
      plain(button, sent, pressed);
      expect(events).not.toContain(`native:${sent}`);
      bubbleGone();
      pointer(button, "pointerdown", 7, "touch");
      pointer(button, "pointerup", 7, "touch");
      plain(button, "click");
      expect(clicks()).toBe(1);
    });

    it("lets an ordinary middle click through after a swallowed one", () => {
      const { events, button, bubbleGone } = scene();
      for (const arrives of [false, true]) {
        if (arrives) bubbleGone();
        pointer(button, "pointerdown", 1, "mouse", 1);
        pointer(button, "pointerup", 1, "mouse", 1);
        plain(button, "auxclick", 1);
        expect(events.includes("native:auxclick")).toBe(arrives);
      }
    });

    it.each(["released", "cancelled"] as const)("keeps a swallowed pen's menu, and lets the mouse's right-click after it was %s open one", (end) => {
      const { button, bubbleGone } = scene();
      const menus: Event[] = [];
      button.addEventListener("contextmenu", (event) => { menus.push(event); });
      const press = (id: number, pointerType: string) => pointer(button, "pointerdown", id, pointerType, 2);
      // The pen's own menu.
      press(5, "pen");
      plain(button, "contextmenu", 2);
      expect(menus).toEqual([]);
      pointer(button, "pointerup", 5, "pen", 2);
      // Another pen press, which sends none.
      press(5, "pen");
      pointer(button, end === "released" ? "pointerup" : "pointercancel", 5, "pen", 2);
      bubbleGone();
      press(1, "mouse");
      plain(button, "contextmenu", 2);
      expect(menus).toHaveLength(1);
    });

    it("gives each of two late clicks to its own press", () => {
      const { button, bubbleGone, clicks } = scene();
      pointer(button, "pointerdown", 1, "touch");
      pointer(button, "pointerup", 1, "touch");
      bubbleGone();
      pointer(button, "pointerdown", 7, "touch");
      pointer(button, "pointerup", 7, "touch");
      plain(button, "click");
      expect(clicks(), "the swallowed tap's").toBe(0);
      plain(button, "click");
      expect(clicks(), "the other's").toBe(1);
    });

    it.each(["in the order of the taps", "the other one first"])("keeps a late swallowed click from the land when the board beside it is clicked too: %s", (order) => {
      const { button, bubbleGone, clicks } = scene();
      const board = document.body;
      const boardClicks = vi.fn();
      board.addEventListener("click", boardClicks);
      pointer(button, "pointerdown", 7, "touch");
      pointer(button, "pointerup", 7, "touch");
      bubbleGone();
      pointer(board, "pointerdown", 1, "mouse");
      pointer(board, "pointerup", 1, "mouse");
      const targets = order === "the other one first" ? [board, button] : [button, board];
      for (const target of targets) plain(target, "click");
      board.removeEventListener("click", boardClicks);
      expect(clicks()).toBe(0);
      expect(boardClicks).toHaveBeenCalledOnce();
    });

    it("lets the mouse click the land before a swallowed tap's late click comes", () => {
      const { button, bubbleGone, clicks } = scene();
      pointer(button, "pointerdown", 7, "touch");
      pointer(button, "pointerup", 7, "touch");
      act(() => { vi.advanceTimersByTime(300); });
      bubbleGone();
      pointer(button, "pointerdown", 1, "mouse");
      pointer(button, "pointerup", 1, "mouse");
      plain(button, "click");
      expect(clicks(), "the mouse's").toBe(1);
      plain(button, "click");
      expect(clicks(), "the swallowed tap's, late").toBe(1);
    });

    it("lets a tap through that began before the press on the bubble", () => {
      const { button, clicks } = scene();
      const bubble = hitElement;
      hitElement = button;
      pointer(button, "pointerdown", 7, "touch");
      hitElement = bubble;
      pointer(button, "pointerdown", 1, "mouse");
      pointer(button, "pointerup", 7, "touch");
      plain(button, "click");
      expect(clicks()).toBe(1);
      pointer(button, "pointerup", 1, "mouse");
      plain(button, "click");
      expect(clicks()).toBe(1);
    });

    it.each([["before", 0], ["after", 1]] as const)("tells a held finger's menu from the mouse's when it comes %s the mouse's", (_name, position) => {
      const { button, bubbleGone } = scene();
      const menus: number[] = [];
      button.addEventListener("contextmenu", (event) => { menus.push((event as MouseEvent).button); });
      pointer(button, "pointerdown", 7, "touch");
      bubbleGone();
      pointer(button, "pointerdown", 1, "mouse", 2);
      const order = position === 0 ? [0, 2] : [2, 0];
      for (const by of order) plain(button, "contextmenu", by);
      expect(menus, "only the mouse's right button").toEqual([2]);
    });

    it("remembers a press that never clicks for a second only", () => {
      const { button, bubbleGone, clicks } = scene();
      pointer(button, "pointerdown", 1, "mouse");
      pointer(button, "pointerup", 1, "mouse");
      act(() => { vi.advanceTimersByTime(1000); });
      bubbleGone();
      pointer(button, "pointerdown", 7, "touch");
      pointer(button, "pointerup", 7, "touch");
      plain(button, "click");
      expect(clicks()).toBe(1);
    });
  });

  it.each(CLICK_FORMS)("still lets a keyboard context menu through after the bubble unmounted (%s)", (_browser, form) => {
    setUp();
    const { onEvent, rerender } = renderScene();
    const button = screen.getByRole("button", { name: "land" });
    const bubble = screen.getByTestId("stack-callout");
    pointInsideBubble(bubble);
    const menus: Event[] = [];
    button.addEventListener("contextmenu", (event) => { menus.push(event); });

    dispatchPress(button, 1, "mouse");
    dispatchRelease(button, 1, "mouse");
    dispatchClick(button, form, 1);
    rerender(<><PressTarget onEvent={onEvent} /></>);
    expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();

    button.focus();
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    const keyboardMenu = dispatchContextMenu(button, form, -1, 0);
    expect(menus).toEqual([keyboardMenu]);
    expect(keyboardMenu.defaultPrevented).toBe(false);
  });
});
