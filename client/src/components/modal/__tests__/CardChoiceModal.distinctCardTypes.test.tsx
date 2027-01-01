import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

// Both cards show the same card type, as a split card and an instant do.
const table = gameStateFactory
  .withPlayers({ id: 0, graveyard: [2, 3] }, 1)
  .withObjects(
    gameObjectFactory.creature().inGraveyard().named("Shows one type").withId(2).build(),
    gameObjectFactory.creature().inGraveyard().named("Other card").withId(3).build(),
  );
const prompt = table.chooseFromZoneChoice({
  cards: [2, 3],
  count: 2,
  constraint: { type: "DistinctCardTypes", categories: ["Creature", "Sorcery"] },
});

afterEach(() => {
  cleanup();
  useGameStore.setState(useGameStore.getInitialState(), true);
  useMultiplayerStore.setState(useMultiplayerStore.getInitialState(), true);
});

it.each([
  ["the engine's types", { 2: ["Creature", "Sorcery"], 3: ["Creature"] }, false],
  ["no published types", undefined, true],
] as const)("judges a distinct-type pick by %s", (_, choice_card_types, disabled) => {
  useMultiplayerStore.setState({ activePlayerId: 0 });
  setGameStoreForTest({
    gameState: {
      ...prompt.build(),
      derived: choice_card_types && {
        choice_card_types: { 2: [...choice_card_types[2]], 3: [...choice_card_types[3]] },
      },
    },
    gameMode: "online",
  });
  render(<CardChoiceModal />);
  fireEvent.click(screen.getByRole("button", { name: /Shows one type/ }));
  fireEvent.click(screen.getByRole("button", { name: /Other card/ }));
  expect(screen.getByRole("button", { name: /confirm/i })).toHaveProperty("disabled", disabled);
});
