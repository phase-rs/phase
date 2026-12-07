import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import {
  buildCopyTargetChoiceWaitingFor,
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { EnchantmentsBadge } from "../EnchantmentsBadge.tsx";

const AURA_ID = 101;

function seedControlledAuraChoice(seat: number, spectate = false) {
  const waitingFor = buildCopyTargetChoiceWaitingFor({
    data: { player: 1, source_id: 42, valid_targets: [AURA_ID] },
  });
  // Curse of Opulence: "Enchant player. Whenever enchanted player is attacked,
  // create a Gold token. Each opponent attacking that player does the same."
  // Reminder text: A Gold token is an artifact with
  // "Sacrifice this token: Add one mana of any color."
  const aura = buildGameObject({
    id: AURA_ID,
    name: "Curse of Opulence",
    owner: 1,
    controller: 1,
    attached_to: { type: "Player", data: 0 },
    card_types: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura", "Curse"] },
  });
  useGameStore.setState({
    gameMode: spectate ? "spectate" : "online",
    gameState: buildGameState({
      active_player: 1,
      priority_player: 0,
      turn_decision_controller: 0,
      players: buildPlayers([0, 1, 2]),
      seat_order: [0, 1, 2],
      objects: buildObjectMap(aura),
      battlefield: [AURA_ID],
      waiting_for: waitingFor,
      derived: {
        unique_authorized_submitter: 0,
        auras_attached_to_player: { "0": [AURA_ID] },
      },
    }),
    waitingFor,
  });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: spectate });
}

describe("EnchantmentsBadge", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("advertises a legal player Aura to the authorized turn controller", () => {
    seedControlledAuraChoice(0);
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.getAttribute("data-actionable")).toBe("true");
  });

  it("does not advertise the controlled seat's decision to that seat", () => {
    seedControlledAuraChoice(1);
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.hasAttribute("data-actionable")).toBe(false);
  });

  it("does not advertise a legal Aura choice to a spectator", () => {
    seedControlledAuraChoice(0, true);
    const waitingFor = buildCopyTargetChoiceWaitingFor({
      data: { player: 0, source_id: 42, valid_targets: [AURA_ID] },
    });
    useGameStore.setState((state) => ({
      waitingFor,
      gameState: state.gameState ? { ...state.gameState, waiting_for: waitingFor } : null,
    }));
    render(<EnchantmentsBadge playerId={0} />);

    const button = screen.queryByRole("button");
    expect(button).not.toBeNull();
    expect(button!.hasAttribute("data-actionable")).toBe(false);
  });
});
