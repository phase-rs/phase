import { act, cleanup, render, screen } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DiceRollOverlay } from "../DiceRollOverlay";
import { useGameStore } from "../../../stores/gameStore";
import { useUiStore } from "../../../stores/uiStore";
import type { DiceRollPayload } from "../../../stores/uiStore";

/** The starting-player roll-off (CR 103.1), as the game opens with it. */
const CONTEST: DiceRollPayload = {
  kind: "die",
  sides: 20,
  rolls: [{ playerId: 0, value: 15 }, { playerId: 1, value: 17 }],
  context: "startingPlayer",
  winner: 1,
  rounds: [[{ playerId: 0, value: 15 }, { playerId: 1, value: 17 }]],
};

/** The game log docked beside the board at `lg` and up (GameLogPanel `lg:w-80`). */
const DOCKED_LOG_PX = 320;

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

/** A board column whose box is `right` px wide from the left edge and `bottom`
 *  px tall from the top (full height unless a log docks below it), drawn
 *  `shift` px to the right of its layout by a transform. */
function boardColumn(right: () => number, bottom = () => window.innerHeight, shift = () => 0) {
  const board = document.createElement("div");
  document.body.appendChild(board);
  vi.spyOn(board, "getBoundingClientRect").mockImplementation(() => {
    const width = right();
    const height = bottom();
    const left = shift();
    return { left, top: 0, right: left + width, bottom: height, width, height,
      x: left, y: 0, toJSON: () => ({}) } as DOMRect;
  });
  const ref = createRef<HTMLElement>();
  (ref as { current: HTMLElement | null }).current = board;
  return { board, ref };
}

/** The horizontal and vertical centre of the box the roll is laid out in. */
function rollCentre(): { x: number | null; y: number | null } {
  const box = screen.queryByTestId("dice-roll-board-box");
  const px = (value: string | undefined) => (value?.endsWith("px") ? Number.parseFloat(value) : null);
  const left = px(box?.style.left), right = px(box?.style.right);
  const top = px(box?.style.top), bottom = px(box?.style.bottom);
  return {
    x: left === null || right === null ? null : (left + window.innerWidth - right) / 2,
    y: top === null || bottom === null ? null : (top + window.innerHeight - bottom) / 2,
  };
}

beforeEach(() => {
  useGameStore.setState({ waitingFor: null });
  // No WebGL in happy-dom: static faces, which land at once.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useUiStore.setState({ logPanelOpen: false });
  useUiStore.getState().resetDiceRoll();
  document.body.innerHTML = "";
  if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
  if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
});

describe("DiceRollOverlay centres the starting-player roll on the board", () => {
  it.each([
    [1920, 1080],
    [2560, 1440],
    [3840, 2160],
  ])("at %ix%i, with the game log docked open and then closed", async (width, height) => {
    setViewport(width, height);
    let logOpen = true;
    const { ref } = boardColumn(() => window.innerWidth - (logOpen ? DOCKED_LOG_PX : 0));
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });

    // The log takes the right edge, so the board's centre is left of the screen's.
    expect(rollCentre()).toEqual({ x: (width - DOCKED_LOG_PX) / 2, y: height / 2 });

    // Closing the log widens the board column; the roll follows its centre.
    logOpen = false;
    await act(async () => { window.dispatchEvent(new Event("resize")); });
    expect(rollCentre()).toEqual({ x: width / 2, y: height / 2 });
  });

  it("follows the board when the log docks while the roll is up, with no window resize", async () => {
    setViewport(1920, 1080);
    // Each observer is told only about the elements it observes.
    const observers: { callback: ResizeObserverCallback; targets: Set<Element> }[] = [];
    vi.stubGlobal("ResizeObserver", class {
      private entry: { callback: ResizeObserverCallback; targets: Set<Element> };
      constructor(callback: ResizeObserverCallback) {
        this.entry = { callback, targets: new Set() };
        observers.push(this.entry);
      }
      observe(target: Element) { this.entry.targets.add(target); }
      unobserve(target: Element) { this.entry.targets.delete(target); }
      disconnect() { this.entry.targets.clear(); }
    });
    let logOpen = false;
    const { board, ref } = boardColumn(() => window.innerWidth - (logOpen ? DOCKED_LOG_PX : 0));
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    expect(rollCentre().x).toBe(960);

    // Opening the log narrows the board column; only the board's observer reports it.
    logOpen = true;
    await act(async () => {
      for (const { callback, targets } of observers) {
        if (targets.has(board)) callback([], {} as ResizeObserver);
      }
    });
    expect(rollCentre().x).toBe(800);
  });

  it("keeps the board's layout centre while a screen shake moves the board", async () => {
    setViewport(1920, 1080);
    let shake = 0;
    const { board, ref } = boardColumn(() => window.innerWidth - DOCKED_LOG_PX, undefined, () => shake);
    const computed = window.getComputedStyle;
    vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => (element === board
      ? { transform: shake === 0 ? "none" : `matrix(1, 0, 0, 1, ${shake}, 0)` } as CSSStyleDeclaration
      : computed(element, pseudo)));
    vi.stubGlobal("DOMMatrixReadOnly", class {
      m41: number;
      constructor(transform: string) { this.m41 = Number(/matrix\([^,]+,[^,]+,[^,]+,[^,]+,\s*([-\d.]+)/.exec(transform)![1]); }
    });
    render(<DiceRollOverlay boardRef={ref} />);
    // The roll starts mid-shake: the board is drawn 12 px right of its layout.
    shake = 12;
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    expect(rollCentre().x).toBe(800);
  });

  it("keeps the viewport's height when a log docked below leaves a short board", async () => {
    // A 568x320 phone in landscape with the log open under the board (the
    // overlay's tight layout).
    setViewport(568, 320);
    useUiStore.setState({ logPanelOpen: true });
    const { ref } = boardColumn(() => window.innerWidth, () => 160);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    expect(rollCentre()).toEqual({ x: 284, y: 160 });
  });

  it("centres on the board once its element attaches after the roll has started", async () => {
    setViewport(1920, 1080);
    const frames: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => frames.push(callback));
    const { board } = boardColumn(() => window.innerWidth - DOCKED_LOG_PX);
    const ref = createRef<HTMLElement>();
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    expect(rollCentre().x).toBeNull();

    (ref as { current: HTMLElement | null }).current = board;
    await act(async () => { frames.splice(0).forEach((callback) => callback(0)); });
    expect(rollCentre().x).toBe(800);
  });

  it("dims the whole screen, the docked log included, while the roll sits over the board", async () => {
    setViewport(1920, 1080);
    const { ref } = boardColumn(() => window.innerWidth - DOCKED_LOG_PX);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });

    const skip = screen.getByRole("button", { name: /to continue/i });
    expect(skip.classList.contains("inset-0")).toBe(true);
    expect(screen.getByRole("status").classList.contains("inset-0")).toBe(true);
  });
});

