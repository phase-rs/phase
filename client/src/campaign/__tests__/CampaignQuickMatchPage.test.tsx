import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignQuickMatchPage } from "../../pages/CampaignQuickMatchPage";
import type { EnemyDeck } from "../core/enemyDeck";
import type { CampaignSave } from "../core/types";
import { finishQuickMatch, startQuickMatch } from "../core/quickMatch";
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

const enemy: EnemyDeck = {
  setCode: "TST",
  colors: ["W", "U"],
  cards: [{ key: "TST:1", name: "C1", rarity: "common" }],
  basics: { Plains: 9, Island: 8, Swamp: 0, Mountain: 0, Forest: 0 },
};

async function setup(transform: (save: CampaignSave) => CampaignSave) {
  const created = (await useCampaignStore.getState().create("Camp", "TST"))!;
  const save = transform(useCampaignStore.getState().saves.find((s) => s.id === created.id)!);
  await writeCampaignSave(save);
  useCampaignStore.setState({ saves: [save], status: "ready" });
  return created.id;
}

const at = (path: string) =>
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/campaign/:id/quick" element={<CampaignQuickMatchPage />} />
      </Routes>
    </MemoryRouter>,
  );

describe("CampaignQuickMatchPage", () => {
  it("tells the player to build a deck when none is playable", async () => {
    const id = await setup((s) => s);
    at(`/campaign/${id}/quick`);
    await screen.findByText(/no playable deck yet/i);
  });

  it("shows the match in progress with resume and give up; giving up pays the loss gold", async () => {
    const id = await setup((s) =>
      startQuickMatch(s, { id: "g1", startedAt: new Date().toISOString(), difficulty: "Medium", deckId: "d1", deckName: "Mono", deckColors: 0, enemy }),
    );
    at(`/campaign/${id}/quick`);
    await screen.findByText("Match in progress");
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Give up" }));
    await waitFor(() => expect(useCampaignStore.getState().saves[0].activeMatch).toBeNull());
    expect(useCampaignStore.getState().saves[0].gold).toBe(60);
    expect(useCampaignStore.getState().saves[0].history[0]).toMatchObject({ result: "loss", abandoned: true });
  });

  it("shows the result screen with the gold breakdown", async () => {
    const id = await setup((s) => {
      const started = startQuickMatch(s, { id: "g1", startedAt: "2026-01-02T10:00:00.000Z", difficulty: "Hard", deckId: "d1", deckName: "Mono", deckColors: 0, enemy });
      return finishQuickMatch(started, { matchId: "g1", result: "win", endedAt: "2026-01-02T10:20:00.000Z", day: "2026-01-02", abandoned: false, stats: null }).save;
    });
    at(`/campaign/${id}/quick?result=g1`);
    await screen.findByText("Victory!");
    expect(screen.getByText("First win of the day: +1200 gold")).toBeInTheDocument();
    expect(screen.getByText("Difficulty multiplier: ×1.10")).toBeInTheDocument();
    expect(screen.getByText("Total: 1617 gold")).toBeInTheDocument();
  });

  it("shows the objectives of a win and lets the player take one spoil card", async () => {
    const richEnemy: EnemyDeck = {
      ...enemy,
      cards: [
        { key: "TST:1", name: "C1", rarity: "common" },
        { key: "TST:20", name: "R1", rarity: "rare" },
        { key: "TST:22", name: "M1", rarity: "mythic" },
      ],
    };
    const id = await setup((s) => {
      const started = startQuickMatch(s, { id: "g1", startedAt: "2026-01-02T10:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "Mono", deckColors: 0, enemy: richEnemy });
      const stats = { turns: 2, spellsCast: 12, bigSpellsCast: 6, lifeLost: 0, finalLife: 20 };
      return finishQuickMatch(started, { matchId: "g1", result: "win", endedAt: "2026-01-02T10:20:00.000Z", day: "2026-01-02", abandoned: false, stats }).save;
    });
    at(`/campaign/${id}/quick?result=g1`);
    await screen.findByText("Victory!");
    expect(screen.getAllByRole("list").some((l) => l.textContent?.includes("gold") || l.textContent?.includes("Wildcard"))).toBe(true);
    expect(screen.getByRole("region", { name: "Objectives" })).toBeInTheDocument();
    expect(screen.getByText("Spoils of war")).toBeInTheDocument();
    const before = useCampaignStore.getState().saves[0].inventory["TST:22"] ?? 0;
    fireEvent.click(screen.getAllByRole("button", { name: "Take" })[0]);
    await waitFor(() => expect(useCampaignStore.getState().saves[0].pendingSpoils).toEqual([]));
    await screen.findByText(/Added to your collection/);
    const inventory = useCampaignStore.getState().saves[0].inventory;
    expect(Object.values(inventory).reduce((a, b) => a + b, 0)).toBeGreaterThan(before);
    expect(screen.queryByText("Spoils of war")).not.toBeInTheDocument();
  });
});
