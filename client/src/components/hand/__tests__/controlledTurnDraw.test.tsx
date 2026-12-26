/**
 * A controlled turn (Mindslaver, CR 723.1): the controller sits at seat 0 and plays seat 1's turn, so
 * the board puts seat 1's hand at the bottom and seat 0's across the table. The controlled player's
 * draw is presented by the real presenter on the board's own hands and life plates, and followed
 * frame by frame to its landing.
 */
import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { nextGameSessionGeneration, useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { OpponentHand } from "../OpponentHand.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: () => {} }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({ useEngineCardData: () => null }));

const CONTROLLED_CARD = 11;
const CONTROLLER_CARD = 12;
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

/** CR 723.1: seat 0 controls seat 1 for the whole turn; seat 1 starts with `hand` and draws the rest. */
function controlledTurn(drawn: boolean): GameState {
  const card = (zone: "inHand" | "inLibrary") => {
    const built = gameObjectFactory.instant().withId(CONTROLLED_CARD).ownedBy(1).named("Opt");
    return (zone === "inHand" ? built.inHand() : built.inLibrary()).build();
  };
  const own = gameObjectFactory.instant().withId(CONTROLLER_CARD).inHand().ownedBy(0).named("Shock").build();
  const state = gameStateFactory
    .withPlayers(
      { id: 0, hand: [CONTROLLER_CARD] },
      { id: 1, hand: drawn ? [CONTROLLED_CARD] : [], library: drawn ? [] : [CONTROLLED_CARD] },
    )
    .withObjects(own, card(drawn ? "inHand" : "inLibrary"))
    .activePlayer(1)
    .inPhase("PreCombatMain")
    .priority(1)
    .build();
  return { ...state, turn_decision_controller: 0 };
}

/** jsdom lays nothing out: every element gets a box, the top hand under its life plate, the bottom hand low. */
function layOutBoard() {
  const width = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth");
  const height = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", { configurable: true, get: () => 80 });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, get: () => 112 });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.matches("[data-player-hud]")) return new DOMRect(300, 20, 200, 60);
    // The committed card rests off the predicted slot, so a flight that lands elsewhere shows.
    if (this.matches("[data-draw-hand-card]")) return new DOMRect(420, 610, 80, 112);
    if (this.closest("[data-opponent-hand]")) return new DOMRect(300, 90, 80, 112);
    if (this.closest("[data-draw-hand], [data-player-hand]")) return new DOMRect(300, 600, 80, 112);
    return new DOMRect(10, 10, 40, 56);
  });
  return () => {
    if (width) Object.defineProperty(HTMLElement.prototype, "offsetWidth", width);
    if (height) Object.defineProperty(HTMLElement.prototype, "offsetHeight", height);
  };
}

let restoreLayout = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic", vfxQuality: "full", animationSpeedMultiplier: 1, handSort: "none",
  });
  useUiStore.setState({ handFilter: "none", mobileHandOpen: false, boardChoiceLayerActive: false });
  restoreLayout = layOutBoard();
  const gameState = controlledTurn(false);
  useGameStore.setState({
    gameMode: "local",
    adapter: buildEngineAdapterMock(gameState),
    gameState,
    waitingFor: gameState.waiting_for,
    legalActions: [],
    legalActionsByObject: {},
    gameSessionGeneration: nextGameSessionGeneration(),
    aiSeatIds: [],
  });
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  restoreLayout();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a controlled turn's draw", () => {
  it("is presented into the bottom hand, with no opponent clip or half-turn on any frame", async () => {
    const { container } = render(
      <>
        <PlayerHand />
        <OpponentHand />
        <div data-player-hud="0" />
        <div data-player-hud="1" />
        <AnimationOverlay containerRef={containerRef} />
      </>,
    );
    // What the board mounts: the controlled player's hand at the bottom, the controller's across the table.
    expect(container.querySelector('[data-draw-hand="1"]')).not.toBeNull();
    expect(container.querySelector('[data-opponent-hand="0"]')).not.toBeNull();
    expect(container.querySelector('[data-opponent-hand="1"]')).toBeNull();

    // The controller sees the draw in full (CR 723.4): the move and the draw, with the card face up to them.
    const pre = controlledTurn(false);
    const post = controlledTurn(true);
    const events: GameEvent[] = [
      { type: "ZoneChanged", data: { object_id: CONTROLLED_CARD, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id: CONTROLLED_CARD, player_id: 1, nth_in_turn: 1, nth_in_step: 1 } },
    ];
    const steps = normalizeEvents(events, { preEventState: pre, postEventState: post });
    expect(steps.flatMap(({ effects }) => effects).filter(({ drawFlight }) => drawFlight)).toHaveLength(1);

    let run!: Promise<void>;
    await act(async () => {
      useAnimationStore.setState({ animationNewState: post });
      run = director.play({ steps, snapshotSeq: 1, state: post });
    });
    let flights = 0;
    let clipped = false;
    let turned = false;
    let lastPlace = "";
    for (let elapsed = 0; elapsed < 3000; elapsed += 25) {
      await act(async () => { await vi.advanceTimersByTimeAsync(25); });
      // The engine's commit arrives while the card is in the air; the flight then settles on its slot.
      if (elapsed === 500) {
        act(() => { useGameStore.setState({ gameState: post, lastCommittedSeq: 1 }); });
      }
      for (const shell of document.querySelectorAll<HTMLElement>("[data-hand-draw-flight]")) {
        flights = Math.max(flights, document.querySelectorAll("[data-hand-draw-flight]").length);
        clipped ||= (shell.parentElement?.style.clipPath ?? "") !== "";
        turned ||= (shell.firstElementChild as HTMLElement).style.transform !== "";
        lastPlace = shell.style.transform;
      }
    }
    await act(async () => { await run; });
    expect(flights, "the presenter flew the controlled player's draw").toBe(1);
    expect(document.querySelectorAll("[data-hand-draw-flight]"), "the flight landed and left").toHaveLength(0);
    expect(clipped).toBe(false);
    expect(turned).toBe(false);
    // A flight also leaves when its destination is missing for a few frames, so the place it left from
    // must be the committed card's own box in the bottom hand (the shell is laid out at 10,10).
    const card = container.querySelector<HTMLElement>(`[data-draw-hand="1"] [data-draw-hand-card="${CONTROLLED_CARD}"]`);
    expect(card, "the committed card is in the bottom hand").not.toBeNull();
    const { left, top } = card!.getBoundingClientRect();
    expect(lastPlace.startsWith(`translate(${left - 10}px, ${top - 10}px)`), lastPlace).toBe(true);
  });
});
