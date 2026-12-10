import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignRecyclePage } from "../../pages/CampaignRecyclePage";
import { CampaignShopPage } from "../../pages/CampaignShopPage";
import { listCampaignSaves, resetCampaignDbHandle, writeCampaignSave } from "../persistence/campaignDb";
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
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ tst: testPool() }))));
});

async function setup(patch: Record<string, unknown>) {
  const created = (await useCampaignStore.getState().create("Camp", "TST"))!;
  const save = { ...useCampaignStore.getState().saves.find((s) => s.id === created.id)!, ...patch };
  await writeCampaignSave(save);
  useCampaignStore.setState({ saves: [save], status: "ready" });
  return created.id;
}

const at = (path: string, element: React.ReactElement, route: string) =>
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path={route} element={element} />
      </Routes>
    </MemoryRouter>,
  );

describe("CampaignShopPage", () => {
  it("buys a booster with gold and disables what the player cannot afford", async () => {
    const id = await setup({ gold: 300 });
    at(`/campaign/${id}/shop`, <CampaignShopPage />, "/campaign/:id/shop");
    const buyOne = await screen.findByRole("button", { name: /^1 booster/ });
    expect(screen.getByRole("button", { name: /^10 boosters/ })).toBeDisabled();
    expect(buyOne).toBeEnabled();
    fireEvent.click(buyOne);
    await screen.findByText("Bought 1 booster(s). They are on your shelf.");
    expect(useCampaignStore.getState().saves[0].gold).toBe(50);
    expect(useCampaignStore.getState().saves[0].sealedBoosters).toHaveLength(13);
    await waitFor(() => expect(screen.getByRole("button", { name: /^1 booster/ })).toBeDisabled());
  });

  it("lists the daily cards", async () => {
    const id = await setup({ gold: 0 });
    at(`/campaign/${id}/shop`, <CampaignShopPage />, "/campaign/:id/shop");
    await screen.findByText("Card shop of the day");
    expect((await screen.findAllByRole("listitem")).length).toBeGreaterThan(0);
  });
});

describe("CampaignRecyclePage", () => {
  it("recycles ten commons into one uncommon", async () => {
    const id = await setup({ inventory: { "TST:1": 4, "TST:2": 3, "TST:3": 3 } });
    at(`/campaign/${id}/recycle`, <CampaignRecyclePage />, "/campaign/:id/recycle");
    const recycleButton = await screen.findByRole("button", { name: /^Recycle \(0\/10\)/ });
    expect(recycleButton).toBeDisabled();
    for (const [name, times] of [["C1", 4], ["C2", 3], ["C3", 3]] as const) {
      for (let i = 0; i < times; i += 1) fireEvent.click(screen.getByRole("button", { name: `One more ${name}` }));
    }
    const ready = await screen.findByRole("button", { name: "Recycle (10/10)" });
    fireEvent.click(ready);
    await screen.findByText(/^You received /);
    const save = useCampaignStore.getState().saves[0];
    expect(Object.values(save.inventory).reduce((a, b) => a + b, 0)).toBe(1);
    expect(save.counters.recycles).toBe(1);
  });
});
