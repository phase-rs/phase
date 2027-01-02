import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ChooseFromZoneConstraint, GameObject, PublicZoneChoice } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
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
  count = cards.length, upTo = true, constraint = budget, player = 0, sourceId = 1, priorChoices, choiceCardTypes,
}: {
  count?: number; upTo?: boolean; constraint?: ChooseFromZoneConstraint | null;
  player?: number; sourceId?: number; priorChoices?: PublicZoneChoice[];
  choiceCardTypes?: Record<number, string[]>;
} = {}) {
  let builder = gameStateFactory.withPlayers(0, 1).withObjects(...cards)
    .chooseFromZoneChoice({
      player, source_id: sourceId, cards: cards.map((card) => card.id),
      count, up_to: upTo, constraint, prior_choices: priorChoices,
    });
  if (choiceCardTypes !== undefined) {
    builder = builder.params({ derived: { choice_card_types: choiceCardTypes } });
  }
  const gameState = builder.build();
  setGameStoreForTest({ gameState, gameMode: "online" });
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

  it("uses engine-authored derived.choice_card_types for split, Adventure, and MDFC candidates without client derivation", () => {
    const categories = ["Creature", "Instant", "Sorcery", "Land"];
    const commitMemory = gameObjectFactory.instant().inLibrary().withId(50).named("Commit").params({
      back_face: {
        name: "Memory",
        power: null,
        toughness: null,
        card_types: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
        mana_cost: { type: "Cost", shards: ["Blue", "Blue"], generic: 4 },
        keywords: [],
        abilities: [],
        color: ["Blue"],
        layout_kind: "Split",
      },
    }).build();
    const bolt = gameObjectFactory.instant().inLibrary().withId(51).named("Lightning Bolt").build();
    const bonecrusher = gameObjectFactory.creature(4, 3).inLibrary().withId(52).named("Bonecrusher Giant").params({
      back_face: {
        name: "Stomp",
        power: null,
        toughness: null,
        card_types: { supertypes: [], core_types: ["Instant"], subtypes: ["Adventure"] },
        mana_cost: { type: "Cost", shards: ["Red"], generic: 1 },
        keywords: [],
        abilities: [],
        color: ["Red"],
        layout_kind: "Adventure",
      },
    }).build();
    const bear = gameObjectFactory.creature(2, 2).inLibrary().withId(53).named("Grizzly Bears").build();
    const balaGed = gameObjectFactory.sorcery().inLibrary().withId(54).named("Bala Ged Recovery").params({
      back_face: {
        name: "Bala Ged Sanctuary",
        power: null,
        toughness: null,
        card_types: { supertypes: [], core_types: ["Land"], subtypes: [] },
        mana_cost: { type: "NoCost" },
        keywords: [],
        abilities: [],
        color: [],
        layout_kind: "Modal",
      },
    }).build();
    const divination = gameObjectFactory.sorcery().inLibrary().withId(55).named("Divination").build();

    // Negative control 1: without engine-authored `derived.choice_card_types`, the client
    // must NOT derive split-card types from `back_face.layout_kind === "Split"`.
    seed([commitMemory, bolt], {
      count: categories.length,
      constraint: { type: "DistinctCardTypes", categories },
    });
    const { unmount } = render(<CardChoiceModal />);
    select(commitMemory);
    select(bolt);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    unmount();

    // Negative control 2: when `derived.choice_card_types` projects single-type Instant
    // for both cards, the client honors the engine projection and keeps Confirm disabled.
    seed([commitMemory, bolt], {
      count: categories.length,
      constraint: { type: "DistinctCardTypes", categories },
      choiceCardTypes: { 50: ["Instant"], 51: ["Instant"] },
    });
    const { unmount: unmountSingleType } = render(<CardChoiceModal />);
    select(commitMemory);
    select(bolt);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    unmountSingleType();

    // Positive + Adventure/MDFC single-type controls under engine-authored projection.
    seed([commitMemory, bolt, bonecrusher, bear, balaGed, divination], {
      count: categories.length,
      constraint: { type: "DistinctCardTypes", categories },
      choiceCardTypes: {
        50: ["Instant", "Sorcery"],
        51: ["Instant"],
        52: ["Creature"],
        53: ["Creature"],
        54: ["Sorcery"],
        55: ["Sorcery"],
      },
    });
    render(<CardChoiceModal />);

    const confirmBtn = screen.getByRole("button", { name: "Confirm" });

    // CR 716.4 negative control: Adventure projected as Creature-only.
    // Reach-guard: each card is individually selectable before pairing disables Confirm.
    select(bonecrusher);
    expect(confirmBtn).toBeEnabled();
    select(bear);
    expect(confirmBtn).toBeDisabled();
    select(bonecrusher);
    expect(confirmBtn).toBeEnabled();
    select(bear);

    // CR 712.6a negative control: MDFC projected as Sorcery-only.
    // Reach-guard: each card is individually selectable before pairing disables Confirm.
    select(balaGed);
    expect(confirmBtn).toBeEnabled();
    select(divination);
    expect(confirmBtn).toBeDisabled();
    select(balaGed);
    expect(confirmBtn).toBeEnabled();
    select(divination);

    // CR 709.4c positive: Commit // Memory projected as [Instant, Sorcery] pairs with Bolt.
    select(commitMemory);
    select(bolt);
    confirm([50, 51]);
  });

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
