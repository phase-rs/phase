import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject, StackEntry, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayer, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();
const ojerKaslemTrigger = "Whenever ~ deals combat damage to a player, reveal that many cards from the top of your library. You may put a creature card and/or a land card from among them onto the battlefield. Put the rest on the bottom in a random order.";

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

function makeObject(id: number, name: string, generic = 1): GameObject {
  return buildGameObject({
    id,
    card_id: id,
    zone: "Library",
    name,
    card_types: { supertypes: [], core_types: ["Instant"], subtypes: [] },
    mana_cost: { type: "Cost", shards: [], generic },
    timestamp: id,
  });
}

function setWaitingFor(
  waitingFor: WaitingFor,
  objects: Record<string, GameObject>,
  resolvingEntry?: StackEntry,
  legalPicks?: number[][],
) {
  const state = buildGameState({
    players: [buildPlayer({ id: 0, library: [42] }), buildPlayer({ id: 1 })],
    objects,
    waiting_for: waitingFor,
    resolving_stack_entry: resolvingEntry,
    next_object_id: 100,
  });
  useGameStore.setState({
    gameMode: "online",
    gameState: { ...state, derived: { ...state.derived, legal_description_picks: legalPicks } },
    waitingFor,
  });
}

describe("DigChoice modal", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });

  afterEach(() => {
    cleanup();
  });

  it("labels kept library cards as going on top of the library", () => {
    setWaitingFor(
      {
        type: "DigChoice",
        data: {
          mode: "Select",
          player: 0,
          cards: [42],
          keep_count: 1,
          up_to: true,
          selectable_cards: [42],
          kept_destination: "Library",
          rest_destination: "Graveyard",
        },
      },
      { 42: makeObject(42, "Lightning Bolt") },
    );

    render(<CardChoiceModal />);

    expect(screen.getByText(/on top of your library/i)).toBeInTheDocument();
    expect(screen.queryByText(/into your hand/i)).not.toBeInTheDocument();
  });

  function setBattlefieldDig(
    constraint?:
      | { type: "TotalManaValue"; comparator: string; value: number }
      | { type: "MatchEachFilter"; filters: Record<string, unknown>[] },
    keepCount = 3,
    showSource = false,
    legalPicks?: number[][],
  ) {
    setWaitingFor(
      {
        type: "DigChoice",
        data: {
          mode: "Select",
          player: 0,
          cards: [42, 43, 44],
          keep_count: keepCount,
          up_to: true,
          selectable_cards: [42, 43, 44],
          kept_destination: "Battlefield",
          rest_destination: "Library",
          source_id: showSource ? 45 : null,
          constraint,
        },
      },
      {
        42: makeObject(42, "Mox A", 2),
        43: makeObject(43, "Mox B", 2),
        44: makeObject(44, "Mox C", 2),
        45: buildGameObject({
          id: 45,
          name: "Lazav, the Multifarious",
          zone: "Battlefield",
          display_visible_to_viewer: true,
        }),
      },
      showSource ? buildStackEntry({
        id: 46,
        source_id: 45,
        kind: {
          type: "TriggeredAbility",
          data: {
            source_id: 45,
            description: ojerKaslemTrigger,
            ability: { targets: [] },
          },
        },
      }) : undefined,
      legalPicks,
    );
  }

  it("shows the engine's total mana value budget and leaves validation to the engine", () => {
    setBattlefieldDig({ type: "TotalManaValue", comparator: "LE", value: 4 });

    render(<CardChoiceModal />);

    expect(
      screen.getByText("Select up to 3 cards with total mana value 4 or less to put onto the battlefield"),
    ).toBeInTheDocument();

    const confirm = screen.getByRole("button", { name: /confirm/i });
    const cards = screen.getAllByRole("button").filter((button) => button !== confirm);
    expect(cards).toHaveLength(3);
    cards.forEach((card) => fireEvent.click(card));

    // Total mana value 6 is over the budget; the engine refuses it, not the modal.
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [42, 43, 44] },
    });
  });

  it("confirms only the selections the engine lists for one pick per description", () => {
    setBattlefieldDig({
      type: "MatchEachFilter",
      filters: [
        { type: "Typed", type_filters: ["Creature"] },
        { type: "Typed", type_filters: ["Land"] },
      ],
    }, 2, false, [[], [42], [43], [44], [42, 44], [43, 44]]);

    render(<CardChoiceModal />);

    const confirm = screen.getByRole("button", { name: /confirm/i });
    const cards = screen.getAllByRole("button").filter((button) => button !== confirm);
    expect(confirm).toBeEnabled();
    fireEvent.click(cards[0]);
    fireEvent.click(cards[1]);
    expect(confirm).toBeDisabled();
    fireEvent.click(cards[0]);
    fireEvent.click(cards[2]);
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [43, 44] },
    });
  });

  it("shows the source's descriptions and submits one pick for each", () => {
    setBattlefieldDig({
      type: "MatchEachFilter",
      filters: [
        { type: "Typed", type_filters: ["Creature"] },
        { type: "Typed", type_filters: ["Land"] },
      ],
    }, 2, true);

    render(<CardChoiceModal />);

    expect(
      screen.getByText("Choose up to 2 cards, one for each listed description"),
    ).toBeInTheDocument();
    expect(screen.getByText(/Whenever Lazav, the Multifarious.*a creature card and\/or a land card/i)).toBeInTheDocument();

    const confirm = screen.getByRole("button", { name: /confirm/i });
    const cards = screen.getAllByRole("button").filter((button) => button !== confirm);
    fireEvent.click(cards[0]);
    fireEvent.click(cards[1]);

    // Which cards fit which description is the engine's call.
    fireEvent.click(confirm);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SelectCards",
      data: { cards: [42, 43] },
    });
  });

  it("keeps the plain subtitle when the keep has no budget", () => {
    setBattlefieldDig();

    render(<CardChoiceModal />);

    expect(screen.getByText("Select up to 3 cards to put onto the battlefield")).toBeInTheDocument();
    expect(screen.queryByText(/total mana value/i)).not.toBeInTheDocument();
  });
});
