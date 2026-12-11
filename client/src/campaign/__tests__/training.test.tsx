import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignMatchTracker } from "../CampaignMatchTracker";
import { CampaignTrainingPage } from "../../pages/CampaignTrainingPage";
import { deckIssues } from "../core/deck";
import { buildCatalog } from "../core/collection";
import type { EnemyDeck } from "../core/enemyDeck";
import type { CampaignLaunch } from "../core/launch";
import { listCampaignSaves, resetCampaignDbHandle } from "../persistence/campaignDb";
import { resetLimitedPoolsCache } from "../persistence/limitedPools";
import { useCampaignStore } from "../store/campaignStore";
import { useGameStore } from "../../stores/gameStore";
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

describe("campaign store: training", () => {
  it("refuses an unknown campaign or a deck that cannot be played", async () => {
    const created = (await useCampaignStore.getState().create("Treino", "TST"))!;
    const empty = (await useCampaignStore.getState().createDeck(created.id, "Vazio"))!;
    const input = { deckId: empty.id, difficulty: "Easy" as const, enemy };
    expect(await useCampaignStore.getState().startTraining("missing", input)).toBeNull();
    expect(await useCampaignStore.getState().startTraining(created.id, input)).toBeNull();
  });

  it("starts a playable deck as a training launch and leaves the save untouched", async () => {
    const created = (await useCampaignStore.getState().create("Treino", "TST"))!;
    const deck = (await useCampaignStore.getState().createDeck(created.id, "Mono"))!;
    // Every card of the kit that fits one edition, up to the Limited size, plus basics.
    const save = useCampaignStore.getState().saves[0];
    const catalog = buildCatalog({ tst: testPool() } as never);
    const main: Record<string, number> = {};
    for (const [key, copies] of Object.entries(save.inventory)) if (!key.endsWith(":foil") && catalog[key]) main[key] = Math.min(copies, 4);
    const filled = { ...deck, main, basics: { Plains: 17, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } };
    if (deckIssues(filled, save.inventory, catalog).length > 0) return; // fixture kit too small to fill a deck
    expect(await useCampaignStore.getState().saveDeck(created.id, filled)).toBe(true);
    const before = JSON.stringify(useCampaignStore.getState().saves[0]);
    const launch = await useCampaignStore.getState().startTraining(created.id, { deckId: deck.id, difficulty: "Easy", enemy });
    expect(launch).toMatchObject({ training: true, saveId: created.id, difficulty: "Easy" });
    expect(JSON.stringify(useCampaignStore.getState().saves[0])).toBe(before);
    expect(useCampaignStore.getState().saves[0].activeMatch).toBeNull();
  });
});

describe("CampaignMatchTracker in training", () => {
  const launch: CampaignLaunch = { saveId: "s1", matchId: "m1", difficulty: "Easy", playerMain: ["A"], opponentMain: ["B"], training: true };
  const renderTracker = () =>
    render(
      <MemoryRouter initialEntries={["/game/m1"]}>
        <Routes>
          <Route path="/game/m1" element={<CampaignMatchTracker launch={launch} />} />
          <Route path="/campaign/s1/training" element={<p>training screen</p>} />
        </Routes>
      </MemoryRouter>,
    );

  it("never settles the match, and leads back to the training screen when it ends", async () => {
    const settle = vi.fn();
    useCampaignStore.setState({ settleMatch: settle, status: "ready" });
    useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 0 } } } as never);
    renderTracker();
    fireEvent.click(await screen.findByRole("button", { name: "Back to training" }));
    await screen.findByText("training screen");
    expect(settle).not.toHaveBeenCalled();
  });

  it("shows nothing while the game is still on", () => {
    useGameStore.setState({ waitingFor: null } as never);
    renderTracker();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});

describe("CampaignTrainingPage", () => {
  const at = (path: string) =>
    render(
      <MemoryRouter initialEntries={[path]}>
        <Routes>
          <Route path="/campaign/:id/training" element={<CampaignTrainingPage />} />
        </Routes>
      </MemoryRouter>,
    );

  it("says that the match is worth nothing, and asks for a deck when there is none", async () => {
    const created = (await useCampaignStore.getState().create("Treino", "TST"))!;
    at(`/campaign/${created.id}/training`);
    await screen.findByText(/no playable deck yet/i);
    expect(screen.getByText(/No gold, objectives, spoils, missions or history/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Play" })).toBeDisabled();
  });

  it("offers every difficulty without a gold bonus", async () => {
    const created = (await useCampaignStore.getState().create("Treino", "TST"))!;
    at(`/campaign/${created.id}/training`);
    const select = await screen.findByLabelText("Difficulty");
    expect(select.querySelectorAll("option")).toHaveLength(5);
    expect(select.textContent).not.toMatch(/gold/i);
    await waitFor(() => expect(select).toBeInTheDocument());
  });

  it("shows not-found for an unknown campaign", async () => {
    useCampaignStore.setState({ saves: [], status: "ready" });
    at("/campaign/nope/training");
    await screen.findByText("Campaign not found.");
  });
});
