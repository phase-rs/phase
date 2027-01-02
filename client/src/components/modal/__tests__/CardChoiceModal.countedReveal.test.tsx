import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { CardChoiceModal } from "../CardChoiceModal";

const dispatch = vi.fn();
vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => dispatch }));
vi.mock("../../card/CardImage", () => ({
  CardImage: ({ cardName }: { cardName: string }) => <img alt={cardName} />,
}));

type RevealPurpose = Extract<WaitingFor, { type: "RevealChoice" }>["data"]["purpose"];

/** Player 0 answers a two-card prompt over three cards of `owner`'s hand. */
function renderPrompt(owner: 0 | 1, purpose: RevealPurpose) {
  const cards = [10, 11, 12];
  const waitingFor: WaitingFor = {
    type: "RevealChoice",
    data: { player: 0, cards, filter: { type: "Any" }, cardinality: { Exactly: { count: 2 } }, purpose },
  };
  const objects = cards.map((id) =>
    gameObjectFactory.withId(id).build({ name: `Hand card ${id}`, owner, controller: owner, zone: "Hand" }),
  );
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: owner === 0 ? cards : [] }, { id: 1, hand: owner === 1 ? cards : [] })
    .withObjects(...objects)
    .build({
      waiting_for: waitingFor,
      derived: { waiting_for_identity: "id", state_revision: 1, unique_authorized_submitter: 0 },
    });
  useGameStore.setState({ gameMode: "online", gameState: state, waitingFor, viewerInteraction: null });
  render(<CardChoiceModal />);
}

function card(id: number): HTMLElement {
  const button = screen.getByRole("img", { name: `Hand card ${id}` }).closest("button");
  if (!button) throw new Error(`card ${id} is not selectable`);
  return button;
}

beforeEach(() => {
  dispatch.mockReset();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
});

describe("RevealChoice of a set number of cards", () => {
  it("asks the hand's owner which cards to reveal and confirms only at the count", () => {
    renderPrompt(0, "SelectCardsToReveal");

    expect(screen.getByText("Reveal from Hand")).toBeTruthy();
    expect(screen.getByText("Choose 2 cards to reveal")).toBeTruthy();
    const confirm = screen.getByRole("button", { name: "Confirm" }) as HTMLButtonElement;
    expect(confirm.disabled).toBe(true);
    fireEvent.click(card(11));
    expect(confirm.disabled).toBe(true);
    fireEvent.click(card(12));
    expect(confirm.disabled).toBe(false);
    fireEvent.click(confirm);
    expect(dispatch).toHaveBeenCalledWith({ type: "SelectCards", data: { cards: [11, 12] } });
  });

  it("titles a pick among revealed cards as the opponent's hand", () => {
    renderPrompt(1, undefined);

    expect(screen.getByText("Opponent's Hand")).toBeTruthy();
    expect(screen.getByText("Choose 2 cards")).toBeTruthy();
  });
});
