import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ChooseFromZoneConstraint, GameObject, PublicZoneChoice, StackEntry } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildStackEntry, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

const budget: ChooseFromZoneConstraint = {
  type: "TotalManaValue", comparator: "LE", value: 6,
};

function artifactCreature(id: number, manaValue: number) {
  return gameObjectFactory.creature().inGraveyard().withId(id)
    .named(`Artifact creature ${id}`).withCost([], manaValue)
    .params({ card_types: { core_types: ["Artifact", "Creature"] } }).build();
}

function seed(cards: GameObject[], {
  count = cards.length, upTo = true, constraint = budget, player = 0, sourceId = 1, priorChoices,
  source, resolvingEntry, legalPicks,
}: {
  count?: number; upTo?: boolean; constraint?: ChooseFromZoneConstraint | null;
  player?: number; sourceId?: number; priorChoices?: PublicZoneChoice[];
  source?: GameObject; resolvingEntry?: StackEntry; legalPicks?: number[][];
} = {}) {
  const gameState = gameStateFactory.withPlayers(0, 1).withObjects(...cards, ...(source ? [source] : []))
    .chooseFromZoneChoice({
      player, source_id: sourceId, cards: cards.map((card) => card.id),
      count, up_to: upTo, constraint, prior_choices: priorChoices,
    }).build();
  setGameStoreForTest({
    gameState: {
      ...gameState,
      resolving_stack_entry: resolvingEntry,
      derived: { ...gameState.derived, legal_description_picks: legalPicks },
    },
    gameMode: "online",
  });
}

function select(card: GameObject) {
  const button = screen.getByLabelText(new RegExp(`${card.name}$`)).closest("button");
  expect(button).toBeInTheDocument();
  fireEvent.click(button!);
}

function confirm(cards: number[]) {
  const button = screen.getByRole("button", { name: "Confirm" });
  expect(button).toBeEnabled();
  fireEvent.click(button);
  expect(dispatchMock).toHaveBeenCalledWith({ type: "SelectCards", data: { cards } });
}

