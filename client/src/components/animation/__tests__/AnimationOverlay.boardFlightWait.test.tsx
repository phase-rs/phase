import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { recordStackSlideWait } from "../../../animation/boardMotion.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

const motion = vi.hoisted(() => ({ reduced: false }));

vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const BOLT = 21;
const OPT = 22;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const bolt = (zone: "Hand" | "Stack" | "Exile") =>
  gameObjectFactory.withId(BOLT).named("Lightning Bolt").instant().params({ zone, display_visible_to_viewer: true }).build();
/** Opt — “Scry 1. Draw a card.” */
const opt = () =>
  gameObjectFactory.withId(OPT).named("Opt").instant().params({ zone: "Stack", display_visible_to_viewer: true }).build();

function states(): { pre: GameState; post: GameState } {
  const stackEntry = (id: number) => buildStackEntry({ id, source_id: id, controller: 0 });
  const pre = buildGameState({
    objects: buildObjectMap(bolt("Hand"), opt()),
    stack: [stackEntry(OPT)],
  });
  const post = buildGameState({
    objects: buildObjectMap(bolt("Stack"), opt()),
    stack: [stackEntry(OPT), stackEntry(BOLT)],
  });
  return { pre, post };
}

function collapsedTab() {
  const tab = document.createElement("div");
  tab.setAttribute("data-testid", "stack-collapsed-tab");
  tab.getBoundingClientRect = () => new DOMRect(620, 210, 44, 64);
  document.body.append(tab);
}

beforeEach(() => {
  vi.useFakeTimers();
  motion.reduced = false;
  useAnimationStore.getState().clearQueue();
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
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("AnimationOverlay board flight wait", () => {
  it.each(["hidden", "collapsed"] as const)(
    "adds no wait for a Lightning Bolt cast when the stack panel is %s",
    async (stackUi) => {
      if (stackUi === "collapsed") collapsedTab();
      const { pre, post } = states();
      const cast = { type: "SpellCast", data: { card_id: BOLT, controller: 0, object_id: BOLT } } as const;
      const steps = normalizeEvents([cast], { preEventState: pre, postEventState: post });
      expect(steps[0].duration).toBe(340);
      act(() => useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 }));
      const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      try {
        await act(async () => { await vi.advanceTimersByTimeAsync(0); });
        expect(useAnimationStore.getState().activeStep).toBeNull();
        await act(async () => { await run; });
      } finally {
        unmount();
      }
    },
  );

  it("waits for the shown stack slide when the stack panel and hand card are on screen", async () => {
    const { pre, post } = states();
    const cast = { type: "SpellCast", data: { card_id: BOLT, controller: 0, object_id: BOLT } } as const;
    const steps = normalizeEvents([cast], { preEventState: pre, postEventState: post });
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(600, 100, 200, 300);
    const handCard = document.createElement("div");
    handCard.setAttribute("data-hand-card", "");
    handCard.dataset.objectId = String(BOLT);
    handCard.getBoundingClientRect = () => new DOMRect(100, 200, 60, 84);
    Object.defineProperty(handCard, "offsetWidth", { value: 60 });
    Object.defineProperty(handCard, "offsetHeight", { value: 84 });
    document.body.append(panel, handCard);
    act(() => useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 }));
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    let run!: Promise<void>;
    await act(async () => {
      run = director.play({ steps, snapshotSeq: 1, state: post });
    });
    try {
      await act(async () => { await vi.advanceTimersByTimeAsync(339); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });

  it("uses a stack slide wait reported by the shown stack presenter", async () => {
    const { pre, post } = states();
    const cast = { type: "SpellCast", data: { card_id: BOLT, controller: 0, object_id: BOLT } } as const;
    const steps = normalizeEvents([cast], { preEventState: pre, postEventState: post });
    act(() => useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 }));
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    // The active step's wait is the stack slide the presenter reported showing.
    let run!: Promise<void>;
    await act(async () => {
      run = director.play({ steps, snapshotSeq: 1, state: post });
      const active = useAnimationStore.getState().activeStep;
      if (active) recordStackSlideWait(active, 340);
    });
    try {
      await act(async () => { await vi.advanceTimersByTimeAsync(339); });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(useAnimationStore.getState().activeStep).toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
    }
  });
});
