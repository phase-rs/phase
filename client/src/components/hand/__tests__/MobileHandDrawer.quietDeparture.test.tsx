import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import type { QuietRemoval } from "../../../animation/presenters/types.ts";
import {
  cancelPresentationTails,
  discardPresentationTail,
  trackFlight,
} from "../../../animation/presentationTail.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";

const activeBoxes = vi.hoisted(() => ({ boxes: [] as QuietRemoval[] }));

vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../animation/QuietRemovalAnimation.tsx", async () => {
  const React = await import("react");
  return {
    QuietRemovalAnimation: ({ box }: { box: QuietRemoval }) => {
      React.useEffect(() => {
        activeBoxes.boxes.push(box);
        box.start();
      }, [box]);
      return React.createElement("div", { "data-quiet-removal": box.look });
    },
  };
});
vi.mock("../../animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn(async () => undefined) }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const ELVES = 21;
const FOREST = 22;

/** Bojuka Bog: "When this land enters, exile target player's graveyard." */
function bogExile(): GameEvent[] {
  return [ELVES, FOREST].map((object_id): GameEvent => ({
    type: "ZoneChanged", data: { object_id, from: "Graveyard", to: "Exile" },
  }));
}

const card = (id: number, name: string, zone: "Graveyard" | "Exile"): GameObject =>
  gameObjectFactory.withId(id).named(name).params({ zone, display_visible_to_viewer: true }).build();

function states(): { pre: GameState; post: GameState } {
  const pre = gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [], graveyard: [ELVES, FOREST] }, 1)
    .withObjects(
      card(ELVES, "Llanowar Elves", "Graveyard"),
      card(FOREST, "Forest", "Graveyard"),
    )
    .priority()
    .build();
  const post = gameStateFactory
    .withPlayers({ id: 0, hand: [], library: [], graveyard: [] }, 1)
    .withObjects(
      card(ELVES, "Llanowar Elves", "Exile"),
      card(FOREST, "Forest", "Exile"),
    )
    .priority()
    .build();
  return { pre, post };
}

function graveyardPile() {
  const pile = document.createElement("div");
  pile.setAttribute("data-graveyard-pile", "0");
  pile.setAttribute("data-grouped-ids", `${ELVES} ${FOREST}`);
  pile.getBoundingClientRect = () => new DOMRect(400, 300, 80, 112);
  Object.defineProperty(pile, "offsetWidth", { configurable: true, value: 80 });
  Object.defineProperty(pile, "offsetHeight", { configurable: true, value: 112 });
  document.body.append(pile);
}

function hud() {
  const seat = document.createElement("div");
  seat.setAttribute("data-player-hud", "0");
  seat.getBoundingClientRect = () => new DOMRect(700, 600, 120, 32);
  document.body.append(seat);
}

beforeEach(() => {
  vi.useFakeTimers();
  activeBoxes.boxes.length = 0;
  useAnimationStore.getState().clearQueue();
  useUiStore.setState(useUiStore.getInitialState());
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
  useUiStore.setState(useUiStore.getInitialState());
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("MobileHandDrawer over a graveyard exile wave", () => {
  it("keeps Bojuka Bog's quiet departures playing to their normal end while settling a draw in flight", async () => {
    const { pre, post } = states();
    const steps = normalizeEvents(bogExile(), { quietRemovalPresentation: "classic" });
    expect(steps).toHaveLength(1);
    // 400 ms box for the second card + its 90 ms stagger.
    expect(steps[0].duration).toBe(490);

    graveyardPile();
    hud();
    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
    });
    const { container, unmount } = render(<>
      <AnimationOverlay containerRef={containerRef} />
      <MobileHandDrawer />
    </>);
    let run!: Promise<void>;
    const drawCancel = vi.fn();
    let stopDraw: (() => void) | undefined;
    try {
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      expect(activeBoxes.boxes).toHaveLength(2);
      expect(container.querySelectorAll("[data-quiet-removal='exile']")).toHaveLength(2);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Graveyard")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), FOREST, "Graveyard")).toBe(true);

      stopDraw = trackFlight(1, drawCancel, true);
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      act(() => { useUiStore.getState().setMobileHandOpen(true); });

      // Opening the hand settles the draw; the departure cues and their veils keep playing.
      expect(drawCancel).toHaveBeenCalledTimes(1);
      expect(container.querySelectorAll("[data-quiet-removal='exile']")).toHaveLength(2);
      expect(activeBoxes.boxes).toHaveLength(2);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Graveyard")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), FOREST, "Graveyard")).toBe(true);
      expect(useAnimationStore.getState().activeStep).not.toBeNull();

      // The step still runs to its own 490 ms end.
      await act(async () => { await vi.advanceTimersByTimeAsync(389); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      expect(container.querySelectorAll("[data-quiet-removal='exile']")).toHaveLength(2);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      act(() => { for (const box of activeBoxes.boxes) box.complete(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      stopDraw?.();
      unmount();
      discardPresentationTail(1);
    }
  });
});
