import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SampleHand, SampleHandRequest } from "../../../adapter/draft-adapter";

const engine = vi.hoisted(() => ({ draw: vi.fn<(request: SampleHandRequest) => Promise<SampleHand>>() }));
vi.mock("../../../adapter/draft-adapter", () => ({ drawSampleHand: engine.draw }));
vi.mock("../DraftCardTile", () => ({ DraftCardTile: ({ name }: { name: string }) => <span>{name}</span> }));

import { SampleHandControl } from "../SampleHandControl";

const deck = [
  { instance_id: "bear", name: "Grizzly Bears", set_code: "TST", collector_number: "1" },
  { instance_id: "added-1", name: "Forest" },
];
const opening: SampleHand = {
  hand_ids: ["bear", "added-1"], cards_to_bottom: 0, can_mulligan: true, can_draw: true, library_count: 33,
};

function renderOpened() {
  render(<SampleHandControl kind="Quick" deck={deck} commanders={[]} triggerClassName={() => ""} />);
  fireEvent.click(screen.getByRole("button", { name: "Sample Hand" }));
}
const lastRequest = () => engine.draw.mock.calls.at(-1)![0];

describe("SampleHandControl", () => {
  beforeEach(() => { engine.draw.mockReset().mockResolvedValue(opening); });
  afterEach(cleanup);

  it("renders the engine's hand for the deck, added cards included", async () => {
    renderOpened();
    const hand = await screen.findByRole("list", { name: "Sample hand" });
    await waitFor(() => expect(within(hand).getAllByRole("listitem")).toHaveLength(2));
    expect(hand).toHaveTextContent("Grizzly BearsForest");
    expect(screen.getByText("2 in hand, 33 in library")).toBeInTheDocument();
    expect(lastRequest()).toMatchObject({
      kind: "Quick", mulligans: 0, bottomed_ids: [], draws: 0, commanders: [],
      deck: [{ instance_id: "bear", name: "Grizzly Bears" }, { instance_id: "added-1", name: "Forest" }],
    });
  });

  it("sends each mulligan, bottomed card and draw to the engine on one seed", async () => {
    renderOpened();
    await waitFor(() => expect(screen.getByRole("button", { name: "Mulligan" })).toBeEnabled());
    const { seed } = lastRequest();

    engine.draw.mockResolvedValue({ ...opening, cards_to_bottom: 1, can_draw: false });
    fireEvent.click(screen.getByRole("button", { name: "Mulligan" }));
    const bottom = await screen.findByRole("button", { name: "Put Grizzly Bears on the bottom" });
    expect(screen.getByText("Choose 1 card to put on the bottom of your library.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Draw a card" })).toBeDisabled();
    expect(lastRequest()).toMatchObject({ seed, mulligans: 1 });

    engine.draw.mockResolvedValue({ ...opening, hand_ids: ["added-1"], can_mulligan: false });
    fireEvent.click(bottom);
    await waitFor(() => expect(screen.getByRole("button", { name: "Draw a card" })).toBeEnabled());
    expect(lastRequest()).toMatchObject({ seed, mulligans: 1, bottomed_ids: ["bear"], draws: 0 });
    expect(screen.getByRole("button", { name: "Mulligan" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Draw a card" }));
    await waitFor(() => expect(lastRequest()).toMatchObject({ seed, bottomed_ids: ["bear"], draws: 1 }));

    fireEvent.click(screen.getByRole("button", { name: "New hand" }));
    await waitFor(() => expect(lastRequest()).toMatchObject({ mulligans: 0, bottomed_ids: [], draws: 0 }));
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
