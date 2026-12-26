import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as FramerMotion from "framer-motion";

import type { GameAction } from "../../../adapter/types.ts";
import { resetDrawApproachEstimate } from "../../../animation/drawApproach.ts";
import type { ActiveHandDraw } from "../../../animation/presenters/types.ts";
import { presentationCancelEpoch } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { nextGameSessionGeneration, useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { HandDrawAnimation } from "../../animation/HandDrawAnimation.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

const imageState = vi.hoisted(() => ({ src: null as string | null, isLoading: true }));

vi.mock("../../../hooks/useCardImage.ts", async () => {
  // The factory is hoisted above the file's static imports.
  const { useState } = await import("react");
  return {
    useCardImage: () => {
      const [failed, setFailed] = useState(false);
      return {
        src: failed ? null : imageState.src,
        isLoading: imageState.isLoading,
        isRotated: false,
        isFlip: false,
        advanceFailedSource: () => setFailed(true),
      };
    },
    useCardBackImage: () => ({ src: "back.png", isLoading: false }),
  };
});
vi.mock("../../../hooks/useEngineCardData.ts", () => ({ useEngineCardData: () => null }));

// Captures each hand card's `transition` prop so the fan's per-card delay is
// observable; the test DOM never runs framer-motion's animation clock.
const handTransitions = vi.hoisted(() => new Map<number, { delay?: number }>());

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  // The factory runs hoisted above the file's static imports, so React is
  // loaded dynamically like the card-image mock above.
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const id = props["data-object-id"];
    if (props["data-hand-card"] !== undefined && typeof id === "number") {
      const transition = props.transition;
      if (transition && typeof transition === "object") {
        handTransitions.set(id, transition as { delay?: number });
      }
    }
    return React.createElement(actual.motion.div as React.ElementType, { ...props, ref });
  });
  const motion = new Proxy(actual.motion, {
    get: (target, key, receiver) => (key === "div" ? Div : Reflect.get(target, key, receiver)),
  });
  return { ...actual, motion };
});

const HAND_CARD = 302;
const CAST: GameAction = { type: "CastSpell", data: { object_id: HAND_CARD, card_id: HAND_CARD, targets: [] } };

function drawFrames() {
  let pending: FrameRequestCallback | undefined;
  let clock = 0;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    pending = callback;
    return 1;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => { pending = undefined; });
  vi.spyOn(performance, "now").mockImplementation(() => clock);
  return {
    advance: (now: number) => {
      clock = now;
      return act(() => { pending?.(now); });
    },
  };
}

function drawFixture(seq: number, release: () => void): ActiveHandDraw {
  const { engineCommitEpoch } = useGameStore.getState();
  return {
    id: 1, objectId: HAND_CARD, ownerId: 0, snapshotSeq: seq, projectionEpoch: engineCommitEpoch,
    from: { x: 600, y: 100, w: 40, h: 56, angleDeg: 0 },
    layer: "board",
    to: { x: 400, y: 100, w: 60, h: 84, angleDeg: 0 },
    snapshot: null, startsFaceUp: false, pace: 1, delayMs: 0, cancelEpoch: presentationCancelEpoch(),
    release: vi.fn(release), complete: vi.fn(),
  };
}

