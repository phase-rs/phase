import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  dispatchInteraction: vi.fn(),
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

  it("matches the slim-hand chooser ring to the visible card corners", () => {
    const { container, getByAltText } = render(<PlayerHand slimBar />);
    const bolt = container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`);
    act(() => useUiStore.getState().setPendingAbilityChoice({ objectId: HAND_CARD, actions: [castSpell(HAND_CARD)] }));

    expect(getByAltText("Lightning Bolt")).toHaveClass("hand-fan-radius");
    expect(ringIn(bolt)).toHaveClass("hand-fan-radius", RING);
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

describe("PlayerHand foretell confirmation (#11675)", () => {
  // Saw It Coming — {1}{U}{U} Instant, "Counter target spell. Foretell {1}{U}".
  function seedHand(actions: GameAction[]): void {
    const sawItComing = gameObjectFactory
      .instant()
      .inHand()
      .withId(HAND_CARD)
      .named("Saw It Coming")
      .withCost(["Blue", "Blue"], 1)
      .colored("Blue")
      .foretell(["Blue"], 1)
      .build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, hand: [HAND_CARD] }, 1)
      .withObjects(sawItComing)
      .activePlayer(0)
      .inPhase("PreCombatMain")
      .priority(0)
      .build();
    useGameStore.setState({
      gameMode: "local",
      gameState,
      waitingFor: gameState.waiting_for,
      spellCosts: {},
      legalActions: actions,
      legalActionsByObject: { [String(HAND_CARD)]: actions },
    });
  }

  const doubleClickHandCard = (container: HTMLElement) =>
    fireEvent.doubleClick(
      container.querySelector(`[data-hand-card][data-object-id="${HAND_CARD}"]`) as HTMLElement,
    );

  afterEach(() => {
    cleanup();
    vi.mocked(dispatchAction).mockReset();
    useUiStore.setState({ pendingAbilityChoice: null });
    useGameStore.setState({
      gameMode: null,
      gameState: null,
      waitingFor: null,
      spellCosts: {},
      legalActions: [],
      legalActionsByObject: {},
    });
  });

  // CR 702.143a: foretelling pays {2} and exiles the card face down, so a lone
  // Foretell opens the chooser instead of firing on the double-click.
  it("asks before foretelling when Foretell is the card's only action", () => {
    const foretell: GameAction = { type: "Foretell", data: { object_id: HAND_CARD, card_id: HAND_CARD } };
    seedHand([foretell]);

    const { container } = render(<PlayerHand />);
    doubleClickHandCard(container);

    expect(dispatchAction).not.toHaveBeenCalled();
    expect(useUiStore.getState().pendingAbilityChoice).toEqual({ objectId: HAND_CARD, actions: [foretell] });
  });

  // Reach guard: the same seeding with a lone cast dispatches it, so the
  // double-click above does reach `playCard`.
  it("still casts directly when CastSpell is the card's only action", () => {
    const cast = castSpell(HAND_CARD);
    seedHand([cast]);

    const { container } = render(<PlayerHand />);
    doubleClickHandCard(container);

    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith(cast);
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
  });
});
