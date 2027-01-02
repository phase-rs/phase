import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

// Commit // Memory is instant // sorcery, but its serialized card_types show
// only the instant half.
const table = gameStateFactory
  .withPlayers({ id: 0, library: [2, 3] }, 1)
  .withObjects(
    gameObjectFactory.instant().inLibrary().named("Commit").withId(2).build(),
    gameObjectFactory.instant().inLibrary().named("Opt").withId(3).build(),
  );
const prompt = table.chooseFromZoneChoice({
  cards: [2, 3],
  count: 2,
  constraint: { type: "DistinctCardTypes", categories: ["Instant", "Sorcery"] },
});

beforeEach(() => {
  dispatchMock.mockClear();
  useMultiplayerStore.setState({ activePlayerId: 0 });
});

afterEach(() => {
  cleanup();
  useGameStore.setState(useGameStore.getInitialState(), true);
  useMultiplayerStore.setState(useMultiplayerStore.getInitialState(), true);
});

function pickBoth() {
  render(<CardChoiceModal />);
  fireEvent.click(screen.getByRole("button", { name: /Commit/ }));
  fireEvent.click(screen.getByRole("button", { name: /Opt/ }));
  return screen.getByRole("button", { name: /confirm/i });
}

it("submits a split card and an instant under the engine's card types", () => {
  setGameStoreForTest({
    gameState: {
      ...prompt.build(),
      derived: { choice_card_types: { 2: ["Instant", "Sorcery"], 3: ["Instant"] } },
    },
    gameMode: "online",
  });

  fireEvent.click(pickBoth());

  expect(dispatchMock).toHaveBeenCalledWith({
    type: "SelectCards",
    data: { cards: [2, 3] },
  });
});

it("judges by the card's own types when the engine publishes none", () => {
  setGameStoreForTest({ gameState: prompt.build(), gameMode: "online" });

  expect(pickBoth()).toHaveProperty("disabled", true);
});
