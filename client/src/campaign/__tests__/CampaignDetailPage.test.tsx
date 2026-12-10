import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, it, vi } from "vitest";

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
  it("opens a booster and lists its cards", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ TST: testPool() }))));
    const created = (await useCampaignStore.getState().create("Minha"))!;
    renderAt(created.id);

    await screen.findByText("Test Set (TST)");
    fireEvent.click(screen.getByRole("button", { name: "Open 1 booster" }));
    await screen.findByText("Booster 1");
    await screen.findByText("8 cards in your collection");
  });

  it("explains when edition data is unavailable", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("", { status: 404 })));
    const created = (await useCampaignStore.getState().create("Sem dados"))!;
    renderAt(created.id);
    await screen.findByText(/Could not load the edition data/);
  });

  it("shows not-found for an unknown campaign", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({}))));
    renderAt("nope");
    await screen.findByText("Campaign not found.");
  });
});
