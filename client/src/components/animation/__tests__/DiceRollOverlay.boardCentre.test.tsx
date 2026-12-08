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

/** A board column whose box is `right` px wide from the left edge, full height. */
function boardColumn(right: () => number) {
  const board = document.createElement("div");
  document.body.appendChild(board);
  vi.spyOn(board, "getBoundingClientRect").mockImplementation(() => {
    const width = right();
    return { left: 0, top: 0, right: width, bottom: window.innerHeight, width, height: window.innerHeight,
      x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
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
