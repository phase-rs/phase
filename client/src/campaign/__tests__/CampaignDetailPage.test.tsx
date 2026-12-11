import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignDetailPage } from "../../pages/CampaignDetailPage";
import { listCampaignSaves, resetCampaignDbHandle } from "../persistence/campaignDb";
import { resetLimitedPoolsCache } from "../persistence/limitedPools";
import { useCampaignStore } from "../store/campaignStore";
import { testPool } from "./fixtures";

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => {} }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));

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
});

function renderAt(id: string) {
  return render(
    <MemoryRouter initialEntries={[`/campaign/${id}`]}>
      <Routes>
        <Route path="/campaign/:id" element={<CampaignDetailPage />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("CampaignDetailPage", () => {
  it("shows the sealed shelf and opens a booster, listing its cards", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));
    const created = (await useCampaignStore.getState().create("Minha", "TST"))!;
    renderAt(created.id);

    await screen.findByText("Test Set (TST) ×12");
    fireEvent.click(screen.getByRole("button", { name: "Open 1" }));
    await screen.findByText("Booster 1");
    await screen.findByText("8 cards in your collection");
    await screen.findByText("Test Set (TST) ×11");
    expect(screen.getAllByText("New!").length).toBeGreaterThan(0);
  });

  it("creates a deck in the chosen format", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));
    const created = (await useCampaignStore.getState().create("Minha", "TST"))!;
    renderAt(created.id);
    const name = await screen.findByLabelText("New deck name");
    fireEvent.change(name, { target: { value: "Grande" } });
    fireEvent.change(screen.getByLabelText("Format"), { target: { value: "expanded" } });
    expect(screen.getByRole("option", { name: "Expanded Limited (60 cards)" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Create deck" }));
    await waitFor(() => expect(useCampaignStore.getState().saves[0].decks[0]).toMatchObject({ name: "Grande", format: "expanded" }));
  });

  it("shows not-found for an unknown campaign", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({}))));
    renderAt("nope");
    await screen.findByText("Campaign not found.");
  });
});
