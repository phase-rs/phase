import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(),
  dispatchInteraction: vi.fn(),
}));

const HAND_CARD = 312;
const RAISE_DEAD = 311;
const CAST: GameAction = { type: "CastSpell", data: { object_id: HAND_CARD, card_id: HAND_CARD, targets: [] } };

beforeEach(() => {
  useAnimationStore.getState().clearQueue();
  // Raise Dead: "Return target creature card from your graveyard to your hand."
  const raiseDead = gameObjectFactory.sorcery().withId(RAISE_DEAD).inGraveyard().named("Raise Dead").build();
  const returned = gameObjectFactory.creature(1, 1).withId(HAND_CARD).inHand().named("Llanowar Elves").build();
  const gameState = gameStateFactory
    .withPlayers({ id: 0, hand: [HAND_CARD], graveyard: [RAISE_DEAD] }, 1)
    .withObjects(raiseDead, returned)
    .activePlayer(0)
    .inPhase("PreCombatMain")
    .priority(0)
    .build();
  useGameStore.setState({
    gameMode: "local",
    gameState,
    waitingFor: gameState.waiting_for,
    spellCosts: {},
    legalActions: [CAST],
    legalActionsByObject: { [String(HAND_CARD)]: [CAST] },
  });
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useUiStore.setState({ pendingAbilityChoice: null });
  useGameStore.getState().reset();
  vi.mocked(dispatchAction).mockReset();
});

it("keeps a card returned from the graveyard to hand playable while its graveyard departure is veiled", () => {
  const release = holdFlightVeil(HAND_CARD, "Graveyard");
  const { container } = render(<PlayerHand />);
  try {
    const handCard = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    )!;
    expect(handCard.style.visibility).toBe("");
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(HAND_CARD)).toBe(true);

    fireEvent.doubleClick(handCard);

    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(CAST);
  } finally {
    act(release);
  }
});
