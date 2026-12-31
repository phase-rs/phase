import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { CardChoiceModal } from "../CardChoiceModal";

const dispatch = vi.fn();
vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => dispatch }));

const PYROMANCER = 10;
const PENDING_ABILITY = 101;

function renderChoice(options: number[]) {
  const waitingFor: WaitingFor = {
    type: "DamageSourceChoice",
    data: { player: 0, source_filter: { type: "Any" }, options },
  };
  const state = gameStateFactory
    .withPlayers({ id: 0 }, { id: 1 })
    .withObjects(gameObjectFactory.withId(PYROMANCER).build({ name: "Prodigal Pyromancer" }))
    .build({
      waiting_for: waitingFor,
      derived: {
        unique_authorized_submitter: 0,
        stack_entry_details: {
          [PENDING_ABILITY]: {
            source_name: "Prodigal Pyromancer",
            kind_label: "Activated ability",
            ability_description: "Prodigal Pyromancer deals 1 damage to any target.",
          },
        },
      },
    });
  useGameStore.setState({ gameMode: "online", gameState: state, waitingFor, viewerInteraction: null });
  render(<CardChoiceModal />);
}

beforeEach(() => {
  dispatch.mockReset();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
});

it("offers a departed source by its ability on the stack, also as the only option", () => {
  renderChoice([PENDING_ABILITY]);

  fireEvent.click(
    screen.getByRole("button", { name: /Prodigal Pyromancer.*Activated ability.*deals 1 damage/ }),
  );
  expect(dispatch).toHaveBeenCalledWith({
    type: "ChooseDamageSource",
    data: { source: PENDING_ABILITY },
  });
});

it("tells the returned card apart from the source that left", () => {
  renderChoice([PYROMANCER, PENDING_ABILITY]);

  const buttons = screen.getAllByRole("button", { name: /Prodigal Pyromancer/ });
  expect(buttons).toHaveLength(2);
  buttons.forEach((button) => fireEvent.click(button));
  expect(dispatch.mock.calls.map(([action]) => action.data.source)).toEqual([
    PYROMANCER,
    PENDING_ABILITY,
  ]);
});