beforeEach(() => {
  resetDrawApproachEstimate();
  imageState.src = null;
  imageState.isLoading = true;
  handTransitions.clear();
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({
    handSort: "none", animationSpeedMultiplier: 1, spellPaymentMode: "auto", confirmActivations: false,
  });
  useUiStore.setState({
    handFilter: "none", inspectedObjectId: null, boardChoiceLayerActive: false,
    mobileHandOpen: false, pendingAbilityChoice: null, debugInteractionMode: false,
    manualManaOverride: false,
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState({ inspectedObjectId: null });
  vi.restoreAllMocks();
});

describe.each([
  { state: "pending", src: null, isLoading: true },
  { state: "failed", src: "missing.png", isLoading: false },
])("a drawn hand card whose art is $state", ({ state, src, isLoading }) => {
  it("becomes visible and playable as soon as its flight lands", async () => {
    imageState.src = src;
    imageState.isLoading = isLoading;
    const card = gameObjectFactory.instant().withId(HAND_CARD).inHand().named("Opt").build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [HAND_CARD] }, 1)
      .withObjects(card)
      .activePlayer(0)
      .inPhase("PreCombatMain")
      .priority(0)
      .build();
    const adapter = buildEngineAdapterMock(gameState);
    const seq = 700;
    useGameStore.setState({
      gameMode: "local",
      adapter,
      gameState,
      waitingFor: gameState.waiting_for,
      legalActions: [CAST],
      legalActionsByObject: { [String(HAND_CARD)]: [CAST] },
      gameSessionGeneration: nextGameSessionGeneration(),
      pendingUndoId: null,
      lastCommittedSeq: seq,
      aiSeatIds: [],
      manaPaymentPreviewSourceIds: [],
      spellCosts: {},
      stateHistory: [],
      eventHistory: [],
      logHistory: [],
      nextLogSeq: 0,
    });
    const releaseVeil = useAnimationStore.getState().holdDrawVeil(HAND_CARD);
    const draw = drawFixture(seq, releaseVeil);
    const { advance } = drawFrames();
    const { container, unmount } = render(<>
      <PlayerHand />
      <HandDrawAnimation draw={draw} />
    </>);
    try {
      const handCard = container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${HAND_CARD}"]`)!;
      expect(handCard.style.visibility).toBe("hidden");
      const target = container.querySelector<HTMLElement>(`[data-draw-hand-card="${HAND_CARD}"]`)!;
      Object.defineProperties(target, { offsetWidth: { value: 60 }, offsetHeight: { value: 84 } });
      target.getBoundingClientRect = () => new DOMRect(460, 60, 60, 84);
      const art = target.querySelector("img");
      if (art) {
        Object.defineProperties(art, { offsetWidth: { value: 60 }, offsetHeight: { value: 84 } });
      }
      if (state === "failed") {
        expect(art).not.toBeNull();
        fireEvent.error(art!);
        expect(target.querySelector("img")).toBeNull();
        expect(target.querySelector('[data-testid="card-art-fallback"]')).not.toBeNull();
      }
      // happy-dom rejects framer-motion's authored transform strings in DOMMatrix.
      for (let node: HTMLElement | null = target; node && node !== document.body; node = node.parentElement) {
        node.style.transform = "none";
      }

      advance(500);
      expect(draw.release).not.toHaveBeenCalled();
      expect(handCard.style.visibility).toBe("hidden");

      advance(700);
      // The first fan sample is never at rest; the next frame confirms it.
      expect(draw.release).not.toHaveBeenCalled();
      advance(716);
      expect(draw.release).toHaveBeenCalledTimes(1);
      expect(handCard.style.visibility).toBe("");

      fireEvent.doubleClick(handCard);
      await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledExactlyOnceWith(CAST, 0));
    } finally {
      unmount();
      releaseVeil();
    }
  });
});

describe.each([
  { layout: "wide", slimBar: false },
  { layout: "slim", slimBar: true },
])("a draw in flight opens the hand fan together ($layout)", ({ slimBar }) => {
  it("drops the per-card re-fan stagger while a draw veil is held", () => {
    const hand = [401, 402, 403];
    const cards = hand.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand }, 1)
      .withObjects(...cards)
      .activePlayer(0)
      .inPhase("PreCombatMain")
      .priority(0)
      .build();
    useGameStore.setState({
      gameMode: "local",
      gameState,
      waitingFor: gameState.waiting_for,
      spellCosts: {},
      legalActions: [],
      legalActionsByObject: {},
    });
    // Veil an object outside the hand: the draw itself is still in flight.
    const release = useAnimationStore.getState().holdDrawVeil(999);
    const { container, unmount } = render(<PlayerHand slimBar={slimBar} />);
    try {
      expect(container.querySelectorAll("[data-hand-card]")).toHaveLength(hand.length);
      for (const id of hand) {
        expect(handTransitions.get(id)?.delay).toBe(0);
      }

      act(() => release());
      expect(handTransitions.get(hand[0])?.delay).toBe(0);
      expect(handTransitions.get(hand[1])?.delay).toBeCloseTo(1 * 0.03);
      expect(handTransitions.get(hand[2])?.delay).toBeCloseTo(2 * 0.03);
    } finally {
      unmount();
      release();
    }
  });
});
