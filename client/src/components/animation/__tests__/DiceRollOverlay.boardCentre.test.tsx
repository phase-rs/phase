import { act, cleanup, render, screen } from "@testing-library/react";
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

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

const realMatchMedia = window.matchMedia.bind(window);

/** happy-dom has no touch screen: says whether the pointer is a finger. */
function setPointer(coarse: boolean) {
  vi.spyOn(window, "matchMedia").mockImplementation((query) => query === "(pointer: coarse)"
    ? { matches: coarse, media: query, addEventListener: () => {}, removeEventListener: () => {} } as unknown as MediaQueryList
    : realMatchMedia(query));
}

beforeEach(() => {
  setPointer(true);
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

describe("DiceRollOverlay lays the starting-player roll over the board", () => {
  it("sits in the board band the page publishes, not in a box measured here", async () => {
    setViewport(1920, 1080);
    render(<DiceRollOverlay />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });

    // The band's sides come from `--game-board-left/right` on the portal (the
    // `game-board-x` utility, whole window where none are published), so the
    // overlay owns no measurement of its own and sets no side itself.
    const box = screen.getByTestId("dice-roll-board-box");
    expect(box.classList.contains("game-board-x")).toBe(true);
    expect(box.classList.contains("inset-y-0")).toBe(true);
    expect(box.style.left).toBe("");
    expect(box.style.right).toBe("");
  });

  it("dims the whole screen, the docked log included, while the roll sits over the board", async () => {
    setViewport(1920, 1080);
    render(<DiceRollOverlay />);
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
    render(<DiceRollOverlay />);
    await act(async () => { useUiStore.setState({ diceRoll: SIX_DICE }); });

    const sizes = dieSizes();
    expect(sizes).toHaveLength(6);
    // Six dice and five 40 px gaps fill the row without passing its edges.
    expect(sizes).toEqual(Array(6).fill(80));
    expect(6 * sizes[0] + 5 * 40).toBeLessThanOrEqual(680);
    // Each die keeps its result.
    expect(Array.from(screen.getByTestId("dice-row").children).map((die) => die.textContent))
      .toEqual(["7", "13", "4", "1", "11", "16"].map((value) => expect.stringContaining(value)));
  });

  it("keeps full-size dice whenever the row fits", async () => {
    setViewport(1920, 1080);
    rowWidth(() => 1576);
    render(<DiceRollOverlay />);
    await act(async () => { useUiStore.setState({ diceRoll: SIX_DICE }); });
    expect(dieSizes()).toEqual(Array(6).fill(132));
  });

  it("refits when the board narrows while the roll is up", async () => {
    setViewport(1366, 1024);
    let width = 1342;
    const resize = rowWidth(() => width);
    render(<DiceRollOverlay />);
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
    render(<DiceRollOverlay />);
    await act(async () => { useUiStore.setState({ diceRoll: CONTEST }); });
    // The 320 px screen is short, so the roll packs tighter: two dice, one 22 px gap and a 24 px margin in 200 px.
    expect(dieSizes()).toEqual([77, 77]);
  });
});
