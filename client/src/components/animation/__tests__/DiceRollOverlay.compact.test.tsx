import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DiceRollOverlay } from "../DiceRollOverlay";
import { useUiStore } from "../../../stores/uiStore";
import type { DiceRollPayload } from "../../../stores/uiStore";

const COIN_FLIP: DiceRollPayload = {
  kind: "coin",
  playerId: 0,
  won: true,
  context: "ability",
} as DiceRollPayload;

const innerHeightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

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
  // No WebGL in happy-dom: static faces, which land at once.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  // happy-dom lays out no media queries; pin them so `useMediaQuery` answers
  // the phone (log docks below the board) deterministically.
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })) as unknown as typeof window.matchMedia;
  useUiStore.setState({ logPanelOpen: false });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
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
  });

  it("keeps the full face when the log is closed on the same screen", async () => {
    setInnerHeight(390);

    await showCoin();

    expect(await screen.findByText(/you won the flip/i)).toBeInTheDocument();
    expect(coinFaceSize()).toBe("132px");
  });
});