/** Contact Other Plane ("Roll a d20.") with four Pixie Guides and a level-one
 *  Barbarian Class: each replacement adds a die and ignores the lowest roll, so
 *  the engine shows five ignored dice beside the one that counts. */
const SIX_DICE: DiceRollPayload = {
  kind: "die",
  sides: 20,
  context: "ability",
  rolls: [7, 13, 4, 1, 11, 16].map((value, index) => ({ playerId: 0, value, ignored: index !== 5 })),
};

/** Lays the dice row's column out `width()` px wide (happy-dom has no layout),
 *  and tells the row's observers when it changes. */
function rowWidth(width: () => number) {
  const observers: { callback: ResizeObserverCallback; targets: Set<Element> }[] = [];
  vi.stubGlobal("ResizeObserver", class {
    private entry: { callback: ResizeObserverCallback; targets: Set<Element> };
    constructor(callback: ResizeObserverCallback) {
      this.entry = { callback, targets: new Set() };
      observers.push(this.entry);
    }
    observe(target: Element) { this.entry.targets.add(target); }
    unobserve(target: Element) { this.entry.targets.delete(target); }
    disconnect() { this.entry.targets.clear(); }
  });
  const isRowColumn = (element: Element) =>
    Array.from(element.children).some((child) => child.getAttribute("data-testid") === "dice-row");
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
    return isRowColumn(this) ? width() : 0;
  });
  return async () => {
    await act(async () => {
      for (const { callback, targets } of observers) {
        if (Array.from(targets).some(isRowColumn)) callback([], {} as ResizeObserver);
      }
    });
  };
}

/** The edge length of each die the row shows, from DieFace's sized box. */
function dieSizes(): number[] {
  const row = screen.getByTestId("dice-row");
  return Array.from(row.children).map((die) => {
    const box = Array.from(die.querySelectorAll<HTMLElement>("*")).find((element) => element.style.width !== "");
    return Number.parseFloat(box!.style.width);
  });
}

describe("DiceRollOverlay fits a wide roll inside the board", () => {
  it("shrinks six in-game dice to fit a 1024 px board with the log docked, all six results shown", async () => {
    setViewport(1024, 768);
    // 1024 - 320 px docked log = 704 px board, less the 12 px gutters each side.
    rowWidth(() => 680);
    const { ref } = boardColumn(() => window.innerWidth - DOCKED_LOG_PX);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: SIX_DICE }); });

    const sizes = dieSizes();
    expect(sizes).toHaveLength(6);
    // Six dice and five 40 px gaps fill the row without passing its edges.
    expect(sizes).toEqual(Array(6).fill(80));
    expect(6 * sizes[0] + 5 * 40).toBeLessThanOrEqual(680);
    // Each die keeps its result.
    expect(Array.from(screen.getByTestId("dice-row").children).map((die) => die.textContent))
      .toEqual(["7", "13", "4", "1", "11", "16"].map((value) => expect.stringContaining(value)));
    expect(rollCentre().x).toBe(352);
  });

  it("keeps full-size dice whenever the row fits", async () => {
    setViewport(1920, 1080);
    rowWidth(() => 1576);
    const { ref } = boardColumn(() => window.innerWidth - DOCKED_LOG_PX);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: SIX_DICE }); });
    expect(dieSizes()).toEqual(Array(6).fill(132));
  });

  it("refits when the board narrows while the roll is up", async () => {
    setViewport(1366, 1024);
    let width = 1342;
    const resize = rowWidth(() => width);
    const { ref } = boardColumn(() => window.innerWidth);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: SIX_DICE }); });
    expect(dieSizes()).toEqual(Array(6).fill(132));

    // Still room for full-size dice: (1022 - 5 x 40) / 6 is over 132.
    width = 1022;
    await resize();
    expect(dieSizes()).toEqual(Array(6).fill(132));
    // The log docks at 1024 px: 704 px of board, less 24 px of gutters.
    width = 680;
    await resize();
    expect(dieSizes()).toEqual(Array(6).fill(80));
  });

  it("fits the starting-player dice to a narrow board", async () => {
    setViewport(568, 320);
    rowWidth(() => 200);
    const { ref } = boardColumn(() => window.innerWidth);
    render(<DiceRollOverlay boardRef={ref} />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    // The 320 px screen is short, so the roll packs tighter: two dice, one 12 px gap and a 24 px margin in 200 px.
    expect(dieSizes()).toEqual([82, 82]);
  });
});
