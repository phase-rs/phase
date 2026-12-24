import { act, cleanup, render } from "@testing-library/react";
import type * as FramerMotion from "framer-motion";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AnimationStep } from "../../../animation/types.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import type * as ResolvedAnimationImageModule from "../ResolvedAnimationImage.tsx";

/**
 * The fan's box in the real DOM comes from `motion.div`'s `animate` translate:
 * the element is `position: fixed; left: 0; top: 0` and framer moves it to the
 * layout's card centre. happy-dom does no layout and never runs the animation,
 * so this renderer paints the resting box (the flight's arrival keyframe, which
 * is also the hold position) directly, and the test measures that box.
 */
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  // The factory is hoisted above the file's imports, so React can only be
  // reached through a dynamic import here.
  const { createElement } = await import("react");

  function restingCoordinate(value: number | number[] | undefined): number {
    return Array.isArray(value) ? value[1] : (value ?? 0);
  }

  function MockMotionDiv(props: {
    animate?: { x?: number | number[]; y?: number | number[] };
    style?: { position?: string; zIndex?: number; width?: number; height?: number };
    children?: ReactNode;
  }) {
    const style = props.style ?? {};
    // Ripple fan cards are the fixed, z-46 motion boxes the overlay mounts.
    const isFanCard = style.position === "fixed" && style.zIndex === 46;
    if (!isFanCard) return createElement("div", null, props.children);

    return createElement("div", {
      "data-ripple-fan-card": "",
      style: {
        position: "fixed",
        left: restingCoordinate(props.animate?.x),
        top: restingCoordinate(props.animate?.y),
        width: style.width,
        height: style.height,
      },
    });
  }

  return {
    ...actual,
    useReducedMotion: () => false,
    motion: { div: MockMotionDiv },
  };
});

vi.mock("../ResolvedAnimationImage.tsx", async (importOriginal) => ({
  ...(await importOriginal<typeof ResolvedAnimationImageModule>()),
  ResolvedAnimationImage: () => null,
}));

vi.mock("../ParticleCanvas.tsx", async () => {
  // The factory is hoisted above the file's imports, so React can only be
  // reached through a dynamic import here.
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const CARD_WIDTH = 88;
const CARD_HEIGHT = 123;
const FRAME_INSET_PX = 8;
const FIVE_CARDS = ["Opt", "Shock", "Forest", "Island", "Mountain"];
const VIEWPORT = { width: 1200, height: 800 };
const initialViewport = { width: window.innerWidth, height: window.innerHeight };

function measuredBoard(width: number, height: number): HTMLDivElement {
  const board = document.createElement("div");
  board.getBoundingClientRect = () => new DOMRect(0, 0, width, height);
  document.body.appendChild(board);
  return board;
}

function seedReveal(cardNames: readonly string[]): void {
  const event: AnimationStep["effects"][number]["event"] = {
    type: "CardsRevealed",
    data: { player: 0, card_ids: [], card_names: [...cardNames] },
  };
  act(() => {
    useAnimationStore
      .getState()
      .enqueueSteps([{ effects: [{ event, duration: 500 }], duration: 500 }], 1);
  });
}

interface RenderedCard {
  left: number;
  top: number;
  width: number;
  height: number;
  right: number;
  bottom: number;
}

function fanBounds(container: HTMLElement): {
  cards: RenderedCard[];
  left: number;
  right: number;
  top: number;
  bottom: number;
} {
  const cards = Array.from(
    container.querySelectorAll<HTMLElement>("[data-ripple-fan-card]"),
  ).map((element) => {
    const left = Number.parseFloat(element.style.left);
    const top = Number.parseFloat(element.style.top);
    const width = Number.parseFloat(element.style.width);
    const height = Number.parseFloat(element.style.height);
    return { left, top, width, height, right: left + width, bottom: top + height };
  });

  return {
    cards,
    left: Math.min(...cards.map((card) => card.left)),
    right: Math.max(...cards.map((card) => card.right)),
    top: Math.min(...cards.map((card) => card.top)),
    bottom: Math.max(...cards.map((card) => card.bottom)),
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  currentSnapshot.clear();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: VIEWPORT.width,
  });
  Object.defineProperty(window, "innerHeight", {
    configurable: true,
    writable: true,
    value: VIEWPORT.height,
  });
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  currentSnapshot.clear();
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: initialViewport.width,
  });
  Object.defineProperty(window, "innerHeight", {
    configurable: true,
    writable: true,
    value: initialViewport.height,
  });
  vi.useRealTimers();
  vi.clearAllMocks();
});

// Drives the production path — CardsRevealed -> classic presenter -> overlay ->
// RippleRevealAnimation. The board box is captured in spawnRippleReveal and
// forwarded as `frame` by AnimationOverlay; removing either wiring makes the
// fan fall back to the window and these bounds fail.
describe("AnimationOverlay ripple fan frame", () => {
  it("fits the fan inside a narrow measured board, not the viewport", () => {
    // A docked log leaves the board column 375px wide inside a 1200px viewport.
    const board = measuredBoard(375, 667);
    seedReveal(FIVE_CARDS);

    const { container } = render(<AnimationOverlay containerRef={{ current: board }} />);
    const fan = fanBounds(container);

    expect(fan.cards).toHaveLength(FIVE_CARDS.length);
    expect(fan.left).toBeGreaterThanOrEqual(FRAME_INSET_PX - 0.001);
    expect(fan.right).toBeLessThanOrEqual(375 - FRAME_INSET_PX + 0.001);
    expect(fan.top).toBeGreaterThanOrEqual(FRAME_INSET_PX - 0.001);
    expect(fan.bottom).toBeLessThanOrEqual(667 - FRAME_INSET_PX + 0.001);

    // Five cards need 488px at full size, so a 375px board must shrink them
    // uniformly and keep their aspect ratio.
    expect(new Set(fan.cards.map((card) => card.width)).size).toBe(1);
    expect(fan.cards[0].width).toBeLessThan(CARD_WIDTH);
    expect(fan.cards[0].height / fan.cards[0].width).toBeCloseTo(
      CARD_HEIGHT / CARD_WIDTH,
      5,
    );
  });

  it("keeps the fan's row inside a short measured board, not the viewport", () => {
    // A bottom-docked log leaves the board 187px tall inside an 800px viewport.
    const board = measuredBoard(844, 187);
    seedReveal(FIVE_CARDS);

    const { container } = render(<AnimationOverlay containerRef={{ current: board }} />);
    const fan = fanBounds(container);

    expect(fan.cards).toHaveLength(FIVE_CARDS.length);
    expect(fan.left).toBeGreaterThanOrEqual(FRAME_INSET_PX - 0.001);
    expect(fan.right).toBeLessThanOrEqual(844 - FRAME_INSET_PX + 0.001);
    expect(fan.top).toBeGreaterThanOrEqual(FRAME_INSET_PX - 0.001);
    expect(fan.bottom).toBeLessThanOrEqual(187 - FRAME_INSET_PX + 0.001);

    // The row fits horizontally at full size; only its vertical placement moves.
    expect(fan.cards[0].width).toBeCloseTo(CARD_WIDTH, 5);
  });
});
