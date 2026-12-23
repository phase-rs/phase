import { act, cleanup, render } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";

import { useGameStore, type GameMode } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameStateFactory, playerFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

/** Four players; seat 0, the one on screen, has an empty hand. */
function setBoard(gameMode: GameMode, seatZeroOut: boolean) {
  useGameStore.setState({
    gameMode,
    gameState: gameStateFactory
      .withPlayers(playerFactory.withId(0).build({ is_eliminated: seatZeroOut }), 1, 2, 3)
      .build(),
    spellCosts: {},
    legalActionsByObject: {},
  });
}

const probe = (container: HTMLElement) => container.querySelector("[data-hand-peek-probe]");

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ isSpectator: false });
  useGameStore.setState({ gameMode: null, gameState: null, spellCosts: {}, legalActionsByObject: {} });
});

it("keeps room for an empty hand until its player is out of the game", () => {
  setBoard("online", false);
  const { container } = render(<PlayerHand slimBar />);
  expect(probe(container)).not.toBeNull();
  act(() => {
    setBoard("online", true);
    // What GameProvider does when the server turns a player who lost into a watcher.
    useMultiplayerStore.setState({ isSpectator: true });
  });
  expect(probe(container)).toBeNull();
});

it("keeps that room for a spectator after the seat they watch leaves the game", () => {
  setBoard("spectate", false);
  const { container } = render(<PlayerHand slimBar />);
  expect(probe(container)).not.toBeNull();
  act(() => setBoard("spectate", true));
  expect(probe(container)).not.toBeNull();
});
