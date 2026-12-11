import "fake-indexeddb/auto";

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CampaignTournamentPage } from "../../pages/CampaignTournamentPage";
import { TOURNAMENTS } from "../config/campaignConfig";
import type { EnemyDeck } from "../core/enemyDeck";
import { finishQuickMatch } from "../core/quickMatch";
import { weekIndex, weekStart, weeklyFormat } from "../core/tournament";
import { enterTournament, startTournamentMatch } from "../core/tournamentPlay";
import type { CampaignSave } from "../core/types";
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

const enemy: EnemyDeck = {
  setCode: "TST",
  colors: ["W", "U"],
  cards: [{ key: "TST:1", name: "C1", rarity: "common" }],
  basics: { Plains: 9, Island: 8, Swamp: 0, Mountain: 0, Forest: 0 },
};

async function setup(transform: (save: CampaignSave) => CampaignSave) {
  const created = (await useCampaignStore.getState().create("Camp", "TST"))!;
  const save = transform({ ...useCampaignStore.getState().saves.find((s) => s.id === created.id)!, gold: 5000 });
  await writeCampaignSave(save);
  useCampaignStore.setState({ saves: [save], status: "ready" });
  return created.id;
}

const entered = (save: CampaignSave, tier: "bronze" | "silver" | "gold" | "weekly" = "silver") => {
  const out = enterTournament(save, { tier, deckId: "d1", deckName: "Mono", now: new Date().toISOString(), day: localDay(new Date()), weekStart: weekStart(new Date()), deckFormat: "limited", prizeEdition: "TST" });
  if (!out.ok) throw new Error(out.reason);
  return out.save;
};

const at = (path: string) =>
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/campaign/:id/tournament" element={<CampaignTournamentPage />} />
      </Routes>
    </MemoryRouter>,
  );

describe("CampaignTournamentPage", () => {
  it("lists the four tiers with their fees and prizes, and cannot sign up without a deck", async () => {
    const id = await setup((s) => s);
    at(`/campaign/${id}/tournament`);
    await screen.findByText(/no playable deck yet/i);
    for (const name of ["Bronze", "Silver", "Gold", "Weekly"]) expect(screen.getByRole("region", { name })).toBeInTheDocument();
    const silver = screen.getByRole("region", { name: "Silver" });
    expect(within(silver).getByText(`Entry: ${TOURNAMENTS.silver.fee} gold`)).toBeInTheDocument();
    expect(within(silver).getByText(/champion 1920, finalist 960, semifinalist 480/)).toBeInTheDocument();
    expect(within(silver).getByRole("button", { name: "Enter" })).toBeDisabled();
    const weekly = screen.getByRole("region", { name: "Weekly" });
    expect(within(weekly).getByText(`Format: ${weeklyFormat(weekIndex(new Date())) === "expanded" ? "Expanded Limited" : "Limited"}`)).toBeInTheDocument();
    expect(within(weekly).getByText(/The format changes in \d day\(s\)\./)).toBeInTheDocument();
  });

  it("shows a tournament in progress: the bracket, the next rival and the play button", async () => {
    const id = await setup((s) => entered(s));
    at(`/campaign/${id}/tournament`);
    const saved = useCampaignStore.getState().saves[0];
    await screen.findByText(/Next: Quarterfinals against/);
    expect(screen.getByRole("region", { name: "Quarterfinals" })).toBeInTheDocument();
    expect(screen.getAllByText("You").length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Play round" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Enter" })).not.toBeInTheDocument();
    expect(saved.tournament?.status).toBe("playing");
  });

  it("shows the result of a finished tournament with its prize, and closes it", async () => {
    const id = await setup((s) => {
      const started = startTournamentMatch(entered(s, "gold"), { id: "m0", startedAt: "2026-03-04T10:00:00.000Z", enemy })!;
      const won = finishQuickMatch(started, { matchId: "m0", result: "win", endedAt: "2026-03-04T10:20:00.000Z", day: "2026-03-04", abandoned: false, stats: null }).save;
      const lostSemi = startTournamentMatch(won, { id: "m1", startedAt: "2026-03-04T11:00:00.000Z", enemy })!;
      return finishQuickMatch(lostSemi, { matchId: "m1", result: "loss", endedAt: "2026-03-04T11:20:00.000Z", day: "2026-03-04", abandoned: false, stats: null }).save;
    });
    at(`/campaign/${id}/tournament`);
    await screen.findByText("Tournament over");
    expect(screen.getByText("You were knocked out in the semifinals.")).toBeInTheDocument();
    expect(screen.getByText("Prize: 840 gold")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Final" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(useCampaignStore.getState().saves[0].tournament).toBeNull());
    await waitFor(() => expect(screen.queryByText("Tournament over")).not.toBeInTheDocument());
    // The gold tier was used today, so it stays closed after closing the result.
    expect(within(screen.getByRole("region", { name: "Gold" })).getByText("Already entered today")).toBeInTheDocument();
  });

  it("offers resume and give up for a tournament match in progress; giving up eliminates the player", async () => {
    const id = await setup((s) => startTournamentMatch(entered(s), { id: "m0", startedAt: new Date().toISOString(), enemy })!);
    at(`/campaign/${id}/tournament`);
    await screen.findByText("Tournament match in progress");
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Play round" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Give up" }));
    await waitFor(() => expect(useCampaignStore.getState().saves[0].tournament?.status).toBe("finished"));
    expect(useCampaignStore.getState().saves[0].tournament?.placement).toBe("quarter");
  });
});
