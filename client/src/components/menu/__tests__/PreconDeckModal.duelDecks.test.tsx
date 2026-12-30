/** The precon importer finds Duel Decks by their product's published title, through the real catalog loader. */
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";

import { DuelDeckPicker } from "../DuelDeckPicker";
import { PreconDeckModal } from "../PreconDeckModal";

const deck = (name: string, code: string, card: string) => ({
  code,
  name,
  type: "Duel Deck",
  coveragePct: 100,
  mainBoard: [{ name: card, count: 60 }],
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("finds both halves of a product whose title is not made of their names", async () => {
  vi.stubGlobal("fetch", vi.fn(async (url: string) => new Response(JSON.stringify(url === "/set-list.json"
    ? {
      DDT: { code: "DDT", name: "Duel Decks: Merfolk vs. Goblins", isOnlineOnly: false },
      DDU: { code: "DDU", name: "Duel Decks: Elves vs. Inventors", isOnlineOnly: false },
    }
    : {
      Goblins_DDT: deck("Goblins", "DDT", "Mountain"),
      Merfolk_DDT: deck("Merfolk", "DDT", "Island"),
      IngeniousMachinists_DDU: deck("Ingenious Machinists", "DDU", "Island"),
      WoodlandWarriors_DDU: deck("Woodland Warriors", "DDU", "Forest"),
    }))));
  const { unmount } = render(<PreconDeckModal open onClose={vi.fn()} onImported={vi.fn()} />);

  expect(await screen.findByText("Merfolk vs. Goblins - Goblins")).toBeInTheDocument();
  await userEvent.setup().type(screen.getByRole("textbox"), "Inventors");
  expect(screen.getByText("Elves vs. Inventors - Ingenious Machinists")).toBeInTheDocument();
  expect(screen.getByText("Elves vs. Inventors - Woodland Warriors")).toBeInTheDocument();
  expect(screen.queryByText("Merfolk vs. Goblins - Goblins")).not.toBeInTheDocument();
  unmount();

  render(<DuelDeckPicker open eyebrow="Match Setup" onClose={vi.fn()} onPick={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "Elves vs. Inventors" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /^Play Woodland Warriors/ })).toBeInTheDocument();
});
