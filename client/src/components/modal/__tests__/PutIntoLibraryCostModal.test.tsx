import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, LibraryPosition, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPendingCast } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

const NAMES: Record<number, string> = { 11: "Card One", 12: "Card Two", 13: "Card Three" };

function renderPrompt({
  zone,
  position,
  count,
  allowsCancelCast,
}: {
  zone: "Hand" | "Graveyard";
  position: LibraryPosition;
  count: number;
  allowsCancelCast?: boolean;
}) {
  const waitingFor: WaitingFor = {
    type: "PayCost",
    data: {
      player: 0,
      kind: { type: "PutIntoLibrary", zone, position },
      choices: [11, 12, 13],
      count,
      min_count: count,
      resume: { type: "Spell", Spell: buildPendingCast() },
    },
  };
  const objects: Record<string, GameObject> = {};
  for (const [id, name] of Object.entries(NAMES)) {
    objects[id] = buildGameObject({
      id: Number(id),
      card_id: Number(id),
      zone,
      name,
      timestamp: Number(id),
    });
  }
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      objects,
      waiting_for: waitingFor,
      has_pending_cast: true,
      next_object_id: 100,
      ...(allowsCancelCast === undefined ? {} : { allows_cancel_cast: allowsCancelCast }),
    }),
    waitingFor,
  });
  render(<CardChoiceModal />);
}

function pick(name: string) {
  const card = screen.getAllByLabelText(new RegExp(`${name}$`))[0].closest("button");
  if (!card) throw new Error(`${name} is not a selectable card`);
  fireEvent.click(card);
}

describe("Put-into-library cost modal", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });

  afterEach(() => {
    cleanup();
  });

  it("submits the cards in the order they were picked, once all are picked", () => {
    renderPrompt({ zone: "Graveyard", position: { type: "Bottom" }, count: 3 });

    expect(screen.getByRole("button", { name: "Bottom (0/3)" })).toBeDisabled();
    pick("Card Three");
    pick("Card One");
    expect(screen.getByRole("button", { name: /^Put on bottom/ })).toBeDisabled();
    pick("Card Two");
    fireEvent.click(screen.getByRole("button", { name: /^Put on bottom/ }));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCards",
      data: { cards: [13, 11, 12] },
    });
  });

  it("cancels the activation", () => {
    renderPrompt({ zone: "Hand", position: { type: "Top" }, count: 1 });

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelCast" });
  });

  it("offers no cancel button when the engine disallows cancelling", () => {
    renderPrompt({
      zone: "Hand",
      position: { type: "Top" },
      count: 1,
      allowsCancelCast: false,
    });

    expect(screen.getByRole("button", { name: "Top (0/1)" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });
});