describe("ChooseFromZone modal", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });
  afterEach(() => {
    cleanup();
    useGameStore.setState(useGameStore.getInitialState(), true);
    useMultiplayerStore.setState(useMultiplayerStore.getInitialState(), true);
  });

  it.each<[string, number[]]>([
    ["singleton six", [6]], ["four plus two", [4, 2]],
    ["six zero mana cards", [0, 0, 0, 0, 0, 0]],
  ])("submits %s to engine validation", (_name, values) => {
    const cards = values.map((value, index) => artifactCreature(40 + index, value));
    seed(cards);
    render(<CardChoiceModal />);
    cards.forEach(select);
    confirm(cards.map((card) => card.id));
  });

  it.each([false, true])("matches identical candidates by their public IDs (face down: %s)", async (faceDown) => {
    const cards = [41, 73].map((id) => gameObjectFactory.creature().onBattlefield()
      .withId(id).named(faceDown ? "Private face" : "Same creature")
      .params({ face_down: faceDown }).build());
    const chosen = { id: 73, public_name: faceDown ? null : "Same creature" };
    useMultiplayerStore.setState({ playerNames: new Map([[1, "Alice"], [2, "Bob"], [3, "Cara"]]) });
    seed(cards, { count: 1, upTo: false, constraint: null, priorChoices: [
      { player: 1, chosen }, { player: 2, chosen: null }, { player: 3, chosen },
      { player: 0, chosen: { id: 92, public_name: "Removed" } },
    ] });
    render(<CardChoiceModal />);
    const list = screen.getByRole("list", { name: "Previous choices" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      `Alice — ${faceDown ? "" : "Same creature · "}Object #73`, "Bob — Declined",
      `Cara — ${faceDown ? "" : "Same creature · "}Object #73`, "You — Removed · Object #92",
    ]);
    expect(list).not.toHaveTextContent("Private face");
    const label = within(rows[0]).getByText("Object #73").textContent!;
    fireEvent.click(rows[0]);
    expect(dispatchMock).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    for (const id of [41, 73]) {
      const button = screen.getByRole("button", { name: new RegExp(`Object #${id}`) });
      await waitFor(() => expect(within(button).getByText(`Object #${id}`)).toBeVisible());
    }
    const match = screen.getByRole("button", { name: new RegExp(label) });
    fireEvent.click(match);
    expect(within(match).getByText(label)).toBeVisible();
    confirm([73]);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
  });

  it.each([undefined, []])("omits empty history and candidate IDs", async (priorChoices) => {
    seed([artifactCreature(41, 1)], { priorChoices });
    render(<CardChoiceModal />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Confirm" })).toBeVisible());
    expect(screen.queryByRole("list", { name: "Previous choices" })).toBeNull();
    expect(screen.queryByText("Object #41")).toBeNull();
  });

  it("submits an empty selection with visible eligible candidates", () => {
    const card = artifactCreature(42, 6);
    seed([card]);
    render(<CardChoiceModal />);
    expect(screen.getByLabelText(/Artifact creature 42$/)).toBeInTheDocument();
    confirm([]);
  });

  it("retains the bounded count cap for zero mana cards", () => {
    const cards = [42, 43, 44].map((id) => artifactCreature(id, 0));
    seed(cards, { count: 2 });
    render(<CardChoiceModal />);
    select(cards[0]);
    select(cards[1]);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeEnabled();
    select(cards[2]);
    expect(screen.getByLabelText(/Artifact creature 44$/).closest("button"))
      .not.toHaveTextContent("Choose");
    confirm([42, 43]);
  });

  it("retains exact count guarding without a constraint", () => {
    const cards = [artifactCreature(42, 4), artifactCreature(43, 2)];
    seed(cards, { count: 2, upTo: false, constraint: null });
    render(<CardChoiceModal />);
    select(cards[0]);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    select(cards[1]);
    confirm([42, 43]);
  });

  it("retains invalid and valid distinct card type selections", () => {
    const first = gameObjectFactory.creature().inGraveyard().withId(42).named("First creature").build();
    const second = gameObjectFactory.creature().inGraveyard().withId(43).named("Second creature").build();
    const artifact = gameObjectFactory.artifact().inGraveyard().withId(44).named("Artifact").build();
    seed([first, second, artifact], { count: 2, constraint: {
      type: "DistinctCardTypes", categories: ["Creature", "Artifact"],
    } });
    render(<CardChoiceModal />);
    select(first);
    select(second);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    select(second);
    select(artifact);
    confirm([42, 44]);
  });

  it.each([true, false])("names one pick per description with the source's text (slots: %s)", (slots) => {
    const creature = gameObjectFactory.creature().inGraveyard().withId(42).named("Grizzly Bears").build();
    const land = gameObjectFactory.land().inGraveyard().withId(43).named("Forest").build();
    const source = gameObjectFactory.creature().onBattlefield().withId(45).named("Sludge Titan")
      .params({ display_visible_to_viewer: true }).build();
    seed([creature, land], {
      constraint: slots ? {
        type: "MatchEachFilter",
        filters: [
          { type: "Typed", type_filters: ["Creature"] },
          { type: "Typed", type_filters: ["Land"] },
        ],
      } : null,
      source,
      sourceId: 45,
      resolvingEntry: buildStackEntry({
        id: 46,
        source_id: 45,
        kind: {
          type: "TriggeredAbility",
          data: {
            source_id: 45,
            description: "Whenever ~ enters or attacks, mill five cards. You may put a creature card and/or a land card from among them into your hand.",
            ability: { targets: [] },
          },
        },
      }),
    });
    render(<CardChoiceModal />);
    const perDescription = "Choose up to 2 cards, one for each listed description";
    const rules = /Whenever Sludge Titan enters or attacks.*a creature card and\/or a land card/;
    if (slots) {
      expect(screen.getByText(perDescription)).toBeInTheDocument();
      expect(screen.getByText(rules)).toBeInTheDocument();
    } else {
      expect(screen.getByText("Choose up to 2 cards")).toBeInTheDocument();
      expect(screen.queryByText(perDescription)).not.toBeInTheDocument();
      expect(screen.queryByText(rules)).not.toBeInTheDocument();
    }
    select(creature);
    select(land);
    confirm([42, 43]);
  });

  const oneCreatureOneLand: ChooseFromZoneConstraint = {
    type: "MatchEachFilter",
    filters: [
      { type: "Typed", type_filters: ["Creature"] },
      { type: "Typed", type_filters: ["Land"] },
    ],
  };

  it("confirms only the selections the engine lists for one pick per description", () => {
    const bears = gameObjectFactory.creature().inGraveyard().withId(42).named("Grizzly Bears").build();
    const dreadmaw = gameObjectFactory.creature().inGraveyard().withId(43).named("Colossal Dreadmaw").build();
    const forest = gameObjectFactory.land().inGraveyard().withId(44).named("Forest").build();
    seed([bears, dreadmaw, forest], {
      count: 2,
      constraint: oneCreatureOneLand,
      legalPicks: [[], [42], [43], [44], [42, 44], [43, 44]],
    });
    render(<CardChoiceModal />);
    confirm([]);
    select(bears);
    select(dreadmaw);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    select(bears);
    select(forest);
    confirm([43, 44]);
  });

  it.each(["Eivor, Wolf-Kissed", undefined])(
    "shows a hidden source's text only under its captured name (%s)",
    (capturedName) => {
      const land = gameObjectFactory.land().inGraveyard().withId(43).named("Forest").build();
      // Condemn put Eivor into the library, where the viewer can't see her.
      const source = gameObjectFactory.creature().withId(45).named("Hidden Card")
        .params({ zone: "Library", display_visible_to_viewer: false }).build();
      seed([land], {
        count: 2,
        constraint: oneCreatureOneLand,
        source,
        sourceId: 45,
        resolvingEntry: buildStackEntry({
          id: 46,
          source_id: 45,
          kind: {
            type: "TriggeredAbility",
            data: {
              source_id: 45,
              source_name: capturedName,
              description: "Whenever ~ deals combat damage to a player, you mill that many cards.",
              ability: { targets: [] },
            },
          },
        }),
      });
      render(<CardChoiceModal />);
      expect(screen.getByRole("button", { name: "Confirm" })).toBeInTheDocument();
      const rules = screen.queryByText(/deals combat damage to a player, you mill/);
      if (capturedName) {
        expect(rules).toHaveTextContent(`Whenever ${capturedName} deals combat damage`);
      } else {
        expect(rules).not.toBeInTheDocument();
      }
    },
  );

  it("requires one public recipient and submits the reselected card", () => {
    const first = gameObjectFactory.creature().onBattlefield().withId(10).named("Runeclaw Bear").build();
    const second = gameObjectFactory.creature().onBattlefield().withId(11).named("Silvercoat Lion").build();
    seed([first, second], { count: 1, upTo: false, constraint: null, sourceId: 20 });
    render(<CardChoiceModal />);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    select(second);
    confirm([11]);
    expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [11] } });
    select(second);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    select(first);
    confirm([10]);
    expect(dispatchMock).toHaveBeenLastCalledWith({ type: "SelectCards", data: { cards: [10] } });
  });

  it("hides another player's choice after an own-player positive control", () => {
    const card = artifactCreature(42, 6);
    seed([card]);
    render(<CardChoiceModal />);
    select(card);
    confirm([42]);
    seed([card], { player: 1 });
    expect(screen.queryByRole("button", { name: "Confirm" })).not.toBeInTheDocument();
  });

  it.each(["player", "source", "candidates"])("resets selection when the prompt %s changes", (identity) => {
    const first = artifactCreature(42, 6);
    const second = artifactCreature(43, 6);
    seed([first]);
    render(<CardChoiceModal />);
    select(first);
    confirm([42]);
    dispatchMock.mockClear();
    if (identity === "player") {
      // The next prompt belongs to the other seat, which now has control.
      act(() => useMultiplayerStore.setState({ activePlayerId: 1 }));
      seed([first], { player: 1 });
    } else if (identity === "source") {
      seed([first], { sourceId: 2 });
    } else {
      seed([second]);
    }
    expect(screen.queryByText("Choose")).not.toBeInTheDocument();
    confirm([]);
  });
});
