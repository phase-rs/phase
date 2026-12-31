import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import i18n from "i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { GameState, WaitingFor } from "../../../adapter/types";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { CardChoiceModal } from "../CardChoiceModal";

const dispatch = vi.fn();
vi.mock("../../../hooks/useGameDispatch", () => ({ useGameDispatch: () => dispatch }));

function renderChoice(
  choices: number[],
  purpose: "SpellCopies" | "InstructionLoop",
  derived: NonNullable<GameState["derived"]>,
) {
  const waitingFor: WaitingFor = {
    type: "MemberOrderChoice",
    data: { player: 0, source_id: 10, choices, purpose },
  };
  const state = gameStateFactory
    .withPlayers({ id: 0 }, { id: 1 })
    .withObjects(gameObjectFactory.withId(10).build({ name: "Source permanent" }))
    .build({
      waiting_for: waitingFor,
      derived: { ...derived, unique_authorized_submitter: 0 },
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
  useMultiplayerStore.setState({ playerNames: new Map() });
  useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: null });
});

it("offers separate stack-entry buttons for two firings from one permanent", () => {
  const ability = {
    source_name: "Source permanent",
    kind_label: "Triggered ability",
    ability_description: "Deal 1 damage to any target.",
  };
  renderChoice([101, 102], "SpellCopies", {
    stack_entry_details: {
      "101": { ...ability, targets: [{ target: { Player: 0 }, label: "Your seat" }] },
      "102": { ...ability, targets: [{ target: { Player: 1 }, label: "Opposing seat" }] },
    },
  });

  const first = screen.getByRole("button", { name: /Source permanent.*Triggered ability.*Deal 1 damage.*Your seat/ });
  const second = screen.getByRole("button", { name: /Source permanent.*Triggered ability.*Deal 1 damage.*Opposing seat/ });
  fireEvent.click(second);
  fireEvent.click(first);
  expect(dispatch).toHaveBeenCalledTimes(2);
  expect(dispatch).toHaveBeenNthCalledWith(1, { type: "SelectCards", data: { cards: [102] } });
  expect(dispatch).toHaveBeenNthCalledWith(2, { type: "SelectCards", data: { cards: [101] } });
});

it("distinguishes untargeted firings from one permanent by their cast context", () => {
  const ability = {
    source_name: "Source permanent",
    kind_label: "Triggered ability",
    ability_description: "Draw a card.",
  };
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Zoë"]]) });
  renderChoice([103, 104], "SpellCopies", {
    stack_entry_details: {
      "103": { ...ability, trigger_context: [
        { event: { type: "Future" } } as never,
        { event: { type: "SpellCast", data: { spell: "Opt" } }, object_id: 201, player: 1 },
      ] },
      "104": { ...ability, trigger_context: [{ event: { type: "SpellCast", data: { spell: "Consider" } }, object_id: 202, player: 0 }] },
    },
  });

  fireEvent.click(screen.getByRole("button", { name: /Source permanent.*Draw a card.*You cast Consider/ }));
  const opt = screen.getByRole("button", { name: /Source permanent.*Draw a card.*\u2068Zoë\u2069 cast Opt/ });
  expect(opt.querySelectorAll("[title]")).toHaveLength(1);
  act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, "Ada"]]) }));
  expect(opt).toHaveAccessibleName(/\u2068Ada\u2069 cast Opt/);
  fireEvent.click(opt);
  expect(dispatch).toHaveBeenCalledTimes(2);
  expect(dispatch).toHaveBeenNthCalledWith(1, { type: "SelectCards", data: { cards: [104] } });
  expect(dispatch).toHaveBeenNthCalledWith(2, { type: "SelectCards", data: { cards: [103] } });
});

it("offers a departed spell and keeps an ID with no display row selectable", () => {
  renderChoice([21, 22], "SpellCopies", {
    departed_copy_order_details: {
      "21": {
        source_name: "Departed spell",
        kind_label: "Spell",
        ability_description: "Draw a card.",
      },
    },
  });
  fireEvent.click(screen.getByRole("button", { name: /Departed spell.*Spell.*Draw a card/ }));
  fireEvent.click(screen.getByRole("button", { name: "Spell or ability" }));

  expect(dispatch).toHaveBeenCalledTimes(2);
  expect(dispatch).toHaveBeenNthCalledWith(1, { type: "SelectCards", data: { cards: [21] } });
  expect(dispatch).toHaveBeenNthCalledWith(2, { type: "SelectCards", data: { cards: [22] } });
});

it("still renders the offered object for an instruction loop", () => {
  renderChoice([10], "InstructionLoop", {
    stack_entry_details: {
      "10": { source_name: "Unused stack row", kind_label: "Spell" },
    },
  });
  expect(screen.queryByText("Unused stack row")).not.toBeInTheDocument();
  fireEvent.click(screen.getByLabelText("Loading Source permanent"));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "SelectCards", data: { cards: [10] } });
});

it("localizes typed copy-order ability labels and keeps the activation number", async () => {
  await i18n.changeLanguage("ja");
  try {
    renderChoice([101, 102], "SpellCopies", {
      stack_entry_details: {
        "101": {
          source_name: "Source permanent",
          kind_label: "Triggered ability",
          ability_kind: { type: "Triggered" },
        },
        "102": {
          source_name: "Source permanent",
          kind_label: "Activated ability 2",
          ability_kind: { type: "Activated", data: { number: 2 } },
        },
      },
    });
    expect(screen.getByRole("button", { name: "Source permanent 誘発型能力" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Source permanent 起動型能力 2" })).toBeInTheDocument();
  } finally {
    cleanup();
    await i18n.changeLanguage("en");
  }
});
