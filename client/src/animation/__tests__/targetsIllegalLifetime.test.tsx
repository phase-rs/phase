import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { director } from "../director.ts";
import { cancelPresentationTails } from "../presentationTail.ts";
import {
  endTargetsIllegalHolds,
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../targetsIllegalCues.ts";
import type { StepEffect } from "../types.ts";

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => false,
}));
vi.mock("../../components/animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../components/animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../components/animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const BOLT = 70;
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const reportEvent = {
  type: "StackResolved",
  data: { object_id: BOLT, outcome: "AllTargetsIllegal" },
} as const;
const reportEffect: StepEffect = {
  event: reportEvent,
  duration: 0,
  displayOnly: true,
  targetsIllegalPacing: 1,
};

function seedReport() {
  const entry = document.createElement("div");
  entry.setAttribute("data-stack-entry", String(BOLT));
  entry.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
  document.body.append(entry);
  const state = buildGameState();
  useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, lastCommittedSeq: 0 });
  act(() => {
    const animation = useAnimationStore.getState();
    animation.clearQueue();
    animation.setAnimationNewState(state);
    animation.enqueueSteps([{ effects: [reportEffect], duration: 500 }], 1);
  });
  const view = render(<AnimationOverlay containerRef={containerRef} />);
  expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
  expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("except-Stack")).toBe(true);
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
  return view;
}

function expectCleared(): void {
  expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
  expect(useAnimationStore.getState().flightVeilScopes.has(BOLT)).toBe(false);
  expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
}

function resetAll(): void {
  cleanup();
  director.abandon();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  document.body.replaceChildren();
}

beforeEach(() => {
  vi.useFakeTimers();
  resetAll();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "minimal",
    animationSpeedMultiplier: 1,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
});

afterEach(() => {
  resetAll();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("all-targets-illegal cues clear at once", () => {
  it.each(["undo", "rewind", "new session", "skip", "hidden tab", "abandon", "abort", "early end", "end all", "disconnect"] as const)("on %s", (cause) => {
    seedReport();
    if (cause === "undo") {
      act(() => useGameStore.setState({ pendingUndoId: 1 }));
    } else if (cause === "rewind") {
      act(() => useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 })));
    } else if (cause === "new session") {
      act(() => useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 })));
    } else if (cause === "skip") {
      act(() => director.skip("all"));
    } else if (cause === "abandon") {
      act(() => director.abandon());
    } else if (cause === "abort") {
      act(() => useAnimationStore.getState().cancelPresentation());
    } else if (cause === "early end") {
      act(() => targetsIllegalHoldFor(BOLT)?.cancel());
    } else if (cause === "end all") {
      act(() => endTargetsIllegalHolds());
    } else if (cause === "disconnect") {
      act(() => useGameStore.getState().reset());
    } else {
      const prior = Object.getOwnPropertyDescriptor(document, "hidden");
      Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
      try {
        act(() => { document.dispatchEvent(new Event("visibilitychange")); });
      } finally {
        if (prior) Object.defineProperty(document, "hidden", prior);
        else Reflect.deleteProperty(document, "hidden");
      }
    }
    expectCleared();
  });
});
