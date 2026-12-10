import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DiceRollOverlay } from "../DiceRollOverlay";
import { useUiStore } from "../../../stores/uiStore";
import type { DiceRollPayload } from "../../../stores/uiStore";
import { useGameStore } from "../../../stores/gameStore";

const COIN_FLIP: DiceRollPayload = {
  kind: "coin",
  playerId: 0,
  won: true,
  context: "ability",
} as DiceRollPayload;

const innerHeightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");
const originalMatchMedia = window.matchMedia;
let coarsePointer = false;
const pointerListeners = new Set<() => void>();
const RESPONSIVE_HINT_SIZE = "text-[clamp(1rem,1.6vmin+0.5rem,2rem)]";

function setInnerHeight(value: number) {
  Object.defineProperty(window, "innerHeight", { configurable: true, value });
}

/** The square the coin's face is laid out in. */
function coinFaceSize(): string | undefined {
  return [...document.querySelectorAll<HTMLElement>("div")].find(
    (element) => element.style.width === element.style.height && element.style.width !== "",
  )?.style.width;
}

async function showCoin(): Promise<void> {
  render(<DiceRollOverlay />);
  await act(async () => {
    useUiStore.setState({ diceRoll: COIN_FLIP });
  });
}

beforeEach(() => {
  coarsePointer = false;
  pointerListeners.clear();
  useGameStore.setState({ waitingFor: null });
  // No WebGL in happy-dom: static faces, which land at once.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  // happy-dom lays out no media queries; pin them so `useMediaQuery` answers
  // the phone (log docks below the board) deterministically.
  window.matchMedia = ((query: string) => ({
    matches: query === "(pointer: coarse)" && coarsePointer,
    media: query,
    onchange: null,
    addEventListener: (_event: string, listener: () => void) => {
      if (query === "(pointer: coarse)") pointerListeners.add(listener);
    },
    removeEventListener: (_event: string, listener: () => void) => {
      if (query === "(pointer: coarse)") pointerListeners.delete(listener);
    },
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })) as unknown as typeof window.matchMedia;
  useUiStore.setState({ logPanelOpen: false });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.matchMedia = originalMatchMedia;
  useUiStore.getState().resetDiceRoll();
  useUiStore.setState({ logPanelOpen: false });
  if (innerHeightDescriptor) Object.defineProperty(window, "innerHeight", innerHeightDescriptor);
  else Reflect.deleteProperty(window, "innerHeight");
});

describe("DiceRollOverlay on a short board", () => {
  it("shrinks the coin so its result stays visible with the bottom log open", async () => {
    setInnerHeight(390);
    useUiStore.setState({ logPanelOpen: true });

    await showCoin();

    expect(await screen.findByText(/you won the flip/i)).toBeInTheDocument();
    expect(coinFaceSize()).toBe("80px");
    const hint = screen.getByText(/to skip/i);
    expect(hint.classList.contains("text-sm")).toBe(true);
    expect(hint.classList.contains(RESPONSIVE_HINT_SIZE)).toBe(false);
  });

  it("keeps the full face when the log is closed on the same screen", async () => {
    setInnerHeight(390);

    await showCoin();

    expect(await screen.findByText(/you won the flip/i)).toBeInTheDocument();
    expect(coinFaceSize()).toBe("132px");
    expect(screen.getByText(/to skip/i).classList.contains(RESPONSIVE_HINT_SIZE)).toBe(true);
  });
});

describe("DiceRollOverlay dismissal hint", () => {
  it("sizes the hint with a viewport clamp instead of a fixed small size on a tall display", async () => {
    setInnerHeight(2160);
    await showCoin();
    const hint = screen.queryByText(/to skip/i);
    expect(hint).not.toBeNull();
    expect(hint!.classList.contains(RESPONSIVE_HINT_SIZE)).toBe(true);
    expect(hint!.classList.contains("text-sm") || hint!.classList.contains("text-xs")).toBe(false);
  });

  it.each([
    { coarse: false, context: "startingPlayer", hint: "Click to continue" },
    { coarse: true, context: "startingPlayer", hint: "Tap to continue" },
    { coarse: false, context: "ability", hint: "Click to skip" },
    { coarse: true, context: "ability", hint: "Tap to skip" },
  ] as const)("shows '$hint' for its pointer and roll context", async ({ coarse, context, hint }) => {
    coarsePointer = coarse;
    const payload: DiceRollPayload = context === "startingPlayer"
      ? { kind: "die", context, sides: 20, winner: 0, rolls: [{ playerId: 0, value: 17 }] }
      : COIN_FLIP;
    useUiStore.setState({ diceRoll: payload });
    await act(async () => { render(<DiceRollOverlay />); });

    expect(screen.queryByText(hint)).not.toBeNull();
    expect(screen.queryByRole("button", { name: hint })).not.toBeNull();
  });

  it("keeps the readable hint in the result's column instead of at the viewport bottom", async () => {
    await showCoin();
    const hint = screen.queryByText(/to skip/i);
    const result = screen.queryByText(/you won the flip/i);
    const status = screen.queryByRole("status");
    expect(hint).not.toBeNull();
    expect(result).not.toBeNull();
    expect(status).not.toBeNull();
    expect(hint!.parentElement?.contains(result)).toBe(true);
    expect(hint!.parentElement).not.toBe(status);
    // The result reads first; the hint follows it in the column.
    expect(result!.compareDocumentPosition(hint!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(hint!.classList.contains("absolute") || hint!.classList.contains("text-xs")).toBe(false);
  });

  it("updates both the visible hint and the dismiss control when the pointer changes", async () => {
    await showCoin();
    expect(screen.queryByRole("button", { name: "Click to skip" })).not.toBeNull();
    act(() => {
      coarsePointer = true;
      pointerListeners.forEach((listener) => listener());
    });
    expect(screen.queryByText("Tap to skip")).not.toBeNull();
    expect(screen.queryByRole("button", { name: "Tap to skip" })).not.toBeNull();
    expect(screen.queryByText("Click to skip")).toBeNull();
  });
});
