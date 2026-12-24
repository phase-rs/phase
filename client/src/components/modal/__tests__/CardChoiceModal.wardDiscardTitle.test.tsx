import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PendingUnlessEffect, WaitingFor } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { CardChoiceModal } from "../CardChoiceModal";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";

vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => vi.fn() }));

function setPrompt(pendingEffect: PendingUnlessEffect) {
  const choices = [10, 11];
  const waitingFor: WaitingFor = {
    type: "WardDiscardChoice",
    data: {
      player: 0,
      cards: choices,
      pending_effect: pendingEffect,
      remaining: 1,
    },
  };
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
  it.each<[string, PendingUnlessEffect, string]>([
    ["ward payment", { payment_kind: "ward" }, "Ward — Discard a card"],
    ["unless payment", { payment_kind: "unless" }, "Unless — Discard a card"],
    ["payment from a server that sends no origin", {}, "Ward — Discard a card"],
  ])("titles a %s", (_name, pendingEffect, title) => {
    setPrompt(pendingEffect);
    render(<CardChoiceModal />);
    expect(screen.getByText(title)).toBeTruthy();
  });
});
