import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameObject, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import type { QuietRemoval } from "../../../animation/presenters/types.ts";
import { cancelPresentationTails, discardPresentationTail } from "../../../animation/presentationTail.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

const activeBoxes = vi.hoisted(() => ({ boxes: [] as QuietRemoval[] }));

vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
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
vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(),
  dispatchInteraction: vi.fn(),
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const ELVES = 7;
const CAST: GameAction = { type: "CastSpell", data: { object_id: ELVES, card_id: ELVES, targets: [] } };

/** Llanowar Elves in `zone`, visible to its controller's viewer. */
function llanowar(zone: "Battlefield" | "Graveyard" | "Hand"): GameObject {
  return gameObjectFactory.creature(1, 1).withId(ELVES).named("Llanowar Elves").params({
    zone,
    entered_battlefield_turn: zone === "Battlefield" ? 1 : null,
    display_visible_to_viewer: true,
  }).build();
}

function stateWith(elves: GameObject, hand: number[] = [], graveyard: number[] = []): GameState {
  return gameStateFactory
    .withPlayers({ id: 0, hand, library: [], graveyard }, 1)
    .withObjects(elves)
    .activePlayer(0)
    .inPhase("PreCombatMain")
    .priority(0)
    .build();
}

function boardAnchor() {
  const card = document.createElement("div");
  card.setAttribute("data-permanent-card", String(ELVES));
  card.getBoundingClientRect = () => new DOMRect(300, 200, 63, 88);
  Object.defineProperty(card, "offsetWidth", { configurable: true, value: 63 });
  Object.defineProperty(card, "offsetHeight", { configurable: true, value: 88 });
  document.body.append(card);
}

function graveyardPile() {
  const pile = document.createElement("div");
  pile.setAttribute("data-graveyard-pile", "0");
  pile.setAttribute("data-grouped-ids", String(ELVES));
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

describe("PlayerHand with a real quiet departure", () => {
  it("keeps the card Raise Dead returns to hand playable while its Toxic Deluge graveyard departure still plays", async () => {
    // Toxic Deluge: "All creatures get -X/-X until end of turn." Llanowar Elves dies (a quiet departure).
    // Raise Dead: "Return target creature card from your graveyard to your hand."
    const steps = normalizeEvents([
      { type: "ZoneChanged", data: { object_id: ELVES, from: "Battlefield", to: "Graveyard" } },
    ], { quietRemovalPresentation: "classic" });
    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].quietRemoval).toMatchObject({ look: "graveyard" });

    const pre = stateWith(llanowar("Battlefield"));
    const departed = stateWith(llanowar("Graveyard"), [], [ELVES]);
    const returned = stateWith(llanowar("Hand"), [ELVES], []);

    boardAnchor();
    graveyardPile();
    hud();
    act(() => {
      useGameStore.setState({
        gameMode: "local",
        gameState: pre,
        waitingFor: pre.waiting_for,
        spellCosts: {},
        legalActions: [],
        legalActionsByObject: {},
        lastCommittedSeq: 0,
      });
    });
    const { container, unmount } = render(<>
      <PlayerHand />
      <AnimationOverlay containerRef={containerRef} />
    </>);
    let run!: Promise<void>;
    try {
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: departed });
      });
      expect(activeBoxes.boxes).toHaveLength(1);
      expect(container.querySelector("[data-quiet-removal='graveyard']")).not.toBeNull();
      // The real departure holds only the zone the creature left.
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Graveyard")).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Hand")).toBe(false);

      // The departure's snapshot commits with the creature in the graveyard...
      act(() => {
        useGameStore.setState({ gameState: departed, waitingFor: departed.waiting_for, lastCommittedSeq: 1 });
      });
      // ...then a later commit returns it to hand while the departure is still playing.
      act(() => {
        useGameStore.setState({
          gameState: returned,
          waitingFor: returned.waiting_for,
          legalActions: [CAST],
          legalActionsByObject: { [String(ELVES)]: [CAST] },
          lastCommittedSeq: 2,
        });
      });
      expect(useAnimationStore.getState().activeStep).not.toBeNull();
      expect(activeBoxes.boxes).toHaveLength(1);
      expect(container.querySelector("[data-quiet-removal='graveyard']")).not.toBeNull();
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Battlefield")).toBe(true);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Graveyard")).toBe(false);
      expect(flightVeilCovers(useAnimationStore.getState(), ELVES, "Hand")).toBe(false);

      const handCard = container.querySelector<HTMLElement>(
        `[data-hand-card][data-object-id="${ELVES}"]`,
      );
      expect(handCard).not.toBeNull();
      expect(handCard!.style.visibility).toBe("");
      fireEvent.doubleClick(handCard!);
      expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
    } finally {
      act(() => { activeBoxes.boxes[0]?.complete(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      await act(async () => { await run; });
      unmount();
      discardPresentationTail(1);
    }
  });
});
