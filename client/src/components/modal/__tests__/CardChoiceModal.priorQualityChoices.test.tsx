import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => vi.fn() }));

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
  useMultiplayerStore.setState({ playerNames: new Map() });
});

it("shows the other seat's creature type when opening directly on the first card pick", () => {
  const waitingFor: WaitingFor = {
    type: "ChooseFromZoneChoice",
    data: {
      player: 1,
      cards: [10],
      count: 1,
      up_to: true,
      source_id: 23,
      prior_quality_choices: [[1, "Bear"], [0, "Giant"]],
    },
  };
  const gameState = gameStateFactory
    .withPlayers({ id: 0 }, { id: 1 })
    .withObjects(gameObjectFactory.withId(10).build({ name: "Grizzly Bears", owner: 1, controller: 1, zone: "Graveyard" }))
    .build({ waiting_for: waitingFor, derived: { unique_authorized_submitter: 1 } });
  useMultiplayerStore.setState({ activePlayerId: 1, isSpectator: false, playerNames: new Map([[0, "Host"]]) });
  useGameStore.setState({ gameMode: "online", gameState, waitingFor, viewerInteraction: null });

  render(<CardChoiceModal />);

  expect(screen.getByText("Host · Giant")).toBeInTheDocument();
});
