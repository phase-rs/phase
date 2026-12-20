import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { GAME_Z } from "../../../constants/ui.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

const motion = vi.hoisted(() => ({ reduced: false }));

vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../ParticleCanvas.tsx", async () => {
  // vi.mock is hoisted above imports, so React is reached through a dynamic import here.
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const X = 7;
const CARD_RECT = new DOMRect(40, 540, 63, 88);

/** Bottled Cloister: "At the beginning of each opponent's upkeep, exile all
 *  cards from your hand face down." */
function cloisterExile(): GameEvent[] {
  return [{ type: "ZoneChanged", data: { object_id: X, from: "Hand", to: "Exile" } }];
}

const card = (id: number, name: string, zone: "Hand" | "Exile"): GameObject =>
  gameObjectFactory.withId(id).named(name).params({ zone, display_visible_to_viewer: true }).build();

function states(): { pre: GameState; post: GameState } {
  const pre = buildGameState({
    objects: buildObjectMap(card(X, "Llanowar Elves", "Hand")),
  });
  const post = buildGameState({
    objects: buildObjectMap(card(X, "Llanowar Elves", "Exile")),
  });
  return { pre, post };
}

function mobileDrawerHandCard(rect: DOMRect = CARD_RECT) {
  const drawer = document.createElement("div");
  drawer.setAttribute("data-draw-drawer-hand", "0");
  drawer.style.zIndex = String(GAME_Z.mobileHandDrawer);
  Object.defineProperty(drawer, "offsetWidth", { configurable: true, value: 400 });
  Object.defineProperty(drawer, "offsetHeight", { configurable: true, value: 300 });
  drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);

  const cardEl = document.createElement("div");
  cardEl.setAttribute("data-draw-hand-card", String(X));
  cardEl.setAttribute("data-object-id", String(X));
  Object.defineProperty(cardEl, "offsetWidth", { configurable: true, value: rect.width });
  Object.defineProperty(cardEl, "offsetHeight", { configurable: true, value: rect.height });
  cardEl.getBoundingClientRect = () => rect;
  drawer.append(cardEl);
  document.body.append(drawer);
  return cardEl;
}

beforeEach(() => {
  vi.useFakeTimers();
  motion.reduced = false;
  useAnimationStore.getState().clearQueue();
  useUiStore.setState({ mobileHandOpen: false });
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
  });
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState({ mobileHandOpen: false });
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("Classic quiet removal anchored on a mobile drawer card", () => {
  it("paints Bottled Cloister's hand exile from the drawer card, above the drawer", async () => {
    const drawerCard = mobileDrawerHandCard();
    useUiStore.setState({ mobileHandOpen: true });
    const { pre, post } = states();
    const steps = normalizeEvents(cloisterExile(), { quietRemovalPresentation: "classic" });
    expect(steps).toHaveLength(1);
    expect(steps[0].duration).toBeGreaterThan(0);
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    let run: Promise<void> | undefined;
    try {
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });

      const box = container.querySelector<HTMLElement>('[data-quiet-removal="exile"]');
      expect(box).not.toBeNull();
      expect(box!.style.zIndex).toBe(String(GAME_Z.mobileHandDrawer + 1));
      expect(box!.style.left).toBe(`${CARD_RECT.left}px`);
      expect(box!.style.top).toBe(`${CARD_RECT.top}px`);
      expect(box!.style.width).toBe(`${CARD_RECT.width}px`);
      expect(box!.style.height).toBe(`${CARD_RECT.height}px`);
      expect(drawerCard.isConnected).toBe(true);
    } finally {
      unmount();
      useAnimationStore.getState().clearQueue();
      if (run) await act(async () => { await run; });
    }
  });

  it("does not anchor Bottled Cloister's hand exile on a drawer card with only a sliver inside the grid", async () => {
    // Fully on screen, but scrolled so only 10 px shows inside the drawer grid.
    const sliver = new DOMRect(40, 322, 63, 88);
    mobileDrawerHandCard(sliver);
    const pile = document.createElement("div");
    pile.setAttribute("data-exile-pile", "0");
    pile.getBoundingClientRect = () => new DOMRect(300, 100, 80, 120);
    document.body.append(pile);
    useUiStore.setState({ mobileHandOpen: true });
    const { pre, post } = states();
    const steps = normalizeEvents(cloisterExile(), { quietRemovalPresentation: "classic" });
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    let run: Promise<void> | undefined;
    try {
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });

      const box = container.querySelector<HTMLElement>('[data-quiet-removal="exile"]');
      expect(box).not.toBeNull();
      // Falls back to the exile pile and stays below the drawer.
      expect(box!.style.zIndex).toBe("45");
      expect(box!.style.zIndex).not.toBe(String(GAME_Z.mobileHandDrawer + 1));
      expect(box!.style.left).toBe("300px");
      expect(box!.style.top).toBe("104px");
      expect(box!.style.left).not.toBe(`${sliver.left}px`);
    } finally {
      unmount();
      useAnimationStore.getState().clearQueue();
      if (run) await act(async () => { await run; });
    }
  });

  it("keeps departing above the drawer for a drawer card at least 40% visible inside the grid", async () => {
    const partial = new DOMRect(40, 360, 63, 88);
    mobileDrawerHandCard(partial);
    useUiStore.setState({ mobileHandOpen: true });
    const { pre, post } = states();
    const steps = normalizeEvents(cloisterExile(), { quietRemovalPresentation: "classic" });
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    let run: Promise<void> | undefined;
    try {
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });

      const box = container.querySelector<HTMLElement>('[data-quiet-removal="exile"]');
      expect(box).not.toBeNull();
      expect(box!.style.zIndex).toBe(String(GAME_Z.mobileHandDrawer + 1));
      expect(box!.style.left).toBe(`${partial.left}px`);
      expect(box!.style.top).toBe(`${partial.top}px`);
      expect(box!.style.width).toBe(`${partial.width}px`);
      expect(box!.style.height).toBe(`${partial.height}px`);
    } finally {
      unmount();
      useAnimationStore.getState().clearQueue();
      if (run) await act(async () => { await run; });
    }
  });
});
