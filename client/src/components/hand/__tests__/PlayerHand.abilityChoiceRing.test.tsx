import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

const RING = "shadow-[0_0_0_2px_#67e8f9,0_0_14px_4px_rgba(103,232,249,0.55)]";
const GRAVEYARD_CARD = 311;
const HAND_CARD = 312;
const OTHER_HAND_CARD = 313;

function castSpell(objectId: number): GameAction {
  return { type: "CastSpell", data: { object_id: objectId, card_id: 1, targets: [] } };
}

const ringIn = (el: Element | null) => el?.querySelector('[data-ability-choice-ring="true"]') ?? null;

describe("PlayerHand activation-confirm ring", () => {
  beforeEach(() => {
    // Lingering Souls (flashback from the graveyard) and two cards in hand.
    const graveyardCard = gameObjectFactory.withId(GRAVEYARD_CARD).inGraveyard().named("Lingering Souls").build();
    const handCard = gameObjectFactory.withId(HAND_CARD).inHand().named("Lightning Bolt").build();
    const otherCard = gameObjectFactory.withId(OTHER_HAND_CARD).inHand().named("Giant Growth").build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [HAND_CARD, OTHER_HAND_CARD], graveyard: [GRAVEYARD_CARD] }, 1)
      .withObjects(graveyardCard, handCard, otherCard)
      .build();
    useGameStore.setState({
      gameState,
      spellCosts: {},
      legalActionsByObject: { [String(GRAVEYARD_CARD)]: [castSpell(GRAVEYARD_CARD)] },
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ pendingAbilityChoice: null, abilityChoicePeeked: false });
    useGameStore.setState({ gameState: null, spellCosts: {}, legalActionsByObject: {} });
  });

  it("rings only the hand card the chooser names, and drops it when the chooser closes", () => {
    const { container } = render(<PlayerHand />);
    const bolt = container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`);
    const growth = container.querySelector(`[data-hand-card][data-object-id="${OTHER_HAND_CARD}"]`);
    expect(ringIn(bolt)).toBeNull();

    act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: HAND_CARD, actions: [castSpell(HAND_CARD)] }));
    expect(ringIn(bolt)).toHaveClass(RING, "pointer-events-none");
    expect(ringIn(growth)).toBeNull();

    act(() => useUiStore.getState().setPendingAbilityChoice(null));
    expect(ringIn(bolt)).toBeNull();
  });

  it("rings a flashback fan card from the graveyard", () => {
    const { container } = render(<PlayerHand />);
    const souls = container.querySelector(`[data-zone-fan-card][data-object-id="${GRAVEYARD_CARD}"]`);
    expect(ringIn(souls)).toBeNull();

    act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: GRAVEYARD_CARD, actions: [castSpell(GRAVEYARD_CARD)] }));
    expect(ringIn(souls)).toHaveClass(RING);

    act(() => useUiStore.getState().setPendingAbilityChoice(null));
    expect(ringIn(souls)).toBeNull();
  });

  it("keeps the ring while the chooser is peeked away", () => {
    const { container } = render(<PlayerHand />);
    const bolt = container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`);
    act(() => {
      useUiStore.getState().setPendingAbilityChoice({ objectId: HAND_CARD, actions: [castSpell(HAND_CARD)] });
      useUiStore.getState().setAbilityChoicePeeked(true);
    });
    expect(ringIn(bolt)).not.toBeNull();
  });
});
