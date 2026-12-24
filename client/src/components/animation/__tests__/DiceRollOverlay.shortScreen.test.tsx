import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DiceRollOverlay } from "../DiceRollOverlay";
import { useUiStore } from "../../../stores/uiStore";
import type { DiceRollPayload } from "../../../stores/uiStore";

/** The starting-player roll-off (CR 103.1) among `seats` players, won by seat 1. */
function contest(seats: number): DiceRollPayload {
  const rolls = Array.from({ length: seats }, (_, playerId) => ({ playerId, value: playerId === 1 ? 17 : 9 + playerId }));
  return { kind: "die", sides: 20, rolls, rounds: [rolls], context: "startingPlayer", winner: 1 };
}

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

/** Lays the dice row's column out `width` px wide (happy-dom has no layout). */
function rowWidth(width: number) {
  const isRowColumn = (element: Element) =>
    Array.from(element.children).some((child) => child.getAttribute("data-testid") === "dice-row");
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
    return isRowColumn(this) ? width : 0;
  });
}

/** The edge length of each die the row shows, from DieFace's sized box. */
function dieSizes(): number[] {
  const row = screen.getByTestId("dice-row");
  return Array.from(row.children).map((die) => {
    const box = Array.from(die.querySelectorAll<HTMLElement>("*")).find((element) => element.style.width !== "");
    return Number.parseFloat(box!.style.width);
  });
}

async function showRoll(payload: DiceRollPayload): Promise<void> {
  await act(async () => { useUiStore.setState({ diceRoll: payload }); });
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
  // Without WebGL the overlay shows static faces, which land at once, so the winner's caption shows.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  useUiStore.getState().resetDiceRoll();
  document.body.innerHTML = "";
  if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
  if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
});

// A phone on its side is 320 to 375px tall: the roll's heading, dice, winner and hint share that height, so the roll
// is drawn smaller there. A screen 500px tall or more keeps the roll as it was.
describe("DiceRollOverlay's starting-player roll on a short screen", () => {
  it("packs four dice into a phone's width with a narrower gap and a margin for the winner's glow", async () => {
    setViewport(568, 320);
    rowWidth(520);
    render(<DiceRollOverlay />);
    await showRoll(contest(4));
    // (520 - 24 px margin - three 22 px gaps) / 4.
    expect(dieSizes()).toEqual(Array(4).fill(107));
  });

  it("keeps the full gap on a screen that is 500px tall or more", async () => {
    setViewport(568, 500);
    rowWidth(520);
    render(<DiceRollOverlay />);
    await showRoll(contest(4));
    // (520 - three 32 px gaps) / 4.
    expect(dieSizes()).toEqual(Array(4).fill(106));
  });

  it("sets the heading and caption smaller, and the winner's line shorter", async () => {
    setViewport(812, 375);
    rowWidth(700);
    render(<DiceRollOverlay />);
    await showRoll(contest(2));
    expect(screen.getByText("Rolling for first player").className).toContain("text-xs");
    expect(screen.getByText("Rolling for first player").className).not.toContain("text-sm");
    expect(screen.getByText(/won the roll/i).className).toContain("text-2xl");
    expect(screen.getByText(/won the roll/i).className).not.toContain("text-4xl");
    expect(screen.getByText(/won the roll/i).parentElement!.className).toContain("min-h-8");
  });

  it("leaves a short mouse window's roll as it was", async () => {
    setPointer(false);
    setViewport(1280, 480);
    rowWidth(900);
    render(<DiceRollOverlay />);
    await showRoll(contest(2));
    expect(screen.getByText("Rolling for first player").className).toContain("text-sm");
    expect(screen.getByText(/won the roll/i).className).toContain("text-4xl");
    expect(screen.getByText(/won the roll/i).parentElement!.className).toContain("min-h-10");
    expect(screen.getByText(/click to continue/i).className).not.toContain("text-xs");
    expect(screen.getByText(/click to continue/i).parentElement!.className).toContain("gap-6");
  });

  it("keeps the heading and caption at their usual size on a tall screen", async () => {
    setViewport(1024, 768);
    rowWidth(900);
    render(<DiceRollOverlay />);
    await showRoll(contest(2));
    expect(screen.getByText("Rolling for first player").className).toContain("text-sm");
    expect(screen.getByText("Rolling for first player").className).not.toContain("text-xs");
    expect(screen.getByText(/won the roll/i).className).toContain("text-4xl");
    expect(screen.getByText(/won the roll/i).parentElement!.className).toContain("min-h-10");
  });
});
