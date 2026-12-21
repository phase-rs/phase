import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildGameState,
  buildLegalActionsResult,
  buildManaPaymentWaitingFor,
  buildPendingCast,
  buildPlayers,
  buildStackEntry,
} from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";

vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
// vi.mock is hoisted above the static imports, so React can only be reached
// through a dynamic import inside the factory.
vi.mock("../../animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn(async () => undefined) }));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const BOLT = 31;

/** Lightning Bolt — “Lightning Bolt deals 3 damage to any target.” */
const bolt = (zone: "Hand" | "Stack") => buildGameObject({
  id: BOLT,
  card_id: BOLT,
  name: "Lightning Bolt",
  zone,
  display_visible_to_viewer: true,
  card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
});

/** CR 733.1: an undone cast returns its card to its origin zone. */
const CANCELLED: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: BOLT, returned_to: "Hand" },
};

function states(): { pre: GameState; post: GameState } {
  const players = buildPlayers([{ id: 0, hand: [BOLT] }, { id: 1 }]);
  const pre = buildGameState({
    players,
    objects: buildObjectMap(bolt("Hand")),
    stack: [buildStackEntry({ id: BOLT, source_id: BOLT, controller: 0 })],
    waiting_for: buildManaPaymentWaitingFor(),
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: BOLT }),
  });
  const post = buildGameState({ players, objects: buildObjectMap(bolt("Hand")) });
  return { pre, post };
}

beforeEach(() => {
  vi.useFakeTimers();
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

describe("MobileHandDrawer over a cancelled cast return", () => {
  it("settles the return flight and releases its veil when the drawer opens mid-flight", () => {
    const { pre, post } = states();
    const steps = normalizeEvents([CANCELLED], { preEventState: pre, postEventState: post });
    expect(steps).toHaveLength(1);
    expect(steps[0]!.duration).toBe(0);

    // The stack surface and the held copy the return leaves from are on screen.
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(600, 100, 200, 300);
    const hold = document.createElement("div");
    hold.setAttribute("data-pending-cast-hold", String(BOLT));
    hold.getBoundingClientRect = () => new DOMRect(620, 160, 100, 140);
    Object.defineProperty(hold, "offsetWidth", { value: 100 });
    Object.defineProperty(hold, "offsetHeight", { value: 140 });
    // The returned card's board hand slot is the flight's destination.
    const fan = document.createElement("div");
    fan.setAttribute("data-draw-hand", "0");
    const handCard = document.createElement("div");
    handCard.setAttribute("data-draw-hand-card", String(BOLT));
    handCard.getBoundingClientRect = () => new DOMRect(120, 520, 60, 84);
    Object.defineProperty(handCard, "offsetWidth", { value: 60 });
    Object.defineProperty(handCard, "offsetHeight", { value: 84 });
    fan.append(handCard);
    document.body.append(panel, hold, fan);

    act(() => {
      useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
      const animation = useAnimationStore.getState();
      animation.setAnimationNewState(post);
      animation.enqueueSteps(steps, 1);
    });
    const { unmount } = render(<>
      <AnimationOverlay containerRef={containerRef} />
      <MobileHandDrawer />
    </>);
    try {
      expect(useAnimationStore.getState().activeStep).not.toBeNull();

      act(() => {
        useGameStore.getState().commitEngineSnapshot(
          { state: post, seq: 1, legalResult: buildLegalActionsResult() },
          { events: [CANCELLED], presentedEvents: [CANCELLED] },
        );
        // The commit cleared the pending cast, so the real held copy is gone.
        hold.remove();
      });
      expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(true);
      expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).not.toBeNull();

      act(() => { useUiStore.getState().setMobileHandOpen(true); });

      expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Hand")).toBe(false);
      expect(useAnimationStore.getState().flightVeiledObjectIds.has(BOLT)).toBe(false);
      expect(document.querySelector('[data-board-card-flight="stack-transfer"]')).toBeNull();
    } finally {
      unmount();
    }
  });
});
