import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import {
  castOfferWaitingForFactory,
  gameStateFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { AdventureCastModal } from "../AdventureCastModal.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

const creatureAction = {
  type: "ChooseAdventureFace" as const,
  data: { creature: true },
};
const adventureAction = {
  type: "ChooseAdventureFace" as const,
  data: { creature: false },
};

function adventureState(player = 0, zone: "Hand" | "Graveyard" = "Hand") {
  const card = gameObjectFactory.creature(2, 2).withId(157).named("Hildibrand Manderville");
  const hildibrand = (zone === "Graveyard" ? card.inGraveyard() : card.inHand()).build();

  return gameStateFactory
    .withPlayers(0, 1)
    .withObjects(hildibrand)
    .waitingFor(
      castOfferWaitingForFactory
        .forPlayer(player)
        .adventure(hildibrand.id, hildibrand.card_id)
        .build(),
    )
    .build();
}

describe("AdventureCastModal", () => {
  afterEach(() => {
    cleanup();
    dispatchMock.mockReset();
  });

  it("does not call a sorcery normal half a creature", () => {
    const card = gameObjectFactory.sorcery().withId(157).named("Twice Upon a Time").inHand().build();
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .withObjects(card)
      .waitingFor(
        castOfferWaitingForFactory.forPlayer(0).adventure(card.id, card.card_id).build(),
      )
      .build();
    setGameStoreForTest({ gameState, legalActions: [creatureAction, adventureAction] });

    render(<AdventureCastModal />);

    expect(screen.getByRole("button", { name: /^Cast Twice Upon a Time$/ })).toBeInTheDocument();
    expect(
      screen.queryByText("Cast as the creature or as the Adventure spell."),
    ).not.toBeInTheDocument();
  });

  it("renders and dispatches only the engine-authorized Adventure face from the graveyard", () => {
    const gameState = adventureState(0, "Graveyard");
    setGameStoreForTest({ gameState, legalActions: [adventureAction] });

    render(<AdventureCastModal />);

    expect(
      screen.queryByRole("button", { name: /^Cast Hildibrand Manderville \(Creature\)$/ }),
    ).not.toBeInTheDocument();

    expect(
      screen.queryByText("Cast as the creature or as the Adventure spell."),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Cast Adventure \(Adventure\)$/ }));
    expect(dispatchMock).toHaveBeenCalledWith(adventureAction);
  });

  it("renders both engine-authorized faces and preserves their exact actions", () => {
    const gameState = adventureState();
    setGameStoreForTest({ gameState, legalActions: [creatureAction, adventureAction] });

    render(<AdventureCastModal />);

    expect(screen.getByText("Cast as the creature or as the Adventure spell.")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: /^Cast Hildibrand Manderville \(Creature\)$/ }),
    );
    fireEvent.click(screen.getByRole("button", { name: /^Cast Adventure \(Adventure\)$/ }));

    expect(dispatchMock).toHaveBeenNthCalledWith(1, creatureAction);
    expect(dispatchMock).toHaveBeenNthCalledWith(2, adventureAction);
  });

  it("does not render for another player's CastOffer", () => {
    const gameState = adventureState(1);
    setGameStoreForTest({ gameState, legalActions: [adventureAction] });

    render(<AdventureCastModal />);

    expect(screen.queryByRole("heading", { name: "Choose a Face" })).not.toBeInTheDocument();
  });
});
