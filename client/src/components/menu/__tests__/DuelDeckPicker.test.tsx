import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { STORAGE_KEY_PREFIX } from "../../../constants/storage";
import type { DeckMap, UseDecksResult } from "../../../hooks/useDecks";
import { DuelDeckPicker } from "../DuelDeckPicker";

const decks: DeckMap = {
  Elves_DD1: {
    code: "DD1",
    name: "Elves",
    type: "Duel Deck",
    releaseDate: "2007-11-16",
    coveragePct: 100,
    // One row per printing, the way the published DD1 list repeats Forest.
    mainBoard: [
      { name: "Llanowar Elves", count: 41 },
      { name: "Forest", count: 5 },
      { name: "Forest", count: 5 },
      { name: "Forest", count: 5 },
      { name: "Forest", count: 4 },
    ],
  },
  Goblins_DD1: {
    code: "DD1",
    name: "Goblins",
    type: "Duel Deck",
    releaseDate: "2007-11-16",
    coveragePct: 98,
    unsupported: ["Ib Halfheart, Goblin Tactician"],
    mainBoard: [{ name: "Ib Halfheart, Goblin Tactician", count: 1 }, { name: "Mountain", count: 59 }],
  },
};

const catalog = vi.hoisted(() => ({ useDecks: vi.fn<() => UseDecksResult>() }));
vi.mock("../../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useDecks")>(),
  useDecks: catalog.useDecks,
}));

beforeEach(() => {
  localStorage.clear();
  catalog.useDecks.mockReturnValue({ decks, status: "success", missing: null });
});
afterEach(cleanup);

describe("DuelDeckPicker", () => {
  it("hands over the picked half first and the other half second", async () => {
    const user = userEvent.setup();
    const onPick = vi.fn();
    render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={onPick} />);

    await user.click(screen.getByRole("button", { name: /^Play Goblins/ }));

    expect(onPick).toHaveBeenCalledExactlyOnceWith(
      { deckId: "Goblins_DD1", deck: decks.Goblins_DD1 },
      { deckId: "Elves_DD1", deck: decks.Elves_DD1 },
      { name: "[Pre-built] Goblins (DD1)", raw: null },
    );
  });

  it("shows both card lists on request and marks the cards the engine cannot play yet", async () => {
    const user = userEvent.setup();
    render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={vi.fn()} />);
    expect(screen.queryByText("Llanowar Elves")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show deck lists" }));

    const elves = within(screen.getByRole("region", { name: "Elves" }));
    const goblins = within(screen.getByRole("region", { name: "Goblins" }));
    expect(elves.getByText("60 cards")).toBeInTheDocument();
    expect(elves.getByText("Llanowar Elves").closest("li")).toHaveTextContent("41Llanowar Elves");
    expect(elves.getAllByRole("listitem").map((row) => row.textContent)).toEqual(["41Llanowar Elves", "19Forest"]);
    expect(elves.queryByText(/not fully supported yet/)).not.toBeInTheDocument();
    expect(goblins.getByText(/Ib Halfheart/).closest("li")).toHaveTextContent("not fully supported yet");
    expect(goblins.getByText("Mountain").closest("li")).not.toHaveTextContent("not fully supported yet");

    await user.click(screen.getByRole("button", { name: "Hide deck lists" }));
    expect(screen.queryByText("Llanowar Elves")).not.toBeInTheDocument();
  });

  it("says which half would be played from the player's saved copy", () => {
    localStorage.setItem(`${STORAGE_KEY_PREFIX}[Pre-built] Elves (DD1)`, JSON.stringify({ main: [], sideboard: [] }));
    render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={vi.fn()} />);

    expect(screen.getByRole("button", { name: /^Play Elves/ }))
      .toHaveAccessibleDescription(/Uses the copy saved in your decks/);
    expect(screen.getByRole("button", { name: /^Play Goblins/ }))
      .toHaveAccessibleDescription("Elves vs. Goblins");
  });

  it("lists the matchups it has while others are missing", () => {
    catalog.useDecks.mockReturnValue({ decks, status: "success", missing: "error" });
    render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={vi.fn()} />);

    expect(screen.getByRole("button", { name: /^Play Elves/ })).toBeInTheDocument();
  });

  it.each([
    ["the catalog is loading", { decks: null, status: "loading", missing: "loading" }, "Loading deck catalog…"],
    ["the catalog failed", { decks: null, status: "error", missing: "error" }, /Could not load the preconstructed deck catalog/],
    ["only the Duel Decks are loading", { decks: {}, status: "success", missing: "loading" }, "Loading deck catalog…"],
    ["only the Duel Decks failed", { decks: {}, status: "success", missing: "error" }, /Could not load the preconstructed deck catalog/],
    ["the catalog has no Duel Decks", { decks: {}, status: "success", missing: null }, "No Duel Decks are available."],
  ] satisfies [string, UseDecksResult, string | RegExp][])("explains having nothing to list when %s", (_when, result, message) => {
    catalog.useDecks.mockReturnValue(result);
    render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={vi.fn()} />);

    expect(screen.getByText(message)).toBeInTheDocument();
  });
});
