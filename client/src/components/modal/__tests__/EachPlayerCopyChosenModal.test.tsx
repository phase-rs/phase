import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatch = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatch,
}));

afterEach(() => {
  cleanup();
  dispatch.mockClear();
});

it("shows single-pick instructions and submits exactly one of two eligible creatures", () => {
  const bears = gameObjectFactory.creature(2, 2).onBattlefield().named("Grizzly Bears").build();
  const dragon = gameObjectFactory.creature(5, 5).onBattlefield().named("Shivan Dragon").build();
  const gameState = gameStateFactory
    .withPlayers(0, 1)
    .withObjects(bears, dragon)
    .eachPlayerCopyChosen({
      max: 1,
      eligible: [{ Object: bears.id }, { Object: dragon.id }],
    })
    .build();

  useMultiplayerStore.setState({ activePlayerId: 0 });
  setGameStoreForTest({ gameMode: "online", gameState });
  render(<CardChoiceModal />);

  expect(screen.getByText("Choose a creature to copy")).toBeInTheDocument();
  expect(screen.getByText("The creature you choose is copied.")).toBeInTheDocument();
  expect(screen.queryByText(/\+1\/\+1 counters/)).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Grizzly Bears" }));
  fireEvent.click(screen.getByRole("button", { name: "Shivan Dragon" }));
  fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

  expect(dispatch).toHaveBeenCalledExactlyOnceWith({
    type: "SelectTargets",
    data: { targets: [{ Object: bears.id }] },
  });
});
