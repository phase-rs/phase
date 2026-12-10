import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignCollectionPage } from "../../pages/CampaignCollectionPage";
import { CampaignDeckPage } from "../../pages/CampaignDeckPage";
import { listCampaignSaves, resetCampaignDbHandle, writeCampaignSave } from "../persistence/campaignDb";
import { resetLimitedPoolsCache } from "../persistence/limitedPools";
import { useCampaignStore } from "../store/campaignStore";
import { testPool } from "./fixtures";

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => {} }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../persistence/cardFacts", () => ({
  loadCardFacts: async () => (name: string) => ({ manaCost: name === "C1" ? "{R}" : "{G}", isLand: false }),
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

beforeEach(async () => {
  for (const s of await listCampaignSaves()) await useCampaignStore.getState().remove(s.id);
  resetCampaignDbHandle();
  resetLimitedPoolsCache();
  useCampaignStore.setState({ saves: [], status: "idle" });
  vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
  const pool = testPool();
  pool.prints = pool.sheets.common.cards.map((c) => ({
    name: c.name, set_code: c.set_code, collector_number: c.collector_number, rarity: c.rarity, booster_eligible: true,
  }));
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: pool }))));
});

async function setup() {
  const created = (await useCampaignStore.getState().create("Camp", "TST"))!;
  const deck = (await useCampaignStore.getState().createDeck(created.id, "Meu deck"))!;
  const save = useCampaignStore.getState().saves.find((s) => s.id === created.id)!;
  // Give the player 2 × C1 and 1 × C2 without going through boosters.
  const stocked = { ...save, inventory: { "TST:1": 2, "TST:2": 1 } };
  await writeCampaignSave(stocked);
  useCampaignStore.setState({ saves: [stocked], status: "ready" });
  return { id: created.id, deckId: deck.id };
}

describe("CampaignDeckPage", () => {
  it("adds owned cards, refuses extras, and suggests lands from mana symbols", async () => {
    const { id, deckId } = await setup();
    render(
      <MemoryRouter initialEntries={[`/campaign/${id}/decks/${deckId}`]}>
        <Routes>
          <Route path="/campaign/:id/decks/:deckId" element={<CampaignDeckPage />} />
        </Routes>
      </MemoryRouter>,
    );
    await screen.findByText(/Main deck: 0 of 40 cards/);
    const row = (await screen.findByText("C1")).closest("li")!;
    fireEvent.click(within(row).getByRole("button", { name: "Main" }));
    fireEvent.click(within(row).getByRole("button", { name: "Main" }));
    await screen.findByText(/Main deck: 2 of 40 cards/);
    fireEvent.click(within(row).getByRole("button", { name: "Main" }));
    await screen.findByText("You have no more free copies of that card.");

    await waitFor(() => expect(screen.getByRole("button", { name: "Suggest lands" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Suggest lands" }));
    await screen.findByText("Mountain: 0 → 17"); // summary first; nothing applied yet
    expect(screen.getByText("Basic lands (0)")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    await screen.findByText("Basic lands (17)");
    expect(screen.getByText(/Main deck: 19 of 40 cards/)).toBeTruthy();

    // Still a draft: nothing is stored until the player saves.
    useCampaignStore.setState({ saves: [], status: "idle" });
    await useCampaignStore.getState().hydrate();
    expect(useCampaignStore.getState().saves.find((s) => s.id === id)!.decks[0].main).toEqual({});
    fireEvent.click(screen.getByRole("button", { name: "Save deck" }));
    await waitFor(() => expect(useCampaignStore.getState().saves.find((s) => s.id === id)!.decks[0].main).toEqual({ "TST:1": 2 }));

    await waitFor(async () => {
      useCampaignStore.setState({ saves: [], status: "idle" });
      await useCampaignStore.getState().hydrate();
      expect(useCampaignStore.getState().saves.find((s) => s.id === id)!.decks[0].basics.Mountain).toBe(17);
    });
    const stored = useCampaignStore.getState().saves.find((s) => s.id === id)!;
    expect(stored.decks[0].main).toEqual({ "TST:1": 2 });
    expect(stored.decks[0].basics.Mountain).toBe(17);
  });

  it("shows a not-found message for an unknown deck", async () => {
    const { id } = await setup();
    render(
      <MemoryRouter initialEntries={[`/campaign/${id}/decks/nope`]}>
        <Routes>
          <Route path="/campaign/:id/decks/:deckId" element={<CampaignDeckPage />} />
        </Routes>
      </MemoryRouter>,
    );
    await screen.findByText("Deck not found.");
  });
});

describe("CampaignCollectionPage", () => {
  it("lists the edition and filters to missing cards", async () => {
    const { id } = await setup();
    render(
      <MemoryRouter initialEntries={[`/campaign/${id}/collection`]}>
        <Routes>
          <Route path="/campaign/:id/collection" element={<CampaignCollectionPage />} />
        </Routes>
      </MemoryRouter>,
    );
    await screen.findByText("C1");
    expect(screen.getByText("C6")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Show"), { target: { value: "missing" } });
    await waitFor(() => expect(screen.queryByText("C1")).toBeNull());
    expect(screen.getByText("C3")).toBeTruthy();
  });
});
