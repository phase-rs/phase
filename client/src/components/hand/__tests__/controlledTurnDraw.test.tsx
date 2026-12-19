/**
 * A controlled turn (Mindslaver, CR 723.1): the controller sits at seat 0 and plays seat 1's turn, so
 * the board puts seat 1's hand at the bottom and seat 0's across the table. The draw's row follows
 * what the board really mounts for that state, not a row the test supplies.
 */
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { resetDrawApproachEstimate } from "../../../animation/drawApproach.ts";
import { presentationCancelEpoch } from "../../../animation/presentationTail.ts";
import type { ActiveHandDraw } from "../../../animation/presenters/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { nextGameSessionGeneration, useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { HandDrawAnimation } from "../../animation/HandDrawAnimation.tsx";
import { drawAnchors } from "../../animation/cardVfx/cardAnchors.ts";
import { OpponentHand } from "../OpponentHand.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false, advanceFailedSource: () => {} }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({ useEngineCardData: () => null }));

const CONTROLLED_CARD = 11;
const CONTROLLER_CARD = 12;

function controlledTurn() {
  const drawn = gameObjectFactory.instant().withId(CONTROLLED_CARD).inHand().ownedBy(1).named("Opt").build();
  const own = gameObjectFactory.instant().withId(CONTROLLER_CARD).inHand().ownedBy(0).named("Shock").build();
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: [CONTROLLER_CARD] }, { id: 1, hand: [CONTROLLED_CARD] })
    .withObjects(own, drawn)
    .activePlayer(1)
    .inPhase("PreCombatMain")
    .priority(1)
    .build();
  // CR 723.1: seat 0 controls seat 1 for the whole turn.
  return { ...state, turn_decision_controller: 0 };
}

beforeEach(() => {
  resetDrawApproachEstimate();
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({ handSort: "none", animationSpeedMultiplier: 1 });
  useUiStore.setState({ handFilter: "none", mobileHandOpen: false, boardChoiceLayerActive: false });
  const gameState = controlledTurn();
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
  cleanup();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

describe("a controlled turn's draw", () => {
  it("lands in the bottom hand with no opponent clip or half-turn", () => {
    const { container } = render(<><PlayerHand /><OpponentHand /></>);
    // What the board mounts: the controlled player's hand at the bottom, the controller's across the table.
    expect(container.querySelector('[data-draw-hand="1"]')).not.toBeNull();
    expect(container.querySelector('[data-opponent-hand="0"]')).not.toBeNull();
    expect(container.querySelector('[data-opponent-hand="1"]')).toBeNull();
    // jsdom lays nothing out: mark the mounted rows as rendered, as a browser would.
    for (const row of container.querySelectorAll<HTMLElement>("[data-draw-hand], [data-opponent-hand]")) {
      Object.defineProperty(row, "offsetWidth", { configurable: true, value: 1000 });
    }

    const pose = { x: 300, y: 200, w: 120, h: 168, angleDeg: 0 };
    const intoControlled = drawAnchors({ from: "Library", to: "Hand", ownerId: 1 }, CONTROLLED_CARD, pose);
    const intoController = drawAnchors({ from: "Library", to: "Hand", ownerId: 0 }, CONTROLLER_CARD, pose);
    expect(intoControlled.opponentRow).toBeUndefined();
    expect(intoController.opponentRow).toBe(true);

    const flight = (anchors: typeof intoControlled, ownerId: number, objectId: number): ActiveHandDraw => ({
      id: ownerId + 1, objectId, ownerId, snapshotSeq: 1, projectionEpoch: useGameStore.getState().engineCommitEpoch,
      from: { x: 600, y: 100, w: 40, h: 56, angleDeg: 0 }, layer: "board",
      to: { x: 400, y: 100, w: 60, h: 84, angleDeg: 0 },
      snapshot: null, startsFaceUp: false, pace: 1, delayMs: 0, cancelEpoch: presentationCancelEpoch(),
      release: vi.fn(), complete: vi.fn(),
      ...(anchors.opponentRow && { opponentRow: true }),
    });
    render(<HandDrawAnimation draw={flight(intoControlled, 1, CONTROLLED_CARD)} />);
    const shell = document.querySelector<HTMLElement>("[data-hand-draw-flight]")!;
    expect(shell.parentElement!.style.clipPath).toBe("");
    expect((shell.firstElementChild as HTMLElement).style.transform).toBe("");
  });
});
