import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SampleDeckCard, SampleHand, SampleHandRequest } from "../../../adapter/draft-adapter";

const engine = vi.hoisted(() => ({ draw: vi.fn<(request: SampleHandRequest) => Promise<SampleHand>>() }));
vi.mock("../../../adapter/draft-adapter", () => ({ drawSampleHand: engine.draw }));
vi.mock("../DraftCardTile", () => ({ DraftCardTile: ({ card }: { card: { name: string } }) => <span>{card.name}</span> }));

import { SampleHandControl } from "../SampleHandControl";

const deck: SampleDeckCard[] = [
  { instance_id: "bear", name: "Grizzly Bears", set_code: "TST", collector_number: "1" },
  { instance_id: "added-1", name: "Forest" },
];
const openingState = { seed: 77, mulligans: 0, bottomed_ids: [], draws: 0 };
const opening: SampleHand = {
  state: openingState,
  hand: deck,
  cards_to_bottom: 0,
  available_actions: [{ kind: "mulligan" }, { kind: "draw" }],
  library_count: 33,
};

function renderOpened() {
  render(<SampleHandControl kind="Quick" deck={deck} commanders={[]} triggerClassName={() => ""} />);
  fireEvent.click(screen.getByRole("button", { name: "Sample Hand" }));
}
const lastRequest = () => engine.draw.mock.calls.at(-1)![0];

describe("SampleHandControl", () => {
  beforeEach(() => { engine.draw.mockReset().mockResolvedValue(opening); });
  afterEach(cleanup);

  it("renders the engine's hand for the projected deck and dispatches new_hand", async () => {
    renderOpened();
    const hand = await screen.findByRole("list", { name: "Sample hand" });
    await waitFor(() => expect(within(hand).getAllByRole("listitem")).toHaveLength(2));
    expect(hand).toHaveTextContent("Grizzly BearsForest");
    expect(screen.getByText("2 in hand, 33 in library")).toBeInTheDocument();
    expect(lastRequest()).toMatchObject({
      kind: "Quick",
      deck,
      commanders: [],
      state: null,
      action: { kind: "new_hand", seed: expect.any(Number) },
    });
  });

  it("dispatches typed engine actions with the engine-owned state", async () => {
    renderOpened();
    await waitFor(() => expect(screen.getByRole("button", { name: "Mulligan" })).toBeEnabled());

    const mullState = { seed: 77, mulligans: 1, bottomed_ids: [], draws: 0 };
    engine.draw.mockResolvedValueOnce({
      state: mullState,
      hand: deck,
      cards_to_bottom: 1,
      available_actions: [
        { kind: "mulligan" },
        { kind: "put_on_bottom", instance_id: "bear" },
        { kind: "put_on_bottom", instance_id: "added-1" },
      ],
      library_count: 33,
    });
    fireEvent.click(screen.getByRole("button", { name: "Mulligan" }));
    const bottom = await screen.findByRole("button", { name: "Put Grizzly Bears on the bottom" });
    expect(screen.getByText("Choose 1 card to put on the bottom of your library.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Draw a card" })).toBeDisabled();
    expect(lastRequest()).toMatchObject({ state: openingState, action: { kind: "mulligan" } });

    const keptState = { seed: 77, mulligans: 1, bottomed_ids: ["bear"], draws: 0 };
    engine.draw.mockResolvedValueOnce({
      state: keptState,
      hand: [deck[1]!],
      cards_to_bottom: 0,
      available_actions: [{ kind: "draw" }],
      library_count: 34,
    });
    fireEvent.click(bottom);
    await waitFor(() => expect(screen.getByRole("button", { name: "Draw a card" })).toBeEnabled());
    expect(lastRequest()).toMatchObject({ state: mullState, action: { kind: "put_on_bottom", instance_id: "bear" } });
    expect(screen.getByRole("button", { name: "Mulligan" })).toBeDisabled();

    const drawnState = { seed: 77, mulligans: 1, bottomed_ids: ["bear"], draws: 1 };
    engine.draw.mockResolvedValueOnce({
      state: drawnState,
      hand: deck,
      cards_to_bottom: 0,
      available_actions: [{ kind: "draw" }],
      library_count: 33,
    });
    fireEvent.click(screen.getByRole("button", { name: "Draw a card" }));
    await waitFor(() => expect(lastRequest()).toMatchObject({ state: keptState, action: { kind: "draw" } }));

    engine.draw.mockResolvedValueOnce(opening);
    fireEvent.click(screen.getByRole("button", { name: "New hand" }));
    await waitFor(() => expect(lastRequest()).toMatchObject({
      state: null,
      action: { kind: "new_hand", seed: expect.any(Number) },
    }));
  });

  it("disables stale controls while a replacement hand request is pending", async () => {
    const mullState = { seed: 77, mulligans: 1, bottomed_ids: [], draws: 0 };
    engine.draw.mockResolvedValueOnce({
      state: mullState,
      hand: deck,
      cards_to_bottom: 1,
      available_actions: [
        { kind: "mulligan" },
        { kind: "put_on_bottom", instance_id: "bear" },
        { kind: "put_on_bottom", instance_id: "added-1" },
      ],
      library_count: 33,
    });
    renderOpened();
    const bottomBear = await screen.findByRole("button", { name: "Put Grizzly Bears on the bottom" });
    expect(bottomBear).toBeEnabled();
    expect(screen.getByRole("button", { name: "Mulligan" })).toBeEnabled();

    // Start a New hand request whose engine response is delayed.
    let resolveReplacement!: (hand: SampleHand) => void;
    engine.draw.mockImplementationOnce(() => new Promise<SampleHand>((resolve) => {
      resolveReplacement = resolve;
    }));
    fireEvent.click(screen.getByRole("button", { name: "New hand" }));
    expect(engine.draw).toHaveBeenCalledTimes(2);

    // Every action bound to the superseded hand is disabled and cannot fire against the replacement.
    expect(screen.getByRole("button", { name: "Mulligan" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Draw a card" })).toBeDisabled();
    expect(bottomBear).toBeDisabled();
    fireEvent.click(bottomBear);
    fireEvent.click(screen.getByRole("button", { name: "Mulligan" }));
    expect(engine.draw).toHaveBeenCalledTimes(2);

    // Once the replacement arrives, only its own available actions become active.
    const nextState = { seed: 99, mulligans: 0, bottomed_ids: [], draws: 0 };
    resolveReplacement({
      state: nextState,
      hand: [deck[1]!],
      cards_to_bottom: 0,
      available_actions: [{ kind: "draw" }],
      library_count: 33,
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Draw a card" })).toBeEnabled());
    expect(screen.queryByRole("button", { name: "Put Grizzly Bears on the bottom" })).toBeNull();
  });

  it("has nothing to draw from an empty deck, and says when the engine is unavailable", async () => {
    render(<SampleHandControl kind="Quick" deck={[]} commanders={[]} triggerClassName={() => ""} />);
    expect(screen.getByRole("button", { name: "Sample Hand" })).toBeDisabled();
    cleanup();
    engine.draw.mockRejectedValue(new Error("no wasm"));
    renderOpened();
    expect(await screen.findByRole("alert")).toHaveTextContent("Sample hands are unavailable right now.");
  });
});
