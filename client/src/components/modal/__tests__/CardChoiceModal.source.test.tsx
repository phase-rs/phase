import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const table = gameStateFactory
  .withPlayers({ id: 0, hand: [2], graveyard: [3], library: [4, 5] }, 1)
  .withObjects(
    gameObjectFactory.creature().onBattlefield().named("Permanent").withId(1).build(),
    gameObjectFactory.creature().inHand().named("Hand card").withId(2).build(),
    gameObjectFactory.creature().inGraveyard().named("Grave card").withId(3).build(),
    gameObjectFactory.creature().inLibrary().named("First").withId(4).build(),
    gameObjectFactory.creature().inLibrary().named("Second").withId(5).build(),
  );
const discard = table.discardChoice({ cards: [2] });
const search = table.searchChoice({ cards: [4, 5] });
const effect = table.effectZoneChoice({ cards: [3] });
const dig = (mode: "Select" | "ReorderAllToLibraryTop") =>
  table.waitingFor({ type: "DigChoice", data: { mode, player: 0, cards: [4, 5], keep_count: 1 } });

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useGameStore.setState(useGameStore.getInitialState(), true);
  useMultiplayerStore.setState(useMultiplayerStore.getInitialState(), true);
});

it.each([
  ["discard routing", 768, table.discardChoice({ cards: [2], up_to: true })],
  ["search compact", 390, search],
  ["search full", 768, search],
  ["choose from zone", 768, table.chooseFromZoneChoice({ cards: [3], count: 1 })],
  ["effect zone compact", 390, effect],
  ["effect zone full", 768, effect],
  ["discard compact", 390, discard],
  ["discard full", 768, discard],
  ["dig select", 768, dig("Select")],
  ["dig reorder", 768, dig("ReorderAllToLibraryTop")],
  ["reveal", 768, table.waitingFor({ type: "RevealChoice", data: { player: 0, cards: [2], filter: null } })],
] as const)("names the dialog with the published source for %s", (_, height, prompt) => {
  vi.stubGlobal("innerHeight", height);
  useMultiplayerStore.setState({ activePlayerId: 0 });
  const choice_source = { name: "Published spell", object_id: 1 };
  setGameStoreForTest({ gameState: { ...prompt.build(), derived: { choice_source } }, gameMode: "online" });
  render(<CardChoiceModal />);
  expect(screen.getByRole("dialog")).toHaveAccessibleName(/Published spell/);
});
