import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { CardChoiceModal } from "../CardChoiceModal";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => vi.fn() }));

function setPrompt(kind?: "ward" | "unless") {
  const choices = [10, 11];
  const waitingFor: WaitingFor = {
    type: "WardDiscardChoice",
    data: {
      player: 0,
      cards: choices,
      pending_effect: {},
      remaining: 1,
      kind: kind ?? "ward",
    },
  } as WaitingFor;
  const objects = choices.map((id) =>
    gameObjectFactory.withId(id).build({ name: `Hand card ${id}`, owner: 0, controller: 0, zone: "Hand" }),
  );
  const state = gameStateFactory
    .withPlayers({ id: 0, hand: choices }, { id: 1, hand: [] })
    .withObjects(...objects)
    .build({
      waiting_for: waitingFor,
      derived: { waiting_for_identity: "id", state_revision: 1, unique_authorized_submitter: 0 },
    });
  useGameStore.setState({ gameMode: "online", gameState: state, waitingFor, viewerInteraction: null });
}

beforeEach(() => {
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
});

describe("WardDiscardChoice title", () => {
  it("shows Ward title when kind is ward", () => {
    setPrompt("ward");
    render(<CardChoiceModal />);
    expect(screen.getByText("Ward — Discard a card")).toBeTruthy();
  });
  it("shows Unless title when kind is unless", () => {
    setPrompt("unless");
    render(<CardChoiceModal />);
    expect(screen.getByText("Unless — Discard a card")).toBeTruthy();
  });
});
