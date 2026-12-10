import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignListPage } from "../../pages/CampaignListPage";
import { resetLimitedPoolsCache } from "../persistence/limitedPools";
import { testPool } from "./fixtures";
import { useCampaignStore } from "../store/campaignStore";
import { listCampaignSaves, resetCampaignDbHandle } from "../persistence/campaignDb";

vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => {} }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

beforeEach(async () => {
  for (const s of await listCampaignSaves()) await useCampaignStore.getState().remove(s.id);
  resetCampaignDbHandle();
  useCampaignStore.setState({ saves: [], status: "idle" });
  resetLimitedPoolsCache();
  vi.stubGlobal("__DRAFT_POOLS_URL__", "/draft-pools.json");
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));
});

function renderPage() {
  return render(
    <MemoryRouter>
      <CampaignListPage />
    </MemoryRouter>,
  );
}

describe("CampaignListPage", () => {
  it("shows the empty state, then creates and deletes a campaign", async () => {
    renderPage();
    await screen.findByText("No campaigns yet. Create your first one above.");

    fireEvent.change(screen.getByPlaceholderText("Campaign name"), { target: { value: "Teste" } });
    await screen.findByText("Test Set (TST)"); // edition list loaded
    fireEvent.click(screen.getByRole("button", { name: "Create campaign" }));
    await screen.findByText("Teste");
    expect(useCampaignStore.getState().saves[0].sealedBoosters).toHaveLength(12); // starter kit

    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    fireEvent.click(screen.getByRole("button", { name: "Yes, delete" }));
    await waitFor(() => expect(screen.queryByText("Teste")).toBeNull());
  });

  it("keeps the create button disabled for a blank name", async () => {
    renderPage();
    await screen.findByText("No campaigns yet. Create your first one above.");
    expect(screen.getByRole("button", { name: "Create campaign" })).toBeDisabled();
  });

  it("shows a friendly error when the imported file is not a campaign", async () => {
    renderPage();
    await screen.findByText("No campaigns yet. Create your first one above.");
    const file = new File(["{\"hello\":1}"], "x.json", { type: "application/json" });
    Object.defineProperty(file, "text", { value: () => Promise.resolve("{\"hello\":1}") });
    fireEvent.change(screen.getByTestId("campaign-import-input"), { target: { files: [file] } });
    await screen.findByText("That file is not a campaign export.");
  });
});
