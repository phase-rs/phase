import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignDetailPage } from "../../pages/CampaignDetailPage";
import { CampaignMissionsPage } from "../../pages/CampaignMissionsPage";
import { CampaignStatsPage } from "../../pages/CampaignStatsPage";
import { MISSIONS } from "../config/campaignConfig";
import { weekOfDay } from "../core/tournament";
import type { CampaignSave, MatchRecord } from "../core/types";
import { listCampaignSaves, resetCampaignDbHandle, writeCampaignSave } from "../persistence/campaignDb";
import { resetLimitedPoolsCache } from "../persistence/limitedPools";
import { localDay, useCampaignStore } from "../store/campaignStore";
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
        <Route path="/campaign/:id" element={<CampaignDetailPage />} />
        <Route path="/campaign/:id/missions" element={<CampaignMissionsPage />} />
        <Route path="/campaign/:id/stats" element={<CampaignStatsPage />} />
      </Routes>
    </MemoryRouter>,
  );

/** A board of today with one finished mission, one half done and the weekly ones untouched. */
const withBoard = (save: CampaignSave): CampaignSave => {
  const day = localDay(new Date());
  return {
    ...save,
    missions: {
      day,
      week: weekOfDay(day),
      daily: [
        { id: "dayWin2", progress: MISSIONS.dayWin2.target, claimed: false },
        { id: "dayTwoColors2", progress: 1, claimed: false },
        { id: "dayBuy1", progress: 1, claimed: true },
      ],
      weekly: [
        { id: "weekWin8", progress: 0, claimed: false },
        { id: "weekOneColor3", progress: 0, claimed: false },
        { id: "weekOpen5", progress: 0, claimed: false },
        { id: "weekTopTwo", progress: 0, claimed: false },
      ],
    },
  };
};

const record = (n: number, result: "win" | "loss", over: Partial<MatchRecord> = {}): MatchRecord => ({
  id: `m${n}`,
  endedAt: "2026-12-01T10:00:00.000Z",
  result,
  abandoned: false,
  deckId: "d1",
  deckName: "Mono",
  format: "limited",
  enemySet: "TST",
  enemyColors: ["W", "U"],
  difficulty: "Medium",
  tournament: false,
  gold: { base: 100, firstWin: 0, objectives: 0, multiplier: 1, total: 100 },
  stats: null,
  objectives: [],
  spoilsOffered: false,
  ...over,
});

describe("CampaignMissionsPage", () => {
  it("lists both boards with progress, and only a finished mission can be collected", async () => {
    const id = await setup(withBoard);
    at(`/campaign/${id}/missions`);
    const daily = await screen.findByText("Daily missions");
    expect(daily).toBeInTheDocument();
    expect(screen.getByText("Win 2 quick matches")).toBeInTheDocument();
    expect(screen.getByText("Buy 1 card")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Win 2 quick matches with a two-color deck" })).toHaveAttribute("aria-valuenow", "1");
    expect(screen.getByText("Collected")).toBeInTheDocument();
    const collect = screen.getAllByRole("button", { name: "Collect" });
    expect(collect[0]).toBeEnabled();
    expect(collect[1]).toBeDisabled();
  });

  it("collects the prize and marks the mission as collected", async () => {
    const id = await setup(withBoard);
    at(`/campaign/${id}/missions`);
    const win2 = (await screen.findByText("Win 2 quick matches")).closest("li")!;
    expect(within(win2).getByText(/Prize: 180 gold/)).toBeInTheDocument();
    fireEvent.click(within(win2).getByRole("button", { name: "Collect" }));
    await waitFor(() => expect(within(win2).getByText("Collected")).toBeInTheDocument());
    const saved = useCampaignStore.getState().saves.find((s) => s.id === id)!;
    expect(saved.gold).toBe(180);
    expect(saved.missions.daily[0].claimed).toBe(true);
  });

  it("draws fresh boards for a save that never had any", async () => {
    const id = await setup((s) => s);
    at(`/campaign/${id}/missions`);
    await screen.findByText("Weekly missions");
    expect(screen.getAllByRole("progressbar")).toHaveLength(7);
  });

  it("shows not-found for an unknown campaign", async () => {
    useCampaignStore.setState({ saves: [], status: "ready" });
    at("/campaign/nope/missions");
    await screen.findByText("Campaign not found.");
  });
});

describe("CampaignStatsPage", () => {
  it("says so when there are no matches yet", async () => {
    const id = await setup((s) => s);
    at(`/campaign/${id}/stats`);
    await screen.findByText("No matches played yet.");
  });

  it("shows the record, the streaks and the tallies from the history", async () => {
    const id = await setup((s) => ({ ...s, history: [record(3, "win"), record(2, "win"), record(1, "loss", { enemyColors: ["R"], gold: { base: 0, firstWin: 0, objectives: 0, multiplier: 1, total: 0 } })] }));
    at(`/campaign/${id}/stats`);
    await screen.findByText("Matches");
    const figure = (label: string) => screen.getByText(label).closest("div")!;
    expect(within(figure("Played")).getByText("3")).toBeInTheDocument();
    expect(within(figure("Wins")).getByText("2")).toBeInTheDocument();
    expect(within(figure("Win rate")).getByText("67%")).toBeInTheDocument();
    expect(within(figure("Current streak")).getByText("2")).toBeInTheDocument();
    expect(within(figure("Gold earned")).getByText("200")).toBeInTheDocument();
    expect(screen.getByText("2 of 3 won")).toBeInTheDocument();
    expect(screen.getByText("Red")).toBeInTheDocument();
  });
});

describe("CampaignDetailPage links", () => {
  it("opens missions and statistics, and flags the open weekly tournament", async () => {
    const id = await setup((s) => s);
    at(`/campaign/${id}`);
    await screen.findByRole("button", { name: "Missions" });
    expect(screen.getByRole("button", { name: "Statistics" })).toBeInTheDocument();
    expect(screen.getByText("The weekly tournament is open this week.")).toBeInTheDocument();
  });

  it("hides the weekly notice once this week's weekly was entered", async () => {
    const id = await setup((s) => ({ ...s, tournamentDays: { ...s.tournamentDays, weekly: weekOfDay(localDay(new Date())) } }));
    at(`/campaign/${id}`);
    await screen.findByRole("button", { name: "Missions" });
    expect(screen.queryByText("The weekly tournament is open this week.")).not.toBeInTheDocument();
  });
});
