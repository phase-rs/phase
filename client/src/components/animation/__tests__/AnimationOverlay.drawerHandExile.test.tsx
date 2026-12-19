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

function mobileDrawerHandCard() {
  const drawer = document.createElement("div");
  drawer.setAttribute("data-draw-drawer-hand", "0");
  drawer.style.zIndex = String(GAME_Z.mobileHandDrawer);
  Object.defineProperty(drawer, "offsetWidth", { configurable: true, value: 400 });
  Object.defineProperty(drawer, "offsetHeight", { configurable: true, value: 300 });
  drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);

  const cardEl = document.createElement("div");
  cardEl.setAttribute("data-draw-hand-card", String(X));
  cardEl.setAttribute("data-object-id", String(X));
  Object.defineProperty(cardEl, "offsetWidth", { configurable: true, value: CARD_RECT.width });
  Object.defineProperty(cardEl, "offsetHeight", { configurable: true, value: CARD_RECT.height });
  cardEl.getBoundingClientRect = () => CARD_RECT;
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
});
